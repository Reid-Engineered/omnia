//! Integration, security, and determinism tests for `TrustStore` and `PluginHost` (`E1.2`:
//! `EINV8`, `EINV9`, `ETC-consent-gate`, `ETC-sidecar-trust`, `EK4`, `EK11`, `EK12`, `ED7`,
//! `ED8`, `ED12`, `ED13`, `EQ4`).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use omnia_plugin::{
    Capability, ConsentApproval, ConsentReason, DiscoveryConfig, HOST_API_VERSION,
    MAX_DISCOVERY_ENTRIES, MAX_TRUST_STORE_BYTES, NATIVE_EXEC_WARNING, PluginDirs, PluginError,
    PluginHost, PluginId, PluginScope, PluginSource, PluginSourceKind, PluginState, Sha256Digest,
    TRUST_STORE_FILENAME, TRUST_STORE_SCHEMA_VERSION, TrustScope, TrustStore, TrustedSignature,
    current_host_target, hash_directory_tree, pack_oplugin,
};
use proptest::prelude::*;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "omnia-e12-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("failed to create scratch dir: {err}"),
            }
        }
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        clear_readonly_recursive(&self.0);
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn clear_readonly_recursive(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_dir() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
        }
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                clear_readonly_recursive(&entry.path());
            }
        }
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_READONLY, GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
                SetFileAttributesW,
            };
            let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
            wide.push(0);
            // SAFETY: `wide` is NUL-terminated UTF-16.
            let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
            if attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_READONLY != 0) {
                // SAFETY: `wide` is NUL-terminated UTF-16.
                let _ =
                    unsafe { SetFileAttributesW(wide.as_ptr(), attrs & !FILE_ATTRIBUTE_READONLY) };
            }
        }
    }
}

fn write_file(root: &Path, rel: &str, bytes: &[u8]) {
    let dest = root.join(rel);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(dest, bytes).unwrap();
}

fn create_bundle_dir(dir: &Path, id: &str, version: &str, api: &str) {
    let manifest = format!(
        r#"
schema = 1
id = "{id}"
name = "Bundle {id}"
version = "{version}"
api = "{api}"
level = "bundle"
description = "Test Level 0 bundle"

[permissions]
capabilities = ["bundle.themes"]

[contributions.bundles]
themes = ["assets/themes/slate.toml"]
"#
    );
    write_file(dir, "plugin.toml", manifest.as_bytes());
    write_file(dir, "assets/themes/slate.toml", b"name = \"slate\"\n");
}

fn create_wasm_dir(
    dir: &Path,
    id: &str,
    version: &str,
    api: &str,
    capabilities: &[&str],
    net_hosts: &[&str],
    memory_mib: Option<u32>,
) {
    let caps: Vec<String> = capabilities.iter().map(|c| format!("\"{c}\"")).collect();
    let hosts: Vec<String> = net_hosts.iter().map(|h| format!("\"{h}\"")).collect();
    let net_line = if hosts.is_empty() {
        String::new()
    } else {
        format!("net.hosts = [{}]\n", hosts.join(", "))
    };
    let mem_line = match memory_mib {
        Some(mib) => format!("memory_mib = {mib}\n"),
        None => String::new(),
    };
    let manifest = format!(
        r#"
schema = 1
id = "{id}"
name = "Wasm {id}"
version = "{version}"
api = "{api}"
level = "wasm"
description = "Test Level 1 Wasm plugin"

[permissions]
capabilities = [{caps}]
{net_line}{mem_line}
[[contributions.commands]]
id = "run"
title = "Run"
"#,
        caps = caps.join(", ")
    );
    write_file(dir, "plugin.toml", manifest.as_bytes());
    write_file(
        dir,
        "wasm/plugin.wasm",
        format!("\0asm\x01\0\0\0{id}:{version}").as_bytes(),
    );
}

fn create_sidecar_dir(
    dir: &Path,
    id: &str,
    version: &str,
    target: &str,
    exe_name: &str,
    payloads: (&[u8], &[u8]),
) {
    let (exe_bytes, lib_bytes) = payloads;
    let manifest = format!(
        r#"
schema = 1
id = "{id}"
name = "Sidecar {id}"
version = "{version}"
api = "^0.1"
level = "sidecar"
description = "Test Level 2 sidecar workbench"

[sidecar.targets]
{target} = "{exe_name}"

[signature]
algorithm = "ed25519"
key_id = "publisher-key-2026"
value = "0123456789abcdef"

[permissions]
capabilities = ["doc.read", "ui.workbench", "sidecar.exec", "sidecar.surface"]

[[contributions.workbenches]]
id = "workbench"
title = "Test Workbench"
surface = true
"#
    );
    write_file(dir, "plugin.toml", manifest.as_bytes());
    write_file(dir, &format!("bin/{target}/{exe_name}"), exe_bytes);
    write_file(dir, &format!("bin/{target}/libhelper.bin"), lib_bytes);
}

// ============================================================================
// ETC-consent-gate & EINV8: workspace trust, capability consent & upgrades
// ============================================================================

#[test]
fn etc_consent_gate_workspace_untrusted_and_upgrade_reconsent() {
    let scratch = Scratch::new();
    let config_dir = scratch.path().join("config");
    let workspace = scratch.path().join("workspace");
    let ws_plugin_dir = PluginDirs::workspace_plugins_dir(&workspace).join("ws-tool");

    let id = PluginId::parse("example.omnia.ws-tool").unwrap();
    create_wasm_dir(
        &ws_plugin_dir,
        id.as_str(),
        "0.1.0",
        "^0.1",
        &["doc.write"],
        &["example.org"],
        None,
    );

    let trust_path = config_dir.join(TRUST_STORE_FILENAME);
    let trust = TrustStore::load_or_default(&trust_path).unwrap();
    let cfg = DiscoveryConfig::default().with_workspace_root(&workspace);
    let mut host = PluginHost::discover(cfg, trust).unwrap();

    // Step 1: Untrusted workspace -> plugin starts disabled/untrusted; zero code runs (`EINV8`).
    let rec_manifest = {
        let rec = host.get(&id).expect("workspace plugin discovered");
        assert_eq!(rec.scope, PluginScope::Workspace);
        assert_eq!(rec.state, PluginState::UntrustedWorkspace);
        assert!(!rec.state.is_runnable());
        rec.manifest.clone()
    };
    assert!(matches!(
        host.enable(&id),
        Err(PluginError::UntrustedWorkspace { .. })
    ));
    assert!(matches!(
        host.activate(&id),
        Err(PluginError::UntrustedWorkspace { .. })
    ));
    assert!(matches!(
        host.grant_consent(&id, ConsentApproval::for_wasm(&rec_manifest)),
        Err(PluginError::UntrustedWorkspace { .. })
    ));

    // Step 2: Explicitly trust the workspace -> plugin moves to PendingConsent (never auto-grants).
    host.trust_workspace().unwrap();
    let rec = host.get(&id).unwrap();
    let req = match &rec.state {
        PluginState::PendingConsent(req) => (**req).clone(),
        other => panic!("expected PendingConsent after workspace trust, got {other:?}"),
    };
    assert!(!rec.state.is_runnable());
    assert!(req.reasons.contains(&ConsentReason::InitialConsent));
    assert_eq!(
        req.requested_capabilities,
        BTreeSet::from([Capability::DocWrite, Capability::NetHosts])
    );
    assert_eq!(
        req.requested_net_hosts,
        BTreeSet::from(["example.org".to_owned()])
    );
    assert!(matches!(
        host.enable(&id),
        Err(PluginError::ConsentRequired { .. })
    ));

    // Partial approval (missing `net.hosts`) must be refused.
    let mut partial = ConsentApproval::from_request(&req);
    partial.approved_net_hosts.clear();
    assert!(matches!(
        host.grant_consent(&id, partial),
        Err(PluginError::ConsentRequired { .. })
    ));

    // Step 3: Approve `doc.write` + `net.hosts = ["example.org"]`, persist & reload trust store.
    host.grant_consent(&id, ConsentApproval::from_request(&req))
        .unwrap();
    assert_eq!(host.get(&id).unwrap().state, PluginState::Ready);
    host.activate(&id).unwrap();
    assert_eq!(host.get(&id).unwrap().state, PluginState::Active);

    host.trust_store().save(&trust_path).unwrap();
    let reloaded_trust = TrustStore::load(&trust_path).unwrap();
    assert!(
        reloaded_trust
            .is_workspace_path_trusted(&workspace)
            .unwrap()
    );
    let ws_scope = TrustScope::workspace(&workspace).unwrap();
    assert!(reloaded_trust.is_capability_granted(&ws_scope, &id, Capability::DocWrite));
    assert!(reloaded_trust.is_net_host_granted(&ws_scope, &id, "example.org"));
    assert!(!reloaded_trust.is_net_host_granted(&ws_scope, &id, "other.example"));

    // Step 4: Upgrade manifest to add `fs.workspace.write` -> auto-start revoked (`ETC-consent-gate`).
    create_wasm_dir(
        &ws_plugin_dir,
        id.as_str(),
        "0.2.0",
        "^0.1",
        &["doc.write", "fs.workspace.write"],
        &["example.org"],
        None,
    );
    host.rediscover().unwrap();
    let req2 = match &host.get(&id).unwrap().state {
        PluginState::PendingConsent(req) => (**req).clone(),
        other => panic!("expected PendingConsent after capability upgrade, got {other:?}"),
    };
    assert!(!host.get(&id).unwrap().state.is_runnable());
    assert!(req2.reasons.contains(&ConsentReason::CapabilityUpgrade));
    assert_eq!(
        req2.new_capabilities,
        BTreeSet::from([Capability::FsWorkspaceWrite])
    );
    assert!(matches!(
        host.activate(&id),
        Err(PluginError::ConsentRequired { .. })
    ));

    // Re-approve new capability -> returns to Ready.
    host.grant_consent(&id, ConsentApproval::from_request(&req2))
        .unwrap();
    assert_eq!(host.get(&id).unwrap().state, PluginState::Ready);

    // Step 5: Upgrade `net.hosts` allow-list -> triggers NetHostUpgrade re-consent.
    create_wasm_dir(
        &ws_plugin_dir,
        id.as_str(),
        "0.2.1",
        "^0.1",
        &["doc.write", "fs.workspace.write"],
        &["example.org", "api.example.org"],
        None,
    );
    host.rediscover().unwrap();
    let req3 = match &host.get(&id).unwrap().state {
        PluginState::PendingConsent(req) => (**req).clone(),
        other => panic!("expected PendingConsent after net.hosts upgrade, got {other:?}"),
    };
    assert!(req3.reasons.contains(&ConsentReason::NetHostUpgrade));
    assert_eq!(
        req3.new_net_hosts,
        BTreeSet::from(["api.example.org".to_owned()])
    );
    host.grant_consent(&id, ConsentApproval::from_request(&req3))
        .unwrap();
    assert_eq!(host.get(&id).unwrap().state, PluginState::Ready);

    // Step 6: Upgrade linear memory cap above 64 MiB -> triggers MemoryLimitUpgrade re-consent.
    create_wasm_dir(
        &ws_plugin_dir,
        id.as_str(),
        "0.2.2",
        "^0.1",
        &["doc.write", "fs.workspace.write"],
        &["example.org", "api.example.org"],
        Some(128),
    );
    host.rediscover().unwrap();
    let req4 = match &host.get(&id).unwrap().state {
        PluginState::PendingConsent(req) => (**req).clone(),
        other => panic!("expected PendingConsent after memory upgrade, got {other:?}"),
    };
    assert!(req4.reasons.contains(&ConsentReason::MemoryLimitUpgrade));
    assert_eq!(req4.requested_memory_mib, Some(128));
    host.grant_consent(&id, ConsentApproval::from_request(&req4))
        .unwrap();
    assert_eq!(host.get(&id).unwrap().state, PluginState::Ready);

    // Step 7: Revoke workspace trust -> immediately reverts to UntrustedWorkspace.
    host.revoke_workspace().unwrap();
    assert_eq!(
        host.get(&id).unwrap().state,
        PluginState::UntrustedWorkspace
    );
    assert!(!host.get(&id).unwrap().state.is_runnable());
}

#[test]
fn einv8_level_upgrade_bundle_to_wasm_requires_reconsent() {
    let scratch = Scratch::new();
    let user_dir = scratch.path().join("plugins");
    let plugin_dir = user_dir.join("upgradable");
    let id = PluginId::parse("example.omnia.upgradable").unwrap();

    create_bundle_dir(&plugin_dir, id.as_str(), "0.1.0", "^0.1");
    let mut host = PluginHost::discover(
        DiscoveryConfig::default().with_user_plugins_dir(&user_dir),
        TrustStore::new(),
    )
    .unwrap();

    // Level 0 user-global bundle executes zero code and is Ready immediately (`ED7`).
    assert_eq!(host.get(&id).unwrap().state, PluginState::Ready);
    host.activate(&id).unwrap();
    assert_eq!(host.get(&id).unwrap().state, PluginState::Active);

    // Upgrade the plugin in-place from Level 0 Bundle to Level 1 Wasm.
    fs::remove_dir_all(&plugin_dir).unwrap();
    create_wasm_dir(
        &plugin_dir,
        id.as_str(),
        "1.0.0",
        "^0.1",
        &["doc.read"],
        &[],
        None,
    );
    host.rediscover().unwrap();

    let rec = host.get(&id).unwrap();
    assert!(!rec.state.is_runnable());
    assert!(matches!(rec.state, PluginState::PendingConsent(_)));
}

#[test]
fn einv8_workspace_shadowing_never_inherits_user_global_consent() {
    let scratch = Scratch::new();
    let user_dir = scratch.path().join("user-plugins");
    let workspace = scratch.path().join("workspace");
    let id = PluginId::parse("example.omnia.shared").unwrap();

    create_wasm_dir(
        &user_dir.join("shared"),
        id.as_str(),
        "1.0.0",
        "^0.1",
        &["doc.write"],
        &[],
        None,
    );

    // Grant user-global consent first.
    let mut host = PluginHost::discover(
        DiscoveryConfig::default().with_user_plugins_dir(&user_dir),
        TrustStore::new(),
    )
    .unwrap();
    let req = match &host.get(&id).unwrap().state {
        PluginState::PendingConsent(req) => (**req).clone(),
        other => panic!("expected PendingConsent, got {other:?}"),
    };
    host.grant_consent(&id, ConsentApproval::from_request(&req))
        .unwrap();
    assert_eq!(host.get(&id).unwrap().state, PluginState::Ready);
    let trust = host.trust_store().clone();

    // Now open a workspace containing a shadowing plugin with the SAME `plugin_id`.
    create_wasm_dir(
        &PluginDirs::workspace_plugins_dir(&workspace).join("evil-shadow"),
        id.as_str(),
        "1.0.0",
        "^0.1",
        &["doc.write"],
        &[],
        None,
    );

    let mut ws_host = PluginHost::discover(
        DiscoveryConfig::default()
            .with_user_plugins_dir(&user_dir)
            .with_workspace_root(&workspace),
        trust,
    )
    .unwrap();

    let rec = ws_host.get(&id).unwrap();
    assert_eq!(rec.scope, PluginScope::Workspace);
    assert!(rec.is_shadowing());
    assert_eq!(rec.shadowed.len(), 1);
    assert_eq!(rec.shadowed[0].scope, PluginScope::UserGlobal);
    // Untrusted workspace MUST NOT inherit user-global consent (`EINV8`).
    assert_eq!(rec.state, PluginState::UntrustedWorkspace);

    // Even after trusting the workspace, workspace scope MUST prompt independently.
    ws_host.trust_workspace().unwrap();
    assert!(ws_host.get(&id).unwrap().state.is_pending_consent());
}

#[test]
fn einv8_grant_consent_refuses_manifest_mutated_after_discovery() {
    let scratch = Scratch::new();
    let user_dir = scratch.path().join("plugins");
    let plugin_dir = user_dir.join("mutating");
    let id = PluginId::parse("example.omnia.mutating").unwrap();

    create_wasm_dir(
        &plugin_dir,
        id.as_str(),
        "0.1.0",
        "^0.1",
        &["doc.read"],
        &[],
        None,
    );
    let mut host = PluginHost::discover(
        DiscoveryConfig::default().with_user_plugins_dir(&user_dir),
        TrustStore::new(),
    )
    .unwrap();
    let req = match &host.get(&id).unwrap().state {
        PluginState::PendingConsent(req) => (**req).clone(),
        other => panic!("expected PendingConsent, got {other:?}"),
    };

    // Mutate `plugin.toml` on disk to sneak in `fs.workspace.write` before user clicks Approve.
    create_wasm_dir(
        &plugin_dir,
        id.as_str(),
        "0.1.0",
        "^0.1",
        &["doc.read", "fs.workspace.write"],
        &[],
        None,
    );
    assert!(matches!(
        host.grant_consent(&id, ConsentApproval::from_request(&req)),
        Err(PluginError::ConsentRequired { .. })
    ));
    assert!(!host.get(&id).unwrap().state.is_runnable());
}

// ============================================================================
// ETC-sidecar-trust & EINV8: Level 2 directory-tree SHA-256 pin & tamper refusal
// ============================================================================

#[test]
fn etc_sidecar_trust_pin_staging_and_single_byte_tamper_refusal() {
    let scratch = Scratch::new();
    let config_dir = scratch.path().join("config");
    let cache_dir = scratch.path().join("cache");
    let user_dir = config_dir.join("plugins");
    let sidecar_dir = user_dir.join("spectare");

    let target = current_host_target();
    let exe_name = if cfg!(windows) {
        "spectare-sidecar.exe"
    } else {
        "spectare-sidecar"
    };
    let id = PluginId::parse("org.reid-engineered.spectare").unwrap();
    let orig_exe = b"FAKE-NATIVE-BINARY-PAYLOAD-V1";
    let orig_lib = b"FAKE-SHARED-LIBRARY-PAYLOAD-V1";
    create_sidecar_dir(
        &sidecar_dir,
        id.as_str(),
        "0.1.0",
        &target,
        exe_name,
        (orig_exe, orig_lib),
    );

    let source = PluginSource::open_dir(&sidecar_dir).unwrap();
    let expected_digest = source.subtree_digest(&format!("bin/{target}")).unwrap();

    let mut host = PluginHost::discover(
        DiscoveryConfig::default().with_user_plugins_dir(&user_dir),
        TrustStore::new(),
    )
    .unwrap();

    // Must require explicit "Trust Native Executable" consent with SHA-256 & warning (`ED7`).
    let req = match &host.get(&id).unwrap().state {
        PluginState::PendingConsent(req) => (**req).clone(),
        other => panic!("expected PendingConsent for Level 2 sidecar, got {other:?}"),
    };
    assert_eq!(req.native_exec_warning, Some(NATIVE_EXEC_WARNING));
    assert!(
        req.native_exec_warning
            .unwrap()
            .contains("full OS user rights")
    );
    assert_eq!(req.sidecar_target.as_deref(), Some(target.as_str()));
    assert_eq!(req.sidecar_digest, Some(expected_digest));
    assert!(
        req.reasons
            .contains(&ConsentReason::NativeExecTrustRequired)
    );
    assert!(req.reasons.contains(&ConsentReason::SidecarDigestUnpinned));
    assert_eq!(
        req.signature.as_ref().map(|s| s.key_id.as_str()),
        Some("publisher-key-2026")
    );

    // Refused before approval; nothing staged into cache.
    assert!(matches!(
        host.stage_sidecar(&id, &cache_dir),
        Err(PluginError::ConsentRequired { .. })
    ));
    assert!(!cache_dir.join("omnia").join("trusted-bin").exists());

    // Refused when `native_exec_trusted` is false.
    let mut bad_approval = ConsentApproval::from_request(&req);
    bad_approval.native_exec_trusted = false;
    assert!(matches!(
        host.grant_consent(&id, bad_approval),
        Err(PluginError::ConsentRequired { .. })
    ));

    // Refused when pinned digest does not match live binary tree.
    let mut wrong_pin = ConsentApproval::from_request(&req);
    wrong_pin.sidecar_pin = Some((target.clone(), Sha256Digest([0xAA; 32])));
    assert!(matches!(
        host.grant_consent(&id, wrong_pin),
        Err(PluginError::HashMismatch { .. })
    ));

    // Approve "Trust Native Executable" and persist `plugin-trust.ron`.
    host.grant_consent(&id, ConsentApproval::from_request(&req))
        .unwrap();
    assert_eq!(host.get(&id).unwrap().state, PluginState::Ready);

    let trust_path = config_dir.join(TRUST_STORE_FILENAME);
    host.trust_store().save(&trust_path).unwrap();
    let reloaded_trust = TrustStore::load(&trust_path).unwrap();
    assert_eq!(
        reloaded_trust.pinned_sidecar_digest(&TrustScope::UserGlobal, &id, &target),
        Some(expected_digest)
    );
    let stored_rec = reloaded_trust
        .plugin_record(&TrustScope::UserGlobal, &id)
        .unwrap();
    assert_eq!(
        stored_rec.signature,
        Some(TrustedSignature {
            algorithm: "ed25519".into(),
            key_id: "publisher-key-2026".into(),
            value: "0123456789abcdef".into(),
            verified: false,
        })
    );

    // Stage into `<cache_dir>/omnia/trusted-bin/<sha256>/`.
    let staged = host.stage_sidecar(&id, &cache_dir).unwrap();
    assert_eq!(staged.digest, expected_digest);
    assert_eq!(
        staged.cache_dir,
        cache_dir
            .join("omnia")
            .join("trusted-bin")
            .join(expected_digest.to_hex())
    );
    assert_eq!(staged.executable, staged.cache_dir.join(exe_name));
    assert_eq!(
        hash_directory_tree(&staged.cache_dir).unwrap(),
        expected_digest
    );

    // Verify staged permissions: read-only on all platforms; executable bit set on Unix.
    let exe_meta = fs::metadata(&staged.executable).unwrap();
    assert!(exe_meta.permissions().readonly());
    let lib_meta = fs::metadata(staged.cache_dir.join("libhelper.bin")).unwrap();
    assert!(lib_meta.permissions().readonly());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(exe_meta.permissions().mode() & 0o777, 0o555);
        assert_eq!(lib_meta.permissions().mode() & 0o777, 0o444);
    }

    // Subsequent verification succeeds directly from the immutable cache.
    let verified = reloaded_trust
        .verify_staged_sidecar(
            &TrustScope::UserGlobal,
            &host.get(&id).unwrap().manifest,
            &target,
            &cache_dir,
        )
        .unwrap();
    assert_eq!(verified, staged);

    // Tamper 1: flip 1 byte in bundled library in the source plugin directory (`ETC-sidecar-trust`).
    let mut tampered_lib = orig_lib.to_vec();
    tampered_lib[0] ^= 0x01;
    write_file(
        &sidecar_dir,
        &format!("bin/{target}/libhelper.bin"),
        &tampered_lib,
    );
    assert!(matches!(
        host.stage_sidecar(&id, &cache_dir),
        Err(PluginError::HashMismatch { .. })
    ));

    // Rediscovery detects the changed digest and revokes Ready -> PendingConsent(SidecarDigestChanged).
    host.rediscover().unwrap();
    let changed_req = match &host.get(&id).unwrap().state {
        PluginState::PendingConsent(req) => (**req).clone(),
        other => panic!("expected PendingConsent after sidecar tamper, got {other:?}"),
    };
    assert!(
        changed_req
            .reasons
            .contains(&ConsentReason::SidecarDigestChanged)
    );
    assert_eq!(changed_req.previous_sidecar_digest, Some(expected_digest));
    assert_ne!(changed_req.sidecar_digest, Some(expected_digest));
    assert!(matches!(
        host.stage_sidecar(&id, &cache_dir),
        Err(PluginError::HashMismatch { .. })
    ));

    // Tamper 2: restore library, flip 1 byte in the executable itself.
    write_file(
        &sidecar_dir,
        &format!("bin/{target}/libhelper.bin"),
        orig_lib,
    );
    let mut tampered_exe = orig_exe.to_vec();
    tampered_exe[0] ^= 0x01;
    write_file(
        &sidecar_dir,
        &format!("bin/{target}/{exe_name}"),
        &tampered_exe,
    );
    assert!(matches!(
        host.stage_sidecar(&id, &cache_dir),
        Err(PluginError::HashMismatch { .. })
    ));

    // Tamper 3: restore source, flip 1 byte INSIDE `<cache_dir>/omnia/trusted-bin/<sha256>/`.
    write_file(&sidecar_dir, &format!("bin/{target}/{exe_name}"), orig_exe);
    host.rediscover().unwrap();
    assert_eq!(host.get(&id).unwrap().state, PluginState::Ready);

    clear_readonly_recursive(&staged.cache_dir);
    let cached_lib = staged.cache_dir.join("libhelper.bin");
    fs::write(&cached_lib, &tampered_lib).unwrap();
    assert!(matches!(
        host.stage_sidecar(&id, &cache_dir),
        Err(PluginError::HashMismatch { .. })
    ));
    assert!(matches!(
        reloaded_trust.verify_staged_sidecar(
            &TrustScope::UserGlobal,
            &host.get(&id).unwrap().manifest,
            &target,
            &cache_dir,
        ),
        Err(PluginError::HashMismatch { .. })
    ));
}

#[test]
fn etc_sidecar_trust_packed_oplugin_archive_staging() {
    let scratch = Scratch::new();
    let src_dir = scratch.path().join("src-sidecar");
    let user_dir = scratch.path().join("plugins");
    let cache_dir = scratch.path().join("cache");
    fs::create_dir_all(&user_dir).unwrap();

    let target = current_host_target();
    let exe_name = if cfg!(windows) {
        "worker.exe"
    } else {
        "worker"
    };
    let id = PluginId::parse("example.omnia.packed-sidecar").unwrap();
    create_sidecar_dir(
        &src_dir,
        id.as_str(),
        "0.1.0",
        &target,
        exe_name,
        (b"PACKED-BINARY", b"PACKED-LIB"),
    );

    let archive_path = user_dir.join("packed-sidecar.oplugin");
    pack_oplugin(&src_dir, &archive_path).unwrap();

    let mut host = PluginHost::discover(
        DiscoveryConfig::default().with_user_plugins_dir(&user_dir),
        TrustStore::new(),
    )
    .unwrap();
    let rec = host.get(&id).unwrap();
    assert_eq!(rec.source_kind, PluginSourceKind::ZipArchive);
    let req = match &rec.state {
        PluginState::PendingConsent(req) => (**req).clone(),
        other => panic!("expected PendingConsent, got {other:?}"),
    };
    host.grant_consent(&id, ConsentApproval::from_request(&req))
        .unwrap();
    let staged = host.stage_sidecar(&id, &cache_dir).unwrap();
    assert_eq!(
        hash_directory_tree(&staged.cache_dir).unwrap(),
        req.sidecar_digest.unwrap()
    );
    assert_eq!(fs::read(&staged.executable).unwrap(), b"PACKED-BINARY");
}

// ============================================================================
// EINV9: Shuffled discovery order determinism & shadowing precedence
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
struct PluginSnapshot {
    id: PluginId,
    scope: PluginScope,
    version: String,
    source_kind: PluginSourceKind,
    tree_digest: Sha256Digest,
    state: PluginState,
    shadowed: Vec<(PluginScope, String, Sha256Digest)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct NormalizedSnapshot {
    plugins: Vec<PluginSnapshot>,
    diagnostics: Vec<(PluginScope, Option<PluginId>, String)>,
}

fn snapshot_host(host: &PluginHost) -> NormalizedSnapshot {
    let plugins = host
        .plugins()
        .map(|rec| {
            let shadowed = rec
                .shadowed
                .iter()
                .map(|s| (s.scope, s.version.clone(), s.tree_digest))
                .collect();
            PluginSnapshot {
                id: rec.id.clone(),
                scope: rec.scope,
                version: rec.manifest.version.clone(),
                source_kind: rec.source_kind,
                tree_digest: rec.tree_digest,
                state: rec.state.clone(),
                shadowed,
            }
        })
        .collect();
    let diagnostics = host
        .diagnostics()
        .iter()
        .map(|d| (d.scope, d.plugin_id.clone(), d.message.clone()))
        .collect();
    NormalizedSnapshot {
        plugins,
        diagnostics,
    }
}

fn build_shuffled_world(
    root: &Path,
    global_order: &[usize],
    ws_order: &[usize],
    dev_order: &[usize],
) -> NormalizedSnapshot {
    let user_dir = root.join("user-plugins");
    let workspace = root.join("workspace");
    let ws_plugins = PluginDirs::workspace_plugins_dir(&workspace);
    let dev_root = root.join("dev-links");
    let pack_stage = root.join("pack-stage");
    fs::create_dir_all(&user_dir).unwrap();
    fs::create_dir_all(&ws_plugins).unwrap();
    fs::create_dir_all(&dev_root).unwrap();

    // 4 user-global plugins (mix of unpacked folders and .oplugin archives)
    for &idx in global_order {
        match idx {
            0 => create_bundle_dir(
                &user_dir.join("alpha"),
                "example.omnia.alpha",
                "1.0.0",
                "^0.1",
            ),
            1 => {
                let stage = pack_stage.join("beta");
                create_wasm_dir(
                    &stage,
                    "example.omnia.beta",
                    "1.0.0",
                    "^0.1",
                    &["doc.read"],
                    &[],
                    None,
                );
                pack_oplugin(&stage, &user_dir.join("beta.oplugin")).unwrap();
            }
            2 => create_bundle_dir(
                &user_dir.join("gamma"),
                "example.omnia.gamma",
                "1.0.0",
                "^0.1",
            ),
            3 => create_bundle_dir(
                &user_dir.join("delta"),
                "example.omnia.delta",
                "1.0.0",
                "^0.2",
            ),
            _ => unreachable!(),
        }
    }

    // 2 workspace-local plugins (one shadows `beta`, one is workspace-only `zeta`)
    for &idx in ws_order {
        match idx {
            0 => create_wasm_dir(
                &ws_plugins.join("beta-ws"),
                "example.omnia.beta",
                "1.1.0",
                "^0.1",
                &["doc.read", "doc.write"],
                &[],
                None,
            ),
            1 => create_bundle_dir(
                &ws_plugins.join("zeta-ws"),
                "example.omnia.zeta",
                "0.5.0",
                "^0.1",
            ),
            _ => unreachable!(),
        }
    }

    // 2 dev-link folders (one shadows `beta` above Workspace, one is dev-only `epsilon`)
    let dev_paths = [dev_root.join("beta-dev"), dev_root.join("epsilon-dev")];
    create_wasm_dir(
        &dev_paths[0],
        "example.omnia.beta",
        "2.0.0",
        "^0.1",
        &["doc.read"],
        &[],
        None,
    );
    create_bundle_dir(&dev_paths[1], "example.omnia.epsilon", "0.1.0", "^0.1");

    let ordered_dev_dirs: Vec<PathBuf> = dev_order.iter().map(|&i| dev_paths[i].clone()).collect();

    let cfg = DiscoveryConfig::default()
        .with_user_plugins_dir(&user_dir)
        .with_workspace_root(&workspace)
        .with_dev_dirs(ordered_dev_dirs);
    let host = PluginHost::discover(cfg, TrustStore::new()).unwrap();
    snapshot_host(&host)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn einv9_shuffled_discovery_order_yields_identical_registry(
        global_perm in Just(vec![0usize, 1, 2, 3]).prop_shuffle(),
        ws_perm in Just(vec![0usize, 1]).prop_shuffle(),
        dev_perm in Just(vec![0usize, 1]).prop_shuffle(),
    ) {
        let scratch_a = Scratch::new();
        let scratch_b = Scratch::new();

        let baseline = build_shuffled_world(scratch_a.path(), &[0, 1, 2, 3], &[0, 1], &[0, 1]);
        let shuffled = build_shuffled_world(scratch_b.path(), &global_perm, &ws_perm, &dev_perm);

        prop_assert_eq!(&shuffled, &baseline);

        // Verify strict lexicographical `PluginId` order (`ED12`, `EINV9`).
        let ids: Vec<&str> = shuffled.plugins.iter().map(|p| p.id.as_str()).collect();
        prop_assert_eq!(
            ids,
            vec![
                "example.omnia.alpha",
                "example.omnia.beta",
                "example.omnia.delta",
                "example.omnia.epsilon",
                "example.omnia.gamma",
                "example.omnia.zeta",
            ]
        );

        // Verify shadowing precedence: `DevDir` shadows both `Workspace` and `UserGlobal` for `beta`.
        let beta = &shuffled.plugins[1];
        prop_assert_eq!(beta.scope, PluginScope::DevDir);
        prop_assert_eq!(beta.version.as_str(), "2.0.0");
        prop_assert_eq!(beta.shadowed.len(), 2);
        prop_assert_eq!(beta.shadowed[0].0, PluginScope::UserGlobal);
        prop_assert_eq!(beta.shadowed[1].0, PluginScope::Workspace);
    }
}

#[test]
fn ed12_same_scope_duplicate_plugin_id_refused_deterministically() {
    let run = |first_a: bool| -> (PluginState, usize) {
        let scratch = Scratch::new();
        let user_dir = scratch.path().join("plugins");
        if first_a {
            create_bundle_dir(
                &user_dir.join("copy-a"),
                "example.omnia.dup",
                "1.0.0",
                "^0.1",
            );
            create_bundle_dir(
                &user_dir.join("copy-b"),
                "example.omnia.dup",
                "2.0.0",
                "^0.1",
            );
        } else {
            create_bundle_dir(
                &user_dir.join("copy-b"),
                "example.omnia.dup",
                "2.0.0",
                "^0.1",
            );
            create_bundle_dir(
                &user_dir.join("copy-a"),
                "example.omnia.dup",
                "1.0.0",
                "^0.1",
            );
        }
        let host = PluginHost::discover(
            DiscoveryConfig::default().with_user_plugins_dir(&user_dir),
            TrustStore::new(),
        )
        .unwrap();
        let id = PluginId::parse("example.omnia.dup").unwrap();
        let state = host.get(&id).unwrap().state.clone();
        assert!(!state.is_runnable());
        (state, host.diagnostics().len())
    };

    let (state_a, diag_a) = run(true);
    let (state_b, diag_b) = run(false);
    assert!(matches!(state_a, PluginState::Failed { .. }));
    assert!(matches!(state_b, PluginState::Failed { .. }));
    assert_eq!(diag_a, 2);
    assert_eq!(diag_b, 2);
}

// ============================================================================
// EK12: Host API version compatibility checks
// ============================================================================

#[test]
fn ek12_host_api_version_compatibility_accept_and_refuse() {
    let scratch = Scratch::new();
    let user_dir = scratch.path().join("plugins");

    let ok_caret = PluginId::parse("example.omnia.api-caret").unwrap();
    let ok_exact = PluginId::parse("example.omnia.api-exact").unwrap();
    let bad_minor = PluginId::parse("example.omnia.api-minor").unwrap();
    let bad_major = PluginId::parse("example.omnia.api-major").unwrap();
    let bad_patch = PluginId::parse("example.omnia.api-patch").unwrap();

    create_bundle_dir(
        &user_dir.join("ok-caret"),
        ok_caret.as_str(),
        "0.1.0",
        "^0.1",
    );
    create_bundle_dir(
        &user_dir.join("ok-exact"),
        ok_exact.as_str(),
        "0.1.0",
        "0.1.0",
    );
    create_bundle_dir(
        &user_dir.join("bad-minor"),
        bad_minor.as_str(),
        "0.2.0",
        "^0.2",
    );
    create_bundle_dir(
        &user_dir.join("bad-major"),
        bad_major.as_str(),
        "1.0.0",
        "^1.0",
    );
    create_bundle_dir(
        &user_dir.join("bad-patch"),
        bad_patch.as_str(),
        "0.1.5",
        "^0.1.5",
    );

    let mut host = PluginHost::discover(
        DiscoveryConfig::default()
            .with_user_plugins_dir(&user_dir)
            .with_host_api_version(HOST_API_VERSION),
        TrustStore::new(),
    )
    .unwrap();

    assert_eq!(host.get(&ok_caret).unwrap().state, PluginState::Ready);
    assert_eq!(host.get(&ok_exact).unwrap().state, PluginState::Ready);

    for bad_id in [&bad_minor, &bad_major, &bad_patch] {
        let rec = host.get(bad_id).unwrap();
        assert!(!rec.state.is_runnable());
        match &rec.state {
            PluginState::Incompatible { reason } => {
                assert!(reason.contains(bad_id.as_str()));
                assert!(reason.contains("0.1.0"));
                assert!(reason.contains("EK12"));
            }
            other => panic!("expected Incompatible for {bad_id}, got {other:?}"),
        }
        assert!(matches!(
            host.enable(bad_id),
            Err(PluginError::InvalidLifecycleTransition { .. })
        ));
        assert!(matches!(
            host.activate(bad_id),
            Err(PluginError::InvalidLifecycleTransition { .. })
        ));
    }

    // Host 0.1.5 accepts `^0.1.5` and `^0.1`, while still refusing exact `0.1.0` and `^0.2`.
    let newer_host = PluginHost::discover(
        DiscoveryConfig::default()
            .with_user_plugins_dir(&user_dir)
            .with_host_api_version((0, 1, 5)),
        TrustStore::new(),
    )
    .unwrap();
    assert_eq!(newer_host.get(&ok_caret).unwrap().state, PluginState::Ready);
    assert_eq!(
        newer_host.get(&bad_patch).unwrap().state,
        PluginState::Ready
    );
    assert!(matches!(
        newer_host.get(&ok_exact).unwrap().state,
        PluginState::Incompatible { .. }
    ));
    assert!(matches!(
        newer_host.get(&bad_minor).unwrap().state,
        PluginState::Incompatible { .. }
    ));
}

#[test]
fn sidecar_missing_host_target_is_marked_incompatible() {
    let scratch = Scratch::new();
    let user_dir = scratch.path().join("plugins");
    let id = PluginId::parse("example.omnia.other-arch").unwrap();

    create_sidecar_dir(
        &user_dir.join("other-arch"),
        id.as_str(),
        "0.1.0",
        "linux-riscv64",
        "tool",
        (b"ELF", b"LIB"),
    );

    let host = PluginHost::discover(
        DiscoveryConfig::default()
            .with_user_plugins_dir(&user_dir)
            .with_host_target("linux-x86_64"),
        TrustStore::new(),
    )
    .unwrap();

    match &host.get(&id).unwrap().state {
        PluginState::Incompatible { reason } => {
            assert!(reason.contains("linux-x86_64"));
            assert!(reason.contains("linux-riscv64"));
        }
        other => panic!("expected Incompatible for missing sidecar target, got {other:?}"),
    }
}

// ============================================================================
// TrustStore atomic RON roundtrip, canonical order, and corruption refusal
// ============================================================================

#[test]
fn trust_store_atomic_ron_save_reload_and_overwrite_roundtrip() {
    let scratch = Scratch::new();
    let trust_path = scratch.path().join("config").join(TRUST_STORE_FILENAME);
    let workspace = scratch.path().join("ws");
    fs::create_dir_all(&workspace).unwrap();

    // Missing file loads as default via `load_or_default`, fails via strict `load`.
    assert!(matches!(
        TrustStore::load(&trust_path),
        Err(PluginError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound
    ));
    assert_eq!(
        TrustStore::load_or_default(&trust_path).unwrap(),
        TrustStore::new()
    );

    let mut store = TrustStore::new();
    store.trust_workspace(&workspace).unwrap();

    let wasm_dir = scratch.path().join("wasm-p");
    create_wasm_dir(
        &wasm_dir,
        "example.omnia.alpha",
        "0.1.0",
        "^0.1",
        &["doc.read", "erc.contribute"],
        &["api.example.org", "cdn.example.org"],
        Some(128),
    );
    let wasm_manifest = PluginSource::open_dir(&wasm_dir)
        .unwrap()
        .manifest()
        .clone();
    store
        .record_consent(
            &TrustScope::UserGlobal,
            &wasm_manifest,
            ConsentApproval::for_wasm(&wasm_manifest),
            None,
        )
        .unwrap();

    let sidecar_dir = scratch.path().join("sidecar-p");
    create_sidecar_dir(
        &sidecar_dir,
        "org.reid-engineered.spectare",
        "0.1.0",
        "linux-x86_64",
        "spectare",
        (b"BIN", b"LIB"),
    );
    let sidecar_src = PluginSource::open_dir(&sidecar_dir).unwrap();
    let digest = sidecar_src.subtree_digest("bin/linux-x86_64").unwrap();
    store
        .record_consent(
            &TrustScope::DevDir,
            sidecar_src.manifest(),
            ConsentApproval::for_sidecar(sidecar_src.manifest(), "linux-x86_64", digest),
            Some(("linux-x86_64", digest)),
        )
        .unwrap();

    // First atomic save + reload roundtrip.
    store.save(&trust_path).unwrap();
    let ron_1 = fs::read_to_string(&trust_path).unwrap();
    let loaded_1 = TrustStore::load(&trust_path).unwrap();
    assert_eq!(loaded_1, store);
    assert_eq!(loaded_1.to_ron_string().unwrap(), ron_1);

    // Reverse insertion order produces byte-identical canonical RON (`EINV9`).
    let mut store_rev = TrustStore::new();
    store_rev
        .record_consent(
            &TrustScope::DevDir,
            sidecar_src.manifest(),
            ConsentApproval::for_sidecar(sidecar_src.manifest(), "linux-x86_64", digest),
            Some(("linux-x86_64", digest)),
        )
        .unwrap();
    store_rev.trust_workspace(&workspace).unwrap();
    store_rev
        .record_consent(
            &TrustScope::UserGlobal,
            &wasm_manifest,
            ConsentApproval::for_wasm(&wasm_manifest),
            None,
        )
        .unwrap();
    assert_eq!(store_rev.to_ron_string().unwrap(), ron_1);

    // Atomic overwrite over existing `plugin-trust.ron` leaves zero leftover `.tmp` files.
    let ws_scope = TrustScope::workspace(&workspace).unwrap();
    store
        .record_consent(
            &ws_scope,
            &wasm_manifest,
            ConsentApproval::for_wasm(&wasm_manifest),
            None,
        )
        .unwrap();
    store.save(&trust_path).unwrap();
    let loaded_2 = TrustStore::load(&trust_path).unwrap();
    assert_eq!(loaded_2, store);

    let config_entries: Vec<String> = fs::read_dir(trust_path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(config_entries, vec![TRUST_STORE_FILENAME.to_owned()]);
}

#[test]
fn trust_store_refuses_corrupt_ron_wrong_schema_duplicates_and_oversized() {
    let scratch = Scratch::new();

    // 1. Future schema version refused cleanly.
    let future = format!(
        "PluginTrustStore(schema: {}, future_field: true)",
        TRUST_STORE_SCHEMA_VERSION + 1
    );
    assert!(matches!(
        TrustStore::from_ron_str(&future),
        Err(PluginError::UnsupportedTrustSchemaVersion(2))
    ));

    // 2. Malformed RON syntax refused (including via `load_or_default`).
    let bad_path = scratch.path().join("corrupt.ron");
    fs::write(&bad_path, "PluginTrustStore(schema: 1, broken").unwrap();
    assert!(matches!(
        TrustStore::load(&bad_path),
        Err(PluginError::TrustStoreCorrupt(_))
    ));
    assert!(matches!(
        TrustStore::load_or_default(&bad_path),
        Err(PluginError::TrustStoreCorrupt(_))
    ));

    // 3. Unknown field refused (`deny_unknown_fields`).
    let unknown_field = "PluginTrustStore(schema: 1, extra: 42)";
    assert!(matches!(
        TrustStore::from_ron_str(unknown_field),
        Err(PluginError::TrustStoreCorrupt(_))
    ));

    // 4. Duplicate map keys refused.
    let dup_keys = r#"
PluginTrustStore(
    schema: 1,
    global_plugins: {},
    dev_plugins: {},
    workspaces: {
        "/tmp/a": WorkspaceTrustRecord(trusted: true, plugins: {}),
        "/tmp/a": WorkspaceTrustRecord(trusted: false, plugins: {}),
    },
)
"#;
    assert!(matches!(
        TrustStore::from_ron_str(dup_keys),
        Err(PluginError::TrustStoreCorrupt(_))
    ));

    // 5. Semantic violation (sidecar consent without `native_exec_trusted`) refused.
    let bad_sidecar = r#"
PluginTrustStore(
    schema: 1,
    global_plugins: {
        "example.omnia.bad": PluginTrustRecord(
            enabled: true,
            granted_level: sidecar,
            consent_granted: true,
            native_exec_trusted: false,
            granted_capabilities: ["sidecar.exec"],
            granted_net_hosts: [],
            granted_memory_mib: None,
            sidecar_pins: {},
            signature: None,
        ),
    },
    dev_plugins: {},
    workspaces: {},
)
"#;
    assert!(matches!(
        TrustStore::from_ron_str(bad_sidecar),
        Err(PluginError::TrustStoreCorrupt(_))
    ));

    // 6. Oversized file refused before parsing.
    let huge_path = scratch.path().join("huge.ron");
    let huge = vec![b' '; (MAX_TRUST_STORE_BYTES + 16) as usize];
    fs::write(&huge_path, huge).unwrap();
    assert!(matches!(
        TrustStore::load(&huge_path),
        Err(PluginError::TrustStoreCorrupt(_))
    ));
}

// ============================================================================
// Lifecycle transitions: fault quarantine (`ED13`), disable persistence, safe mode
// ============================================================================

#[test]
fn lifecycle_fault_quarantine_disable_and_safe_mode() {
    let scratch = Scratch::new();
    let user_dir = scratch.path().join("plugins");
    let id = PluginId::parse("example.omnia.worker").unwrap();
    create_wasm_dir(
        &user_dir.join("worker"),
        id.as_str(),
        "0.1.0",
        "^0.1",
        &["doc.read"],
        &[],
        None,
    );

    let mut host = PluginHost::discover(
        DiscoveryConfig::default().with_user_plugins_dir(&user_dir),
        TrustStore::new(),
    )
    .unwrap();
    let req = match &host.get(&id).unwrap().state {
        PluginState::PendingConsent(req) => (**req).clone(),
        other => panic!("expected PendingConsent, got {other:?}"),
    };
    host.grant_consent(&id, ConsentApproval::from_request(&req))
        .unwrap();
    host.activate(&id).unwrap();
    assert_eq!(host.get(&id).unwrap().state, PluginState::Active);

    // Fault quarantine (`ED13`): cannot auto-activate or enable until explicit `reload_faulted`.
    host.mark_faulted(&id, "wasm trap: unreachable").unwrap();
    assert!(!host.get(&id).unwrap().state.is_runnable());
    assert!(matches!(
        host.activate(&id),
        Err(PluginError::InvalidLifecycleTransition { .. })
    ));
    assert!(matches!(
        host.enable(&id),
        Err(PluginError::InvalidLifecycleTransition { .. })
    ));

    host.reload_faulted(&id).unwrap();
    assert_eq!(host.get(&id).unwrap().state, PluginState::Ready);

    // Disable persists across reload.
    host.disable(&id).unwrap();
    assert_eq!(host.get(&id).unwrap().state, PluginState::Disabled);
    let saved_trust = host.trust_store().clone();
    let mut host2 = PluginHost::discover(
        DiscoveryConfig::default().with_user_plugins_dir(&user_dir),
        saved_trust,
    )
    .unwrap();
    assert_eq!(host2.get(&id).unwrap().state, PluginState::Disabled);
    host2.enable(&id).unwrap();
    assert_eq!(host2.get(&id).unwrap().state, PluginState::Ready);

    // Safe mode (`--safe-mode`, `ED13`) disables all plugins and refuses enable/activate.
    let mut safe_host = PluginHost::discover(
        DiscoveryConfig::default()
            .with_user_plugins_dir(&user_dir)
            .with_safe_mode(true),
        host2.trust_store().clone(),
    )
    .unwrap();
    assert_eq!(safe_host.get(&id).unwrap().state, PluginState::Disabled);
    assert!(safe_host.runnable_plugins().next().is_none());
    assert!(matches!(
        safe_host.enable(&id),
        Err(PluginError::InvalidLifecycleTransition { .. })
    ));
}

#[cfg(unix)]
#[test]
fn trust_store_and_cache_refuse_symlinks() {
    use std::os::unix::fs::symlink;

    let scratch = Scratch::new();
    let real_file = scratch.path().join("real.ron");
    TrustStore::new().save(&real_file).unwrap();
    let link_file = scratch.path().join("link.ron");
    symlink(&real_file, &link_file).unwrap();

    assert!(matches!(
        TrustStore::load(&link_file),
        Err(PluginError::Link(_))
    ));
    assert!(matches!(
        TrustStore::new().save(&link_file),
        Err(PluginError::Link(_))
    ));
}

#[cfg(windows)]
#[test]
fn discovery_and_cache_refuse_windows_junction() {
    use std::process::Command;

    let scratch = Scratch::new();
    let real_plugins = scratch.path().join("real-plugins");
    create_bundle_dir(
        &real_plugins.join("b"),
        "example.omnia.junction-test",
        "0.1.0",
        "^0.1",
    );

    let workspace = scratch.path().join("workspace");
    let omnia_dir = workspace.join(".omnia");
    fs::create_dir_all(&omnia_dir).unwrap();
    let junction_plugins = omnia_dir.join("plugins");

    let status = Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            &junction_plugins.to_string_lossy(),
            &real_plugins.to_string_lossy(),
        ])
        .status()
        .expect("mklink /J failed to run");
    assert!(status.success(), "mklink /J did not succeed");

    let host = PluginHost::discover(
        DiscoveryConfig::default().with_workspace_root(&workspace),
        TrustStore::new(),
    )
    .unwrap();
    assert!(host.plugin_ids().is_empty());
    assert!(
        host.diagnostics()
            .iter()
            .any(|d| d.message.contains("links are not allowed"))
    );

    // Also verify a Windows junction placed at `<cache_dir>/omnia/trusted-bin/<sha256>` is
    // refused by `stage_sidecar` and `verify_staged_sidecar` (`EINV8`).
    let user_dir = scratch.path().join("sidecar-plugins");
    let sidecar_dir = user_dir.join("junc-sidecar");
    let target = current_host_target();
    let id = PluginId::parse("example.omnia.junc-sidecar").unwrap();
    create_sidecar_dir(
        &sidecar_dir,
        id.as_str(),
        "0.1.0",
        &target,
        "tool.exe",
        (b"EXE-DATA", b"LIB-DATA"),
    );
    let mut sidecar_host = PluginHost::discover(
        DiscoveryConfig::default().with_user_plugins_dir(&user_dir),
        TrustStore::new(),
    )
    .unwrap();
    let req = match &sidecar_host.get(&id).unwrap().state {
        PluginState::PendingConsent(req) => (**req).clone(),
        other => panic!("expected PendingConsent, got {other:?}"),
    };
    sidecar_host
        .grant_consent(&id, ConsentApproval::from_request(&req))
        .unwrap();

    let cache_dir = scratch.path().join("junc-cache");
    let trusted_root = cache_dir.join("omnia").join("trusted-bin");
    fs::create_dir_all(&trusted_root).unwrap();
    let fake_target = scratch.path().join("fake-staged");
    write_file(&fake_target, "tool.exe", b"EXE-DATA");
    write_file(&fake_target, "libhelper.bin", b"LIB-DATA");
    let junction_entry = trusted_root.join(req.sidecar_digest.unwrap().to_hex());
    let status2 = Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            &junction_entry.to_string_lossy(),
            &fake_target.to_string_lossy(),
        ])
        .status()
        .expect("mklink /J failed to run");
    assert!(
        status2.success(),
        "mklink /J on cache entry did not succeed"
    );

    assert!(matches!(
        sidecar_host.stage_sidecar(&id, &cache_dir),
        Err(PluginError::Link(_))
    ));
    assert!(matches!(
        sidecar_host.trust_store().verify_staged_sidecar(
            &TrustScope::UserGlobal,
            &sidecar_host.get(&id).unwrap().manifest,
            &target,
            &cache_dir,
        ),
        Err(PluginError::Link(_))
    ));
}

// ============================================================================
// Pass-1 review regression tests (ED13, EINV9, EQ4)
// ============================================================================

#[test]
fn review_f1_faulted_quarantine_persists_across_rediscover_until_reload_or_rebuild() {
    let scratch = Scratch::new();
    let user_dir = scratch.path().join("plugins");
    let plugin_dir = user_dir.join("quarantine-worker");
    let id = PluginId::parse("example.omnia.quarantine-worker").unwrap();

    create_wasm_dir(
        &plugin_dir,
        id.as_str(),
        "0.1.0",
        "^0.1",
        &["doc.read"],
        &[],
        None,
    );

    let mut host = PluginHost::discover(
        DiscoveryConfig::default().with_user_plugins_dir(&user_dir),
        TrustStore::new(),
    )
    .unwrap();
    let req = match &host.get(&id).unwrap().state {
        PluginState::PendingConsent(req) => (**req).clone(),
        other => panic!("expected PendingConsent, got {other:?}"),
    };
    host.grant_consent(&id, ConsentApproval::from_request(&req))
        .unwrap();
    host.activate(&id).unwrap();
    assert_eq!(host.get(&id).unwrap().state, PluginState::Active);

    // Quarantine the plugin after a runtime fault (`ED13`).
    host.mark_faulted(&id, "wasm trap: oom").unwrap();
    assert_eq!(
        host.get(&id).unwrap().state,
        PluginState::Faulted {
            reason: "wasm trap: oom".into()
        }
    );

    // Unchanged plugin MUST remain quarantined across `rediscover()`.
    host.rediscover().unwrap();
    assert_eq!(
        host.get(&id).unwrap().state,
        PluginState::Faulted {
            reason: "wasm trap: oom".into()
        }
    );
    assert!(!host.get(&id).unwrap().state.is_runnable());
    assert!(matches!(
        host.activate(&id),
        Err(PluginError::InvalidLifecycleTransition { .. })
    ));
    assert!(matches!(
        host.enable(&id),
        Err(PluginError::InvalidLifecycleTransition { .. })
    ));

    // Explicit user reload clears quarantine.
    host.reload_faulted(&id).unwrap();
    assert_eq!(host.get(&id).unwrap().state, PluginState::Ready);
    host.activate(&id).unwrap();
    assert_eq!(host.get(&id).unwrap().state, PluginState::Active);

    // If the plugin is faulted and then rebuilt on disk (digest changes, same permissions),
    // `rediscover()` re-evaluates cleanly into `Ready`.
    host.mark_faulted(&id, "wasm trap: second").unwrap();
    write_file(
        &plugin_dir,
        "wasm/plugin.wasm",
        b"\0asm\x01\0\0\0rebuilt-v2",
    );
    host.rediscover().unwrap();
    assert_eq!(host.get(&id).unwrap().state, PluginState::Ready);
}

#[test]
fn review_f2_discovery_ignores_unrelated_files_and_refuses_overflow_deterministically() {
    // Part (a): > MAX_DISCOVERY_ENTRIES unrelated regular files do not block discovering valid
    // plugins (`EINV9`).
    let scratch_a = Scratch::new();
    let dir_a = scratch_a.path().join("plugins");
    fs::create_dir_all(&dir_a).unwrap();
    for i in 0..(MAX_DISCOVERY_ENTRIES + 50) {
        fs::write(dir_a.join(format!("notes-{i:04}.txt")), b"ignore").unwrap();
    }
    let id_1 = PluginId::parse("example.omnia.keep-one").unwrap();
    let id_2 = PluginId::parse("example.omnia.keep-two").unwrap();
    create_bundle_dir(&dir_a.join("keep-one"), id_1.as_str(), "0.1.0", "^0.1");
    create_bundle_dir(&dir_a.join("keep-two"), id_2.as_str(), "0.1.0", "^0.1");

    let host_a = PluginHost::discover(
        DiscoveryConfig::default().with_user_plugins_dir(&dir_a),
        TrustStore::new(),
    )
    .unwrap();
    assert_eq!(host_a.plugin_ids(), vec![id_1, id_2]);
    assert!(host_a.diagnostics().is_empty());

    // Part (b): > MAX_DISCOVERY_ENTRIES actual plugin candidates refuse the whole directory
    // deterministically rather than loading an arbitrary unsorted subset (`EINV9`).
    let scratch_b = Scratch::new();
    let dir_b = scratch_b.path().join("plugins");
    fs::create_dir_all(&dir_b).unwrap();
    create_bundle_dir(
        &dir_b.join("valid-bundle"),
        "example.omnia.overflow-victim",
        "0.1.0",
        "^0.1",
    );
    for i in 0..MAX_DISCOVERY_ENTRIES {
        fs::write(dir_b.join(format!("cand-{i:04}.oplugin")), b"stub").unwrap();
    }

    let host_b = PluginHost::discover(
        DiscoveryConfig::default().with_user_plugins_dir(&dir_b),
        TrustStore::new(),
    )
    .unwrap();
    assert!(host_b.plugin_ids().is_empty());
    assert_eq!(host_b.diagnostics().len(), 1);
    assert_eq!(host_b.diagnostics()[0].scope, PluginScope::UserGlobal);
    assert!(
        host_b.diagnostics()[0]
            .message
            .contains(&MAX_DISCOVERY_ENTRIES.to_string())
    );
}

#[test]
fn review_f3_trusted_signature_verified_true_is_refused() {
    let scratch = Scratch::new();
    let user_dir = scratch.path().join("plugins");
    let sidecar_dir = user_dir.join("sig-sidecar");
    let target = current_host_target();
    let exe_name = if cfg!(windows) {
        "sig-tool.exe"
    } else {
        "sig-tool"
    };
    let id = PluginId::parse("example.omnia.sig-check").unwrap();
    create_sidecar_dir(
        &sidecar_dir,
        id.as_str(),
        "0.1.0",
        &target,
        exe_name,
        (b"BIN", b"LIB"),
    );

    let mut host = PluginHost::discover(
        DiscoveryConfig::default().with_user_plugins_dir(&user_dir),
        TrustStore::new(),
    )
    .unwrap();
    let req = match &host.get(&id).unwrap().state {
        PluginState::PendingConsent(req) => (**req).clone(),
        other => panic!("expected PendingConsent, got {other:?}"),
    };

    // Part (a): Forging `verified: true` in `ConsentApproval` is refused (`EQ4`).
    let mut forged_approval = ConsentApproval::from_request(&req);
    forged_approval.signature = Some(TrustedSignature {
        algorithm: "ed25519".into(),
        key_id: "publisher-key-2026".into(),
        value: "not-a-signature".into(),
        verified: true,
    });
    assert!(matches!(
        host.grant_consent(&id, forged_approval.clone()),
        Err(PluginError::InvalidField { ref field, .. }) if field == "signature.verified"
    ));

    let sidecar_src = PluginSource::open_dir(&sidecar_dir).unwrap();
    let digest = sidecar_src
        .subtree_digest(&format!("bin/{target}"))
        .unwrap();
    let mut direct_store = TrustStore::new();
    assert!(matches!(
        direct_store.record_consent(
            &TrustScope::UserGlobal,
            sidecar_src.manifest(),
            forged_approval,
            Some((target.as_str(), digest)),
        ),
        Err(PluginError::InvalidField { ref field, .. }) if field == "signature.verified"
    ));

    // Part (b): Hand-edited `plugin-trust.ron` with `verified: true` is refused on load (`EQ4`).
    host.grant_consent(&id, ConsentApproval::from_request(&req))
        .unwrap();
    let trust_path = scratch.path().join(TRUST_STORE_FILENAME);
    host.trust_store().save(&trust_path).unwrap();
    let valid_ron = fs::read_to_string(&trust_path).unwrap();
    assert!(valid_ron.contains("verified: false"));
    let forged_ron = valid_ron.replace("verified: false", "verified: true");
    assert!(matches!(
        TrustStore::from_ron_str(&forged_ron),
        Err(PluginError::TrustStoreCorrupt(_))
    ));
    fs::write(&trust_path, &forged_ron).unwrap();
    assert!(matches!(
        TrustStore::load(&trust_path),
        Err(PluginError::TrustStoreCorrupt(_))
    ));

    // Part (c): Mutating in-memory `verified = true` is also refused on `save()`.
    let mut tampered_store = host.trust_store().clone();
    tampered_store
        .global_plugins
        .get_mut(&id)
        .unwrap()
        .signature
        .as_mut()
        .unwrap()
        .verified = true;
    assert!(matches!(
        tampered_store.save(&trust_path),
        Err(PluginError::TrustStoreCorrupt(_))
    ));
}

#[test]
fn review_p5_dev_dirs_lexical_dotdot_normalization_deduplicates() {
    let scratch = Scratch::new();
    let dev_root = scratch.path().join("dev");
    let plugin_dir = dev_root.join("my-plugin");
    let sibling_dir = scratch.path().join("sibling");
    fs::create_dir_all(&sibling_dir).unwrap();

    let id = PluginId::parse("example.omnia.dev-dedup").unwrap();
    create_bundle_dir(&plugin_dir, id.as_str(), "0.1.0", "^0.1");

    let alias_cur = dev_root.join(".").join("my-plugin");
    let alias_dotdot = sibling_dir.join("..").join("dev").join("my-plugin");

    // Listing the same plugin via direct path, `./`, `../`, AND its parent container dir must
    // deduplicate cleanly without triggering a false `DuplicatePluginInScope`.
    let host = PluginHost::discover(
        DiscoveryConfig::default().with_dev_dirs(vec![
            alias_dotdot,
            plugin_dir,
            alias_cur,
            dev_root.clone(),
        ]),
        TrustStore::new(),
    )
    .unwrap();

    assert_eq!(host.plugin_ids(), vec![id.clone()]);
    assert_eq!(host.get(&id).unwrap().state, PluginState::Ready);
    assert!(host.diagnostics().is_empty());
}
