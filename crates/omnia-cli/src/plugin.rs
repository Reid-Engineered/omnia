//! `omnia plugin` subcommand implementation (`E1.4`, `ED7`, `ED8`, `ED10`, `ED12`, `ED13`,
//! `EK1`–`EK4`, `EK11`, `EK12`, `EINV8`–`EINV10`).
//!
//! Thin CLI transport over `omnia_plugin`: all manifest parsing, `.oplugin` validation/packing,
//! `TrustStore` consent/pinning, `PluginHost` discovery/lifecycle, and `Level0Registry` asset
//! validation are delegated directly to `omnia-plugin`.

use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command as ProcessCommand,
    sync::atomic::{AtomicU64, Ordering},
};

use omnia_plugin::{
    ConsentApproval, DiscoveryConfig, Level0Registry, LoadOptions, LoadedBundle,
    MAX_ARCHIVE_SIDECAR, NATIVE_EXEC_WARNING, PluginDirs, PluginError, PluginHost, PluginId,
    PluginLevel, PluginRecord, PluginScope, PluginSource, PluginSourceKind, PluginState,
    TrustScope, TrustStore, pack_oplugin_bytes, pack_oplugin_with_options, sha256_bytes,
};
use serde_json::{Value, json};
use std::io::Read as _;

use crate::{EXIT_FAILURE, EXIT_OK};

const DEV_DIRS_FILENAME: &str = "plugin-dev-dirs.json";
const MAX_DEV_DIRS_BYTES: u64 = 1024 * 1024;
const MAX_DEV_DIRS_COUNT: usize = 1_024;
const MAX_GIT_REF_BYTES: usize = 256;
const MAX_SUBDIR_DEPTH: usize = 8;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub const PLUGIN_USAGE: &str = "\
usage: omnia plugin <subcommand> [options]

subcommands:
  verify <PATH>                   verify a .oplugin archive or unpacked plugin folder
  pack <DIR> <OUT.oplugin>        pack an unpacked plugin folder into a deterministic .oplugin
  install <SOURCE> [OPTIONS]      install from .oplugin, unpacked folder (--dev to link), or Git URL
  list [OPTIONS]                  list discovered plugins in deterministic PluginId order
  enable <PLUGIN_ID> [OPTIONS]    enable a plugin (requires explicit consent flags for Level 1/2)
  disable <PLUGIN_ID> [OPTIONS]   disable a plugin in the trust store
  remove <PLUGIN_ID> [OPTIONS]    remove an installed plugin or unlink a dev plugin
  help                            print this text

common options:
  --config-dir DIR                override Omnia configuration directory (EK11)
  --cache-dir DIR                 override Omnia cache directory (EK11)
  --workspace DIR                 include workspace-local plugins under <DIR>/.omnia/plugins/
  --dev-dir DIR                   include an extra unpacked dev plugin directory (repeatable)
  --allow-reserved-id             allow reserved omnia.* / org.omnia.* plugin IDs (dev mode)
  --json                          emit structured JSON output on stdout

install options:
  --scope user|workspace|dev      install scope (default: workspace with --workspace, else user)
  --dev                           link unpacked directory in-place as a dev plugin
  --git                           treat SOURCE as a Git repository URL or local bare repository
  --rev REF                       pinned Git tag or commit SHA
  --tag TAG                       pinned Git tag
  --commit SHA                    pinned Git commit SHA
  --subdir PATH                   relative subdirectory inside Git repository
  --force                         replace an existing installed plugin in the target scope

enable options:
  --trust-workspace               explicitly trust --workspace before enabling workspace plugins
  --grant-consent                 explicitly grant requested capabilities / net.hosts / memory
  --trust-native-exec             explicitly approve Level 2 native executable warning & SHA-256
  --safe-mode                     evaluate lifecycle in --safe-mode (ED13)
";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InstallScopeArg {
    User,
    Workspace,
    Dev,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RemoveScopeArg {
    User,
    Workspace,
    Dev,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GitPin {
    Rev(String),
    Tag(String),
    Commit(String),
}

impl GitPin {
    fn as_str(&self) -> &str {
        match self {
            Self::Rev(s) | Self::Tag(s) | Self::Commit(s) => s,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CommonOpts {
    config_dir: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    workspace: Option<PathBuf>,
    dev_dirs: Vec<PathBuf>,
    allow_reserved_id: bool,
    json: bool,
}

impl CommonOpts {
    fn load_options(&self) -> LoadOptions {
        LoadOptions::default().with_allow_reserved_ids(self.allow_reserved_id)
    }

    fn resolve_dirs(&self) -> Result<PluginDirs, String> {
        match (&self.config_dir, &self.cache_dir) {
            (Some(cfg), Some(cache)) => Ok(PluginDirs::new(cfg, cache)),
            (Some(cfg), None) => Ok(PluginDirs::new(cfg, cfg.join("cache"))),
            (None, Some(cache)) => {
                let base = PluginDirs::from_env().ok_or_else(|| {
                    "could not determine Omnia config directory from environment; pass --config-dir"
                        .to_owned()
                })?;
                Ok(PluginDirs::new(base.config_dir, cache))
            }
            (None, None) => PluginDirs::from_env().ok_or_else(|| {
                "could not determine Omnia config/cache directories from environment; pass --config-dir and --cache-dir"
                    .to_owned()
            }),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum PluginCommand {
    Help,
    Verify {
        path: PathBuf,
        allow_reserved_id: bool,
        json: bool,
    },
    Pack {
        dir: PathBuf,
        out: PathBuf,
        allow_reserved_id: bool,
        json: bool,
    },
    Install {
        source: String,
        common: CommonOpts,
        scope: Option<InstallScopeArg>,
        dev: bool,
        git: bool,
        pin: Option<GitPin>,
        subdir: Option<String>,
        force: bool,
    },
    List {
        common: CommonOpts,
        safe_mode: bool,
    },
    Enable {
        plugin_id: String,
        common: CommonOpts,
        trust_workspace: bool,
        grant_consent: bool,
        trust_native_exec: bool,
        safe_mode: bool,
    },
    Disable {
        plugin_id: String,
        common: CommonOpts,
    },
    Remove {
        plugin_id: String,
        common: CommonOpts,
        scope: Option<RemoveScopeArg>,
    },
}

pub fn parse(args: &[OsString]) -> Result<PluginCommand, String> {
    let Some((sub, rest)) = args.split_first() else {
        return Err("missing `plugin` subcommand".to_owned());
    };
    let sub_str = sub.to_str().unwrap_or("");
    match sub_str {
        "help" | "--help" | "-h" => {
            if let Some(extra) = rest.first() {
                return Err(format!("unexpected argument `{}`", extra.to_string_lossy()));
            }
            Ok(PluginCommand::Help)
        }
        "verify" => parse_verify(rest),
        "pack" => parse_pack(rest),
        "install" => parse_install(rest),
        "list" => parse_list(rest),
        "enable" => parse_enable(rest),
        "disable" => parse_disable(rest),
        "remove" => parse_remove(rest),
        _ => Err(format!(
            "unknown `plugin` subcommand `{}`",
            sub.to_string_lossy()
        )),
    }
}

pub fn run(command: PluginCommand, stdout: &mut dyn Write, stderr: &mut dyn Write) -> u8 {
    match execute(command, stdout, stderr) {
        Ok(code) => code,
        Err(err) => {
            let _ = writeln!(stderr, "omnia plugin: {err}");
            EXIT_FAILURE
        }
    }
}

fn execute(
    command: PluginCommand,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<u8, String> {
    match command {
        PluginCommand::Help => {
            stdout
                .write_all(PLUGIN_USAGE.as_bytes())
                .map_err(|e| e.to_string())?;
            Ok(EXIT_OK)
        }
        PluginCommand::Verify {
            path,
            allow_reserved_id,
            json,
        } => cmd_verify(&path, allow_reserved_id, json, stdout),
        PluginCommand::Pack {
            dir,
            out,
            allow_reserved_id,
            json,
        } => cmd_pack(&dir, &out, allow_reserved_id, json, stdout),
        PluginCommand::Install {
            source,
            common,
            scope,
            dev,
            git,
            pin,
            subdir,
            force,
        } => cmd_install(
            &InstallRequest {
                source: &source,
                common: &common,
                scope,
                dev,
                git,
                pin: pin.as_ref(),
                subdir: subdir.as_deref(),
                force,
            },
            stdout,
        ),
        PluginCommand::List { common, safe_mode } => cmd_list(&common, safe_mode, stdout, stderr),
        PluginCommand::Enable {
            plugin_id,
            common,
            trust_workspace,
            grant_consent,
            trust_native_exec,
            safe_mode,
        } => cmd_enable(
            &EnableRequest {
                plugin_id: &plugin_id,
                common: &common,
                trust_workspace,
                grant_consent,
                trust_native_exec,
                safe_mode,
            },
            stdout,
            stderr,
        ),
        PluginCommand::Disable { plugin_id, common } => cmd_disable(&plugin_id, &common, stdout),
        PluginCommand::Remove {
            plugin_id,
            common,
            scope,
        } => cmd_remove(&plugin_id, &common, scope, stdout),
    }
}

// ============================================================================
// Argument parsing
// ============================================================================

fn take_path_value(
    flag: &str,
    inline: Option<&str>,
    iter: &mut std::slice::Iter<'_, OsString>,
) -> Result<PathBuf, String> {
    match inline {
        Some(val) if !val.is_empty() => Ok(PathBuf::from(val)),
        Some(_) => Err(format!("`{flag}` requires a non-empty path")),
        None => iter
            .next()
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| format!("`{flag}` requires a directory argument")),
    }
}

fn take_string_value(
    flag: &str,
    inline: Option<&str>,
    iter: &mut std::slice::Iter<'_, OsString>,
) -> Result<String, String> {
    match inline {
        Some(val) if !val.is_empty() => Ok(val.to_owned()),
        Some(_) => Err(format!("`{flag}` requires a non-empty value")),
        None => iter
            .next()
            .ok_or_else(|| format!("`{flag}` requires a value"))?
            .to_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| format!("`{flag}` must be non-empty valid UTF-8")),
    }
}

fn try_parse_common_flag(
    arg: &OsString,
    iter: &mut std::slice::Iter<'_, OsString>,
    common: &mut CommonOpts,
) -> Result<bool, String> {
    let s = arg.to_str();
    match s {
        Some("--config-dir") => {
            common.config_dir = Some(take_path_value("--config-dir", None, iter)?);
            Ok(true)
        }
        Some("--cache-dir") => {
            common.cache_dir = Some(take_path_value("--cache-dir", None, iter)?);
            Ok(true)
        }
        Some("--workspace") => {
            common.workspace = Some(take_path_value("--workspace", None, iter)?);
            Ok(true)
        }
        Some("--dev-dir") => {
            common
                .dev_dirs
                .push(take_path_value("--dev-dir", None, iter)?);
            Ok(true)
        }
        Some("--allow-reserved-id") => {
            common.allow_reserved_id = true;
            Ok(true)
        }
        Some("--json") => {
            common.json = true;
            Ok(true)
        }
        _ => {
            if let Some(val) = s.and_then(|v| v.strip_prefix("--config-dir=")) {
                common.config_dir = Some(take_path_value("--config-dir", Some(val), iter)?);
                return Ok(true);
            }
            if let Some(val) = s.and_then(|v| v.strip_prefix("--cache-dir=")) {
                common.cache_dir = Some(take_path_value("--cache-dir", Some(val), iter)?);
                return Ok(true);
            }
            if let Some(val) = s.and_then(|v| v.strip_prefix("--workspace=")) {
                common.workspace = Some(take_path_value("--workspace", Some(val), iter)?);
                return Ok(true);
            }
            if let Some(val) = s.and_then(|v| v.strip_prefix("--dev-dir=")) {
                common
                    .dev_dirs
                    .push(take_path_value("--dev-dir", Some(val), iter)?);
                return Ok(true);
            }
            Ok(false)
        }
    }
}

fn parse_verify(args: &[OsString]) -> Result<PluginCommand, String> {
    let mut allow_reserved_id = false;
    let mut json = false;
    let mut positional: Vec<PathBuf> = Vec::new();
    let mut end_of_opts = false;

    for arg in args {
        let bytes = arg.as_encoded_bytes();
        if !end_of_opts && bytes == b"--" {
            end_of_opts = true;
            continue;
        }
        if !end_of_opts {
            match arg.to_str() {
                Some("--allow-reserved-id") => {
                    allow_reserved_id = true;
                    continue;
                }
                Some("--json") => {
                    json = true;
                    continue;
                }
                _ if bytes.starts_with(b"-") => {
                    return Err(format!("unknown option `{}`", arg.to_string_lossy()));
                }
                _ => {}
            }
        }
        positional.push(PathBuf::from(arg));
    }

    match positional.as_slice() {
        [path] => Ok(PluginCommand::Verify {
            path: path.clone(),
            allow_reserved_id,
            json,
        }),
        [] => Err("`plugin verify` requires <PATH>".to_owned()),
        _ => Err("`plugin verify` takes exactly one <PATH>".to_owned()),
    }
}

fn parse_pack(args: &[OsString]) -> Result<PluginCommand, String> {
    let mut allow_reserved_id = false;
    let mut json = false;
    let mut out_flag: Option<PathBuf> = None;
    let mut positional: Vec<PathBuf> = Vec::new();
    let mut iter = args.iter();
    let mut end_of_opts = false;

    while let Some(arg) = iter.next() {
        let bytes = arg.as_encoded_bytes();
        if !end_of_opts && bytes == b"--" {
            end_of_opts = true;
            continue;
        }
        if !end_of_opts {
            let s = arg.to_str();
            if s == Some("--allow-reserved-id") {
                allow_reserved_id = true;
                continue;
            }
            if s == Some("--json") {
                json = true;
                continue;
            }
            if s == Some("--out") || s == Some("-o") {
                out_flag = Some(take_path_value("--out", None, &mut iter)?);
                continue;
            }
            if let Some(val) = s.and_then(|v| v.strip_prefix("--out=")) {
                out_flag = Some(take_path_value("--out", Some(val), &mut iter)?);
                continue;
            }
            if bytes.starts_with(b"-") {
                return Err(format!("unknown option `{}`", arg.to_string_lossy()));
            }
        }
        positional.push(PathBuf::from(arg));
    }

    match (positional.as_slice(), out_flag) {
        ([dir, out], None) => Ok(PluginCommand::Pack {
            dir: dir.clone(),
            out: out.clone(),
            allow_reserved_id,
            json,
        }),
        ([dir], Some(out)) => Ok(PluginCommand::Pack {
            dir: dir.clone(),
            out,
            allow_reserved_id,
            json,
        }),
        ([_, _], Some(_)) => {
            Err("`plugin pack` accepts either <OUT.oplugin> or --out, not both".to_owned())
        }
        ([_], None) => Err("`plugin pack` requires <DIR> and <OUT.oplugin>".to_owned()),
        ([], _) => Err("`plugin pack` requires <DIR> and <OUT.oplugin>".to_owned()),
        _ => Err("`plugin pack` takes at most <DIR> and <OUT.oplugin>".to_owned()),
    }
}

fn parse_install_scope(val: &str) -> Result<InstallScopeArg, String> {
    match val {
        "user" => Ok(InstallScopeArg::User),
        "workspace" => Ok(InstallScopeArg::Workspace),
        "dev" => Ok(InstallScopeArg::Dev),
        _ => Err(format!(
            "invalid `--scope` value `{val}` (expected user, workspace, or dev)"
        )),
    }
}

fn set_pin(slot: &mut Option<GitPin>, next: GitPin) -> Result<(), String> {
    if slot.is_some() {
        return Err("specify at most one of --rev, --tag, or --commit".to_owned());
    }
    *slot = Some(next);
    Ok(())
}

fn parse_install(args: &[OsString]) -> Result<PluginCommand, String> {
    let mut common = CommonOpts::default();
    let mut scope: Option<InstallScopeArg> = None;
    let mut dev = false;
    let mut git = false;
    let mut pin: Option<GitPin> = None;
    let mut subdir: Option<String> = None;
    let mut force = false;
    let mut positional: Vec<String> = Vec::new();
    let mut iter = args.iter();
    let mut end_of_opts = false;

    while let Some(arg) = iter.next() {
        let bytes = arg.as_encoded_bytes();
        if !end_of_opts && bytes == b"--" {
            end_of_opts = true;
            continue;
        }
        if !end_of_opts {
            if try_parse_common_flag(arg, &mut iter, &mut common)? {
                continue;
            }
            let s = arg.to_str();
            if s == Some("--dev") {
                dev = true;
                continue;
            }
            if s == Some("--git") {
                git = true;
                continue;
            }
            if s == Some("--force") {
                force = true;
                continue;
            }
            if s == Some("--scope") {
                let val = take_string_value("--scope", None, &mut iter)?;
                scope = Some(parse_install_scope(&val)?);
                continue;
            }
            if let Some(val) = s.and_then(|v| v.strip_prefix("--scope=")) {
                scope = Some(parse_install_scope(val)?);
                continue;
            }
            if s == Some("--rev") {
                let val = take_string_value("--rev", None, &mut iter)?;
                set_pin(&mut pin, GitPin::Rev(val))?;
                continue;
            }
            if let Some(val) = s.and_then(|v| v.strip_prefix("--rev=")) {
                let val = take_string_value("--rev", Some(val), &mut iter)?;
                set_pin(&mut pin, GitPin::Rev(val))?;
                continue;
            }
            if s == Some("--tag") {
                let val = take_string_value("--tag", None, &mut iter)?;
                set_pin(&mut pin, GitPin::Tag(val))?;
                continue;
            }
            if let Some(val) = s.and_then(|v| v.strip_prefix("--tag=")) {
                let val = take_string_value("--tag", Some(val), &mut iter)?;
                set_pin(&mut pin, GitPin::Tag(val))?;
                continue;
            }
            if s == Some("--commit") {
                let val = take_string_value("--commit", None, &mut iter)?;
                set_pin(&mut pin, GitPin::Commit(val))?;
                continue;
            }
            if let Some(val) = s.and_then(|v| v.strip_prefix("--commit=")) {
                let val = take_string_value("--commit", Some(val), &mut iter)?;
                set_pin(&mut pin, GitPin::Commit(val))?;
                continue;
            }
            if s == Some("--subdir") {
                subdir = Some(take_string_value("--subdir", None, &mut iter)?);
                continue;
            }
            if let Some(val) = s.and_then(|v| v.strip_prefix("--subdir=")) {
                subdir = Some(take_string_value("--subdir", Some(val), &mut iter)?);
                continue;
            }
            if bytes.starts_with(b"-") {
                return Err(format!("unknown option `{}`", arg.to_string_lossy()));
            }
        }
        let s = arg
            .to_str()
            .ok_or_else(|| "plugin install source must be valid UTF-8".to_owned())?;
        positional.push(s.to_owned());
    }

    let source = match positional.as_slice() {
        [src] => src.clone(),
        [] => return Err("`plugin install` requires <SOURCE>".to_owned()),
        _ => return Err("`plugin install` takes exactly one <SOURCE>".to_owned()),
    };

    if dev
        && matches!(
            scope,
            Some(InstallScopeArg::User | InstallScopeArg::Workspace)
        )
    {
        return Err(
            "`--dev` cannot be combined with `--scope user` or `--scope workspace`".to_owned(),
        );
    }
    if matches!(scope, Some(InstallScopeArg::Dev)) {
        // Normalize `--scope dev` to `dev = true`.
        return Ok(PluginCommand::Install {
            source,
            common,
            scope: Some(InstallScopeArg::Dev),
            dev: true,
            git,
            pin,
            subdir,
            force,
        });
    }
    if dev && (git || pin.is_some()) {
        return Err(
            "`--dev` links an unpacked folder in-place and cannot be used with Git options"
                .to_owned(),
        );
    }

    Ok(PluginCommand::Install {
        source,
        common,
        scope,
        dev,
        git,
        pin,
        subdir,
        force,
    })
}

fn parse_list(args: &[OsString]) -> Result<PluginCommand, String> {
    let mut common = CommonOpts::default();
    let mut safe_mode = false;
    let mut iter = args.iter();

    while let Some(arg) = iter.next() {
        if try_parse_common_flag(arg, &mut iter, &mut common)? {
            continue;
        }
        if arg.to_str() == Some("--safe-mode") {
            safe_mode = true;
            continue;
        }
        return Err(format!("unexpected argument `{}`", arg.to_string_lossy()));
    }

    Ok(PluginCommand::List { common, safe_mode })
}

fn parse_enable(args: &[OsString]) -> Result<PluginCommand, String> {
    let mut common = CommonOpts::default();
    let mut trust_workspace = false;
    let mut grant_consent = false;
    let mut trust_native_exec = false;
    let mut safe_mode = false;
    let mut positional: Vec<String> = Vec::new();
    let mut iter = args.iter();
    let mut end_of_opts = false;

    while let Some(arg) = iter.next() {
        let bytes = arg.as_encoded_bytes();
        if !end_of_opts && bytes == b"--" {
            end_of_opts = true;
            continue;
        }
        if !end_of_opts {
            if try_parse_common_flag(arg, &mut iter, &mut common)? {
                continue;
            }
            match arg.to_str() {
                Some("--trust-workspace") => {
                    trust_workspace = true;
                    continue;
                }
                Some("--grant-consent") => {
                    grant_consent = true;
                    continue;
                }
                Some("--trust-native-exec") => {
                    trust_native_exec = true;
                    continue;
                }
                Some("--safe-mode") => {
                    safe_mode = true;
                    continue;
                }
                _ if bytes.starts_with(b"-") => {
                    return Err(format!("unknown option `{}`", arg.to_string_lossy()));
                }
                _ => {}
            }
        }
        let s = arg
            .to_str()
            .ok_or_else(|| "plugin id must be valid UTF-8".to_owned())?;
        positional.push(s.to_owned());
    }

    match positional.as_slice() {
        [plugin_id] => Ok(PluginCommand::Enable {
            plugin_id: plugin_id.clone(),
            common,
            trust_workspace,
            grant_consent,
            trust_native_exec,
            safe_mode,
        }),
        [] => Err("`plugin enable` requires <PLUGIN_ID>".to_owned()),
        _ => Err("`plugin enable` takes exactly one <PLUGIN_ID>".to_owned()),
    }
}

fn parse_disable(args: &[OsString]) -> Result<PluginCommand, String> {
    let mut common = CommonOpts::default();
    let mut positional: Vec<String> = Vec::new();
    let mut iter = args.iter();
    let mut end_of_opts = false;

    while let Some(arg) = iter.next() {
        let bytes = arg.as_encoded_bytes();
        if !end_of_opts && bytes == b"--" {
            end_of_opts = true;
            continue;
        }
        if !end_of_opts {
            if try_parse_common_flag(arg, &mut iter, &mut common)? {
                continue;
            }
            if bytes.starts_with(b"-") {
                return Err(format!("unknown option `{}`", arg.to_string_lossy()));
            }
        }
        let s = arg
            .to_str()
            .ok_or_else(|| "plugin id must be valid UTF-8".to_owned())?;
        positional.push(s.to_owned());
    }

    match positional.as_slice() {
        [plugin_id] => Ok(PluginCommand::Disable {
            plugin_id: plugin_id.clone(),
            common,
        }),
        [] => Err("`plugin disable` requires <PLUGIN_ID>".to_owned()),
        _ => Err("`plugin disable` takes exactly one <PLUGIN_ID>".to_owned()),
    }
}

fn parse_remove_scope(val: &str) -> Result<RemoveScopeArg, String> {
    match val {
        "user" => Ok(RemoveScopeArg::User),
        "workspace" => Ok(RemoveScopeArg::Workspace),
        "dev" => Ok(RemoveScopeArg::Dev),
        _ => Err(format!(
            "invalid `--scope` value `{val}` (expected user, workspace, or dev)"
        )),
    }
}

fn parse_remove(args: &[OsString]) -> Result<PluginCommand, String> {
    let mut common = CommonOpts::default();
    let mut scope: Option<RemoveScopeArg> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut iter = args.iter();
    let mut end_of_opts = false;

    while let Some(arg) = iter.next() {
        let bytes = arg.as_encoded_bytes();
        if !end_of_opts && bytes == b"--" {
            end_of_opts = true;
            continue;
        }
        if !end_of_opts {
            if try_parse_common_flag(arg, &mut iter, &mut common)? {
                continue;
            }
            let s = arg.to_str();
            if s == Some("--scope") {
                let val = take_string_value("--scope", None, &mut iter)?;
                scope = Some(parse_remove_scope(&val)?);
                continue;
            }
            if let Some(val) = s.and_then(|v| v.strip_prefix("--scope=")) {
                scope = Some(parse_remove_scope(val)?);
                continue;
            }
            if bytes.starts_with(b"-") {
                return Err(format!("unknown option `{}`", arg.to_string_lossy()));
            }
        }
        let s = arg
            .to_str()
            .ok_or_else(|| "plugin id must be valid UTF-8".to_owned())?;
        positional.push(s.to_owned());
    }

    match positional.as_slice() {
        [plugin_id] => Ok(PluginCommand::Remove {
            plugin_id: plugin_id.clone(),
            common,
            scope,
        }),
        [] => Err("`plugin remove` requires <PLUGIN_ID>".to_owned()),
        _ => Err("`plugin remove` takes exactly one <PLUGIN_ID>".to_owned()),
    }
}

// ============================================================================
// Subcommand implementations
// ============================================================================

fn validate_source_payload(
    source: &PluginSource,
) -> Result<Option<(usize, usize, usize, usize)>, String> {
    if source.manifest().level == PluginLevel::Bundle {
        let bundle = LoadedBundle::from_source(source).map_err(|e| e.to_string())?;
        Ok(Some((
            bundle.part_packs.len(),
            bundle.themes.len(),
            bundle.templates.len(),
            bundle.keymaps.len(),
        )))
    } else {
        Ok(None)
    }
}

fn cmd_verify(
    path: &Path,
    allow_reserved_id: bool,
    as_json: bool,
    stdout: &mut dyn Write,
) -> Result<u8, String> {
    let options = LoadOptions::default().with_allow_reserved_ids(allow_reserved_id);
    let source = PluginSource::open_with_options(path, options).map_err(|e| e.to_string())?;
    let tree_digest = source.verify_all().map_err(|e| e.to_string())?;
    let archive_digest = source.archive_digest().map_err(|e| e.to_string())?;
    let bundle_counts = validate_source_payload(&source)?;

    let manifest = source.manifest();
    let mut sidecar_digests = Vec::new();
    if let Some(sidecar) = &manifest.sidecar {
        for target in sidecar.targets.keys() {
            let prefix = format!("bin/{target}");
            let digest = source.subtree_digest(&prefix).map_err(|e| e.to_string())?;
            sidecar_digests.push((target.clone(), digest.to_hex()));
        }
    }

    if as_json {
        let payload = json!({
            "id": manifest.id.as_str(),
            "name": manifest.name,
            "version": manifest.version,
            "api": manifest.api.to_string(),
            "level": manifest.level.as_str(),
            "source_kind": source_kind_label(source.kind()),
            "file_count": source.file_count(),
            "tree_digest": tree_digest.to_hex(),
            "archive_digest": archive_digest.map(|d| d.to_hex()),
            "capabilities": manifest.permissions.capabilities.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
            "net_hosts": manifest.permissions.net_hosts.iter().collect::<Vec<_>>(),
            "sidecar_digests": sidecar_digests.iter().map(|(t, d)| json!({"target": t, "tree_digest": d})).collect::<Vec<_>>(),
            "bundle_counts": bundle_counts.map(|(parts, themes, templates, keymaps)| json!({
                "part_packs": parts,
                "themes": themes,
                "templates": templates,
                "keymaps": keymaps,
            })),
        });
        write_json_line(stdout, &payload)?;
    } else {
        writeln!(
            stdout,
            "verified {} {} ({}, {}, {} files)",
            manifest.id,
            manifest.version,
            manifest.level,
            source_kind_label(source.kind()),
            source.file_count()
        )
        .map_err(|e| e.to_string())?;
        writeln!(stdout, "  tree_digest: sha256:{}", tree_digest.to_hex())
            .map_err(|e| e.to_string())?;
        if let Some(digest) = archive_digest {
            writeln!(stdout, "  archive_digest: sha256:{}", digest.to_hex())
                .map_err(|e| e.to_string())?;
        }
        if !manifest.permissions.capabilities.is_empty() {
            let caps: Vec<&str> = manifest
                .permissions
                .capabilities
                .iter()
                .map(|c| c.as_str())
                .collect();
            writeln!(stdout, "  capabilities: {}", caps.join(", ")).map_err(|e| e.to_string())?;
        }
        for (target, digest) in &sidecar_digests {
            writeln!(stdout, "  sidecar[{target}]: sha256:{digest}").map_err(|e| e.to_string())?;
        }
        if let Some((parts, themes, templates, keymaps)) = bundle_counts {
            writeln!(
                stdout,
                "  bundle: {parts} part packs, {themes} themes, {templates} templates, {keymaps} keymaps"
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(EXIT_OK)
}

fn cmd_pack(
    dir: &Path,
    out: &Path,
    allow_reserved_id: bool,
    as_json: bool,
    stdout: &mut dyn Write,
) -> Result<u8, String> {
    let options = LoadOptions::default().with_allow_reserved_ids(allow_reserved_id);
    // Validate Level 0 assets before packing when level == bundle.
    let source = PluginSource::open_dir_with_options(dir, options).map_err(|e| e.to_string())?;
    validate_source_payload(&source)?;
    drop(source);

    let summary = pack_oplugin_with_options(dir, out, options).map_err(|e| e.to_string())?;
    let abs_out = std::path::absolute(out).map_err(|e| e.to_string())?;

    if as_json {
        let payload = json!({
            "id": summary.manifest.id.as_str(),
            "version": summary.manifest.version,
            "level": summary.manifest.level.as_str(),
            "output": abs_out.display().to_string(),
            "file_count": summary.file_count,
            "archive_bytes": summary.archive_bytes,
            "archive_digest": summary.archive_digest.to_hex(),
            "tree_digest": summary.tree_digest.to_hex(),
        });
        write_json_line(stdout, &payload)?;
    } else {
        writeln!(
            stdout,
            "packed {} {} -> {} ({} files, {} bytes)",
            summary.manifest.id,
            summary.manifest.version,
            abs_out.display(),
            summary.file_count,
            summary.archive_bytes
        )
        .map_err(|e| e.to_string())?;
        writeln!(
            stdout,
            "  archive_digest: sha256:{}",
            summary.archive_digest.to_hex()
        )
        .map_err(|e| e.to_string())?;
        writeln!(
            stdout,
            "  tree_digest: sha256:{}",
            summary.tree_digest.to_hex()
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(EXIT_OK)
}

struct InstallRequest<'a> {
    source: &'a str,
    common: &'a CommonOpts,
    scope: Option<InstallScopeArg>,
    dev: bool,
    git: bool,
    pin: Option<&'a GitPin>,
    subdir: Option<&'a str>,
    force: bool,
}

struct InstallReport<'a> {
    id: &'a PluginId,
    version: &'a str,
    level: PluginLevel,
    scope: PluginScope,
    installed_path: &'a Path,
    tree_digest: String,
    archive_digest: Option<String>,
    git_commit: Option<&'a str>,
}

struct EnableRequest<'a> {
    plugin_id: &'a str,
    common: &'a CommonOpts,
    trust_workspace: bool,
    grant_consent: bool,
    trust_native_exec: bool,
    safe_mode: bool,
}

fn read_verified_oplugin_bytes(
    path: &Path,
    load_opts: LoadOptions,
    expected_id: &PluginId,
    expected_tree_digest: omnia_plugin::Sha256Digest,
) -> Result<Vec<u8>, String> {
    let abs = std::path::absolute(path).map_err(|e| e.to_string())?;
    let meta = fs::symlink_metadata(&abs).map_err(|e| e.to_string())?;
    if meta.file_type().is_symlink() {
        return Err(PluginError::Link(abs.display().to_string()).to_string());
    }
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", abs.display()));
    }
    let file = File::open(&abs).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_ARCHIVE_SIDECAR.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_ARCHIVE_SIDECAR {
        return Err(PluginError::ArchiveTooLarge {
            limit: MAX_ARCHIVE_SIDECAR,
            actual: bytes.len() as u64,
        }
        .to_string());
    }
    let reopened = PluginSource::from_zip_with_options(bytes.as_slice(), load_opts)
        .map_err(|e| e.to_string())?;
    let tree_digest = reopened.verify_all().map_err(|e| e.to_string())?;
    if reopened.manifest().id != *expected_id || tree_digest != expected_tree_digest {
        return Err(format!(
            "plugin archive {} changed on disk during install",
            abs.display()
        ));
    }
    Ok(bytes)
}

fn cmd_install(req: &InstallRequest<'_>, stdout: &mut dyn Write) -> Result<u8, String> {
    let dirs = req.common.resolve_dirs()?;
    let load_opts = req.common.load_options();

    let is_dev = req.dev || matches!(req.scope, Some(InstallScopeArg::Dev));
    let target_scope = if is_dev {
        InstallScopeArg::Dev
    } else if let Some(s) = req.scope {
        s
    } else if req.common.workspace.is_some() {
        InstallScopeArg::Workspace
    } else {
        InstallScopeArg::User
    };

    if target_scope == InstallScopeArg::Workspace && req.common.workspace.is_none() {
        return Err("`--scope workspace` requires `--workspace <DIR>`".to_owned());
    }

    let is_git = req.git || is_git_source(req.source);

    if is_git {
        if is_dev {
            return Err("Git URL installs cannot use `--dev`".to_owned());
        }
        let pin = req.pin.ok_or_else(|| {
            "Git URL install requires pinning to a commit or tag (`--rev`, `--tag`, or `--commit`)"
                .to_owned()
        })?;
        return install_from_git(req, pin, target_scope, &dirs, load_opts, stdout);
    }

    if req.pin.is_some() || req.subdir.is_some() {
        return Err(
            "`--rev`, `--tag`, `--commit`, and `--subdir` apply only to Git repository installs"
                .to_owned(),
        );
    }

    let source_path = Path::new(req.source);
    if is_dev {
        return install_dev_folder(source_path, req.common, &dirs, load_opts, req.force, stdout);
    }

    let source =
        PluginSource::open_with_options(source_path, load_opts).map_err(|e| e.to_string())?;
    let tree_digest = source.verify_all().map_err(|e| e.to_string())?;
    validate_source_payload(&source)?;

    let manifest = source.manifest().clone();
    let archive_bytes = match source.kind() {
        PluginSourceKind::ZipArchive => {
            read_verified_oplugin_bytes(source_path, load_opts, &manifest.id, tree_digest)?
        }
        PluginSourceKind::Directory => {
            let (bytes, _summary) = pack_oplugin_bytes(&source).map_err(|e| e.to_string())?;
            bytes
        }
    };

    let archive_digest = sha256_bytes(&archive_bytes);
    let dest_dir = resolve_install_plugins_dir(target_scope, req.common, &dirs)?;
    let dest_path = install_archive_to_dir(&dest_dir, &manifest.id, &archive_bytes, req.force)?;

    emit_install_result(
        stdout,
        req.common.json,
        &InstallReport {
            id: &manifest.id,
            version: &manifest.version,
            level: manifest.level,
            scope: match target_scope {
                InstallScopeArg::User => PluginScope::UserGlobal,
                InstallScopeArg::Workspace => PluginScope::Workspace,
                InstallScopeArg::Dev => PluginScope::DevDir,
            },
            installed_path: &dest_path,
            tree_digest: tree_digest.to_hex(),
            archive_digest: Some(archive_digest.to_hex()),
            git_commit: None,
        },
    )?;
    Ok(EXIT_OK)
}

fn install_dev_folder(
    source_path: &Path,
    common: &CommonOpts,
    dirs: &PluginDirs,
    load_opts: LoadOptions,
    force: bool,
    stdout: &mut dyn Write,
) -> Result<u8, String> {
    let source =
        PluginSource::open_dir_with_options(source_path, load_opts).map_err(|e| e.to_string())?;
    let tree_digest = source.verify_all().map_err(|e| e.to_string())?;
    validate_source_payload(&source)?;

    let abs_dir = lexically_normalize_path(source_path).map_err(|e| e.to_string())?;
    let dev_store_path = dirs.config_dir.join(DEV_DIRS_FILENAME);
    let mut dev_dirs = load_dev_dirs(&dev_store_path)?;
    let key = path_key(&abs_dir)?;

    if !dev_dirs.contains(&key) {
        if dev_dirs.len() >= MAX_DEV_DIRS_COUNT {
            return Err(format!(
                "dev plugin link limit ({MAX_DEV_DIRS_COUNT}) exceeded"
            ));
        }
        // Check for duplicate plugin_id already linked in dev_dirs unless --force replaces it.
        let mut to_remove = Vec::new();
        for existing in &dev_dirs {
            let existing_path = PathBuf::from(existing);
            if let Ok(existing_src) = PluginSource::open_dir_with_options(&existing_path, load_opts)
                && existing_src.manifest().id == source.manifest().id
            {
                if !force {
                    return Err(format!(
                        "dev plugin {} is already linked at {}; pass --force to replace",
                        source.manifest().id,
                        existing_path.display()
                    ));
                }
                to_remove.push(existing.clone());
            }
        }
        for rem in to_remove {
            dev_dirs.remove(&rem);
        }
        dev_dirs.insert(key);
        save_dev_dirs(&dev_store_path, &dev_dirs)?;
    }

    let manifest = source.manifest();
    emit_install_result(
        stdout,
        common.json,
        &InstallReport {
            id: &manifest.id,
            version: &manifest.version,
            level: manifest.level,
            scope: PluginScope::DevDir,
            installed_path: &abs_dir,
            tree_digest: tree_digest.to_hex(),
            archive_digest: None,
            git_commit: None,
        },
    )?;
    Ok(EXIT_OK)
}

fn install_from_git(
    req: &InstallRequest<'_>,
    pin: &GitPin,
    target_scope: InstallScopeArg,
    dirs: &PluginDirs,
    load_opts: LoadOptions,
    stdout: &mut dyn Write,
) -> Result<u8, String> {
    validate_git_url(req.source)?;
    validate_git_pin(pin)?;
    if let Some(sub) = req.subdir {
        validate_relative_subdir(sub)?;
    }

    let staging = TempStagingDir::create("omnia-git-install")?;
    let checkout_dir = staging.path().join("repo");

    run_git(
        None,
        &[
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "core.symlinks=false",
            "-c",
            "submodule.recurse=false",
            "clone",
            "--no-checkout",
            "--",
            req.source,
            checkout_dir
                .to_str()
                .ok_or_else(|| "staging directory path is not valid UTF-8".to_owned())?,
        ],
    )?;

    let resolved_sha = resolve_pinned_commit(&checkout_dir, pin)?;
    if !is_commit_sha(&resolved_sha) {
        return Err(format!(
            "git resolved unexpected commit identifier {resolved_sha:?}"
        ));
    }
    run_git(
        Some(&checkout_dir),
        &[
            "-c",
            "core.symlinks=false",
            "checkout",
            "--detach",
            "--end-of-options",
            &resolved_sha,
            "--",
        ],
    )?;

    let git_meta_dir = checkout_dir.join(".git");
    if git_meta_dir.exists() {
        fs::remove_dir_all(&git_meta_dir).map_err(|e| e.to_string())?;
    }

    let plugin_dir = match req.subdir {
        Some(sub) => resolve_safe_subdir(&checkout_dir, sub)?,
        None => checkout_dir.clone(),
    };

    let source =
        PluginSource::open_dir_with_options(&plugin_dir, load_opts).map_err(|e| e.to_string())?;
    let tree_digest = source.verify_all().map_err(|e| e.to_string())?;
    validate_source_payload(&source)?;

    let (archive_bytes, summary) = pack_oplugin_bytes(&source).map_err(|e| e.to_string())?;
    let dest_dir = resolve_install_plugins_dir(target_scope, req.common, dirs)?;
    let dest_path =
        install_archive_to_dir(&dest_dir, &summary.manifest.id, &archive_bytes, req.force)?;

    emit_install_result(
        stdout,
        req.common.json,
        &InstallReport {
            id: &summary.manifest.id,
            version: &summary.manifest.version,
            level: summary.manifest.level,
            scope: match target_scope {
                InstallScopeArg::User => PluginScope::UserGlobal,
                InstallScopeArg::Workspace => PluginScope::Workspace,
                InstallScopeArg::Dev => PluginScope::DevDir,
            },
            installed_path: &dest_path,
            tree_digest: tree_digest.to_hex(),
            archive_digest: Some(summary.archive_digest.to_hex()),
            git_commit: Some(&resolved_sha),
        },
    )?;
    Ok(EXIT_OK)
}

fn emit_install_result(
    stdout: &mut dyn Write,
    as_json: bool,
    report: &InstallReport<'_>,
) -> Result<(), String> {
    if as_json {
        let payload = json!({
            "id": report.id.as_str(),
            "version": report.version,
            "level": report.level.as_str(),
            "scope": report.scope.as_str(),
            "path": report.installed_path.display().to_string(),
            "tree_digest": report.tree_digest,
            "archive_digest": report.archive_digest,
            "git_commit": report.git_commit,
        });
        write_json_line(stdout, &payload)
    } else {
        writeln!(
            stdout,
            "installed {} {} ({}, {}) -> {}",
            report.id,
            report.version,
            report.level,
            report.scope,
            report.installed_path.display()
        )
        .map_err(|e| e.to_string())?;
        writeln!(stdout, "  tree_digest: sha256:{}", report.tree_digest)
            .map_err(|e| e.to_string())?;
        if let Some(digest) = &report.archive_digest {
            writeln!(stdout, "  archive_digest: sha256:{digest}").map_err(|e| e.to_string())?;
        }
        if let Some(sha) = report.git_commit {
            writeln!(stdout, "  git_commit: {sha}").map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

fn cmd_list(
    common: &CommonOpts,
    safe_mode: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<u8, String> {
    let dirs = common.resolve_dirs()?;
    let host = discover_host(common, &dirs, safe_mode)?;

    if common.json {
        let plugins: Vec<Value> = host.plugins().map(record_to_json).collect();
        let diagnostics: Vec<Value> = host
            .diagnostics()
            .iter()
            .map(|d| {
                json!({
                    "scope": d.scope.as_str(),
                    "path": d.path.display().to_string(),
                    "plugin_id": d.plugin_id.as_ref().map(|id| id.as_str()),
                    "message": d.message,
                })
            })
            .collect();
        let payload = json!({
            "plugins": plugins,
            "diagnostics": diagnostics,
        });
        write_json_line(stdout, &payload)?;
    } else {
        for record in host.plugins() {
            let shadowed_suffix = if record.shadowed.is_empty() {
                String::new()
            } else {
                format!(" [shadows {}]", record.shadowed.len())
            };
            writeln!(
                stdout,
                "{}\t{}\t{}\t{}\t{}\t{}\t{}{}",
                record.id,
                record.manifest.version,
                record.manifest.level,
                record.scope,
                record.state.label(),
                source_kind_label(record.source_kind),
                record.path.display(),
                shadowed_suffix,
            )
            .map_err(|e| e.to_string())?;
        }
        for diag in host.diagnostics() {
            let id = diag
                .plugin_id
                .as_ref()
                .map(|p| p.as_str())
                .unwrap_or("<unknown>");
            let _ = writeln!(
                stderr,
                "omnia plugin list: diagnostic ({}, {}, {}): {}",
                diag.scope,
                id,
                diag.path.display(),
                diag.message
            );
        }
    }
    Ok(EXIT_OK)
}

fn cmd_enable(
    enable_req: &EnableRequest<'_>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<u8, String> {
    let id = PluginId::parse(enable_req.plugin_id).map_err(|e| e.to_string())?;
    let dirs = enable_req.common.resolve_dirs()?;
    let mut host = discover_host(enable_req.common, &dirs, enable_req.safe_mode)?;

    if host.get(&id).is_none() {
        return Err(PluginError::PluginNotFound(id.to_string()).to_string());
    }

    if enable_req.trust_workspace {
        if enable_req.common.workspace.is_none() {
            return Err("`--trust-workspace` requires `--workspace <DIR>`".to_owned());
        }
        host.trust_workspace().map_err(|e| e.to_string())?;
    }

    match host.enable(&id) {
        Ok(()) => {}
        Err(PluginError::ConsentRequired { .. }) => {
            let record = host
                .get(&id)
                .ok_or_else(|| PluginError::PluginNotFound(id.to_string()).to_string())?
                .clone();
            let req = match &record.state {
                PluginState::PendingConsent(req) => (**req).clone(),
                _ => {
                    return Err(PluginError::ConsentRequired {
                        plugin_id: id.to_string(),
                        reason: "consent required".into(),
                    }
                    .to_string());
                }
            };
            if !enable_req.grant_consent {
                write_consent_guidance(stderr, &req);
                return Err(format!(
                    "plugin {id:?} requires explicit user consent ({}); re-run with --grant-consent{}",
                    req.summary(),
                    if req.level == PluginLevel::Sidecar {
                        " --trust-native-exec"
                    } else {
                        ""
                    }
                ));
            }
            if req.level == PluginLevel::Sidecar && !enable_req.trust_native_exec {
                write_consent_guidance(stderr, &req);
                return Err(format!(
                    "Level 2 sidecar {id:?} requires explicit --trust-native-exec acknowledgement"
                ));
            }
            let approval = ConsentApproval::from_request(&req);
            host.grant_consent(&id, approval)
                .map_err(|e| e.to_string())?;
            host.enable(&id).map_err(|e| e.to_string())?;
        }
        Err(err) => return Err(err.to_string()),
    }

    let record = host
        .get(&id)
        .ok_or_else(|| PluginError::PluginNotFound(id.to_string()).to_string())?
        .clone();

    if record.manifest.level == PluginLevel::Bundle {
        let mut reg = Level0Registry::new();
        reg.enable_record(&record, enable_req.common.load_options())
            .map_err(|e| e.to_string())?;
    }

    host.trust_store()
        .save(&dirs.trust_store_path())
        .map_err(|e| e.to_string())?;

    if enable_req.common.json {
        write_json_line(stdout, &record_to_json(&record))?;
    } else {
        writeln!(
            stdout,
            "enabled {} {} ({}, {})",
            record.id,
            record.manifest.version,
            record.scope,
            record.state.label()
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(EXIT_OK)
}

fn cmd_disable(
    plugin_id_raw: &str,
    common: &CommonOpts,
    stdout: &mut dyn Write,
) -> Result<u8, String> {
    let id = PluginId::parse(plugin_id_raw).map_err(|e| e.to_string())?;
    let dirs = common.resolve_dirs()?;
    let mut host = discover_host(common, &dirs, false)?;

    host.disable(&id).map_err(|e| e.to_string())?;
    host.trust_store()
        .save(&dirs.trust_store_path())
        .map_err(|e| e.to_string())?;

    let record = host
        .get(&id)
        .ok_or_else(|| PluginError::PluginNotFound(id.to_string()).to_string())?;

    if common.json {
        write_json_line(stdout, &record_to_json(record))?;
    } else {
        writeln!(
            stdout,
            "disabled {} ({}, {})",
            record.id,
            record.scope,
            record.state.label()
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(EXIT_OK)
}

fn cmd_remove(
    plugin_id_raw: &str,
    common: &CommonOpts,
    scope_arg: Option<RemoveScopeArg>,
    stdout: &mut dyn Write,
) -> Result<u8, String> {
    let id = PluginId::parse(plugin_id_raw).map_err(|e| e.to_string())?;
    let dirs = common.resolve_dirs()?;
    let mut host = discover_host(common, &dirs, false)?;

    let (target_scope, target_trust_scope, target_path) =
        resolve_removal_target(&host, &id, scope_arg, common.workspace.as_deref(), &dirs)?;

    match target_scope {
        PluginScope::DevDir => {
            let dev_store_path = dirs.config_dir.join(DEV_DIRS_FILENAME);
            let mut dev_dirs = load_dev_dirs(&dev_store_path)?;
            let key = path_key(&target_path)?;
            if !dev_dirs.remove(&key) {
                return Err(format!(
                    "dev plugin {id:?} at {} is not managed in {}; remove --dev-dir from CLI flags",
                    target_path.display(),
                    dev_store_path.display()
                ));
            }
            save_dev_dirs(&dev_store_path, &dev_dirs)?;
        }
        PluginScope::UserGlobal | PluginScope::Workspace => {
            let container = match target_scope {
                PluginScope::UserGlobal => dirs.user_plugins_dir(),
                PluginScope::Workspace => {
                    let ws = common
                        .workspace
                        .as_deref()
                        .ok_or_else(|| "workspace removal requires `--workspace`".to_owned())?;
                    PluginDirs::workspace_plugins_dir(ws)
                }
                PluginScope::DevDir => unreachable!(),
            };
            remove_installed_entry(&container, &target_path)?;
        }
    }

    let revoked = host
        .trust_store_mut()
        .revoke_plugin(&target_trust_scope, &id);
    if revoked {
        host.trust_store()
            .save(&dirs.trust_store_path())
            .map_err(|e| e.to_string())?;
    }

    if common.json {
        let payload = json!({
            "id": id.as_str(),
            "scope": target_scope.as_str(),
            "removed_path": target_path.display().to_string(),
            "trust_revoked": revoked,
        });
        write_json_line(stdout, &payload)?;
    } else {
        writeln!(
            stdout,
            "removed {} ({}) from {}",
            id,
            target_scope,
            target_path.display()
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(EXIT_OK)
}

// ============================================================================
// Discovery, filesystem, trust store, and git helpers
// ============================================================================

fn discover_host(
    common: &CommonOpts,
    dirs: &PluginDirs,
    safe_mode: bool,
) -> Result<PluginHost, String> {
    let trust_store =
        TrustStore::load_or_default(&dirs.trust_store_path()).map_err(|e| e.to_string())?;

    let mut dev_dirs = Vec::new();
    let dev_store_path = dirs.config_dir.join(DEV_DIRS_FILENAME);
    for entry in load_dev_dirs(&dev_store_path)? {
        dev_dirs.push(PathBuf::from(entry));
    }
    dev_dirs.extend(common.dev_dirs.iter().cloned());

    let mut config = DiscoveryConfig::from_dirs(dirs)
        .with_dev_dirs(dev_dirs)
        .with_load_options(common.load_options())
        .with_safe_mode(safe_mode);
    if let Some(ws) = &common.workspace {
        config = config.with_workspace_root(ws);
    }

    PluginHost::discover(config, trust_store).map_err(|e| e.to_string())
}

fn resolve_removal_target(
    host: &PluginHost,
    id: &PluginId,
    scope_arg: Option<RemoveScopeArg>,
    workspace: Option<&Path>,
    dirs: &PluginDirs,
) -> Result<(PluginScope, TrustScope, PathBuf), String> {
    let record = host
        .get(id)
        .ok_or_else(|| PluginError::PluginNotFound(id.to_string()).to_string())?;

    let desired_scope = scope_arg.map(|s| match s {
        RemoveScopeArg::User => PluginScope::UserGlobal,
        RemoveScopeArg::Workspace => PluginScope::Workspace,
        RemoveScopeArg::Dev => PluginScope::DevDir,
    });

    if desired_scope.is_none() || desired_scope == Some(record.scope) {
        return Ok((
            record.scope,
            record.trust_scope.clone(),
            record.path.clone(),
        ));
    }

    let wanted = desired_scope.expect("checked Some above");
    if let Some(shadowed) = record.shadowed.iter().find(|s| s.scope == wanted) {
        let trust_scope = match wanted {
            PluginScope::UserGlobal => TrustScope::UserGlobal,
            PluginScope::DevDir => TrustScope::DevDir,
            PluginScope::Workspace => {
                let ws = workspace
                    .ok_or_else(|| "`--scope workspace` requires `--workspace`".to_owned())?;
                TrustScope::workspace(ws).map_err(|e| e.to_string())?
            }
        };
        return Ok((wanted, trust_scope, shadowed.path.clone()));
    }

    // Also allow removing an unshadowed or direct scope path when `--scope` is specified.
    if wanted == PluginScope::UserGlobal {
        let candidate = dirs.user_plugins_dir().join(format!("{id}.oplugin"));
        if fs::symlink_metadata(&candidate).is_ok() {
            return Ok((PluginScope::UserGlobal, TrustScope::UserGlobal, candidate));
        }
    }

    Err(format!("plugin {id:?} is not installed in scope {wanted}"))
}

fn resolve_install_plugins_dir(
    scope: InstallScopeArg,
    common: &CommonOpts,
    dirs: &PluginDirs,
) -> Result<PathBuf, String> {
    match scope {
        InstallScopeArg::User => Ok(dirs.user_plugins_dir()),
        InstallScopeArg::Workspace => {
            let ws = common
                .workspace
                .as_deref()
                .ok_or_else(|| "`--scope workspace` requires `--workspace`".to_owned())?;
            Ok(PluginDirs::workspace_plugins_dir(ws))
        }
        InstallScopeArg::Dev => Err("dev scope links in-place".to_owned()),
    }
}

fn ensure_safe_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let meta = fs::symlink_metadata(dir).map_err(|e| e.to_string())?;
    if meta.file_type().is_symlink() {
        return Err(PluginError::Link(dir.display().to_string()).to_string());
    }
    if !meta.is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    Ok(())
}

fn install_archive_to_dir(
    dest_dir: &Path,
    id: &PluginId,
    archive_bytes: &[u8],
    force: bool,
) -> Result<PathBuf, String> {
    ensure_safe_dir(dest_dir)?;
    let dest_path = dest_dir.join(format!("{id}.oplugin"));
    let legacy_dir = dest_dir.join(id.as_str());

    if let Ok(meta) = fs::symlink_metadata(&legacy_dir) {
        if meta.file_type().is_symlink() {
            return Err(PluginError::Link(legacy_dir.display().to_string()).to_string());
        }
        if !force {
            return Err(format!(
                "plugin {id} is already installed at {}; pass --force to replace",
                legacy_dir.display()
            ));
        }
        if meta.is_dir() {
            fs::remove_dir_all(&legacy_dir).map_err(|e| e.to_string())?;
        }
    }

    match fs::symlink_metadata(&dest_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(PluginError::Link(dest_path.display().to_string()).to_string());
            }
            if meta.is_dir() {
                return Err(format!("{} is a directory", dest_path.display()));
            }
            if !force {
                return Err(format!(
                    "plugin {id} is already installed at {}; pass --force to replace",
                    dest_path.display()
                ));
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.to_string()),
    }

    write_file_atomic(dest_dir, &dest_path, ".oplugin-install", archive_bytes)?;
    std::path::absolute(&dest_path).map_err(|e| e.to_string())
}

fn remove_installed_entry(container_dir: &Path, target_path: &Path) -> Result<(), String> {
    let abs_container = lexically_normalize_path(container_dir).map_err(|e| e.to_string())?;
    let abs_target = lexically_normalize_path(target_path).map_err(|e| e.to_string())?;
    if abs_target.parent() != Some(abs_container.as_path()) {
        return Err(format!(
            "refusing to remove {} outside plugins directory {}",
            abs_target.display(),
            abs_container.display()
        ));
    }
    let meta = fs::symlink_metadata(&abs_target).map_err(|e| e.to_string())?;
    if meta.file_type().is_symlink() {
        return Err(PluginError::Link(abs_target.display().to_string()).to_string());
    }
    if meta.is_dir() {
        fs::remove_dir_all(&abs_target).map_err(|e| e.to_string())
    } else {
        fs::remove_file(&abs_target).map_err(|e| e.to_string())
    }
}

fn write_file_atomic(
    parent_dir: &Path,
    dest_path: &Path,
    stem: &str,
    bytes: &[u8],
) -> Result<(), String> {
    ensure_safe_dir(parent_dir)?;
    let (temp_path, mut file) = create_exclusive_temp_file(parent_dir, stem)?;
    let write_res = (|| -> io::Result<()> {
        file.write_all(bytes)?;
        file.flush()?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(err.to_string());
    }

    if let Ok(meta) = fs::symlink_metadata(dest_path)
        && (meta.file_type().is_symlink() || meta.is_dir())
    {
        let _ = fs::remove_file(&temp_path);
        return Err(PluginError::Link(dest_path.display().to_string()).to_string());
    }

    if let Err(err) = fs::rename(&temp_path, dest_path) {
        let _ = fs::remove_file(&temp_path);
        return Err(err.to_string());
    }
    #[cfg(unix)]
    if let Ok(dir) = File::open(parent_dir) {
        let _ = dir.sync_all();
    }
    Ok(())
}

fn create_exclusive_temp_file(parent: &Path, stem: &str) -> Result<(PathBuf, File), String> {
    let pid = std::process::id();
    for _ in 0..1024 {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!("{stem}.{pid}.{seq}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.to_string()),
        }
    }
    Err("failed to allocate unique temporary file".to_owned())
}

fn load_dev_dirs(path: &Path) -> Result<BTreeSet<String>, String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(err) => return Err(err.to_string()),
    };
    if meta.file_type().is_symlink() {
        return Err(PluginError::Link(path.display().to_string()).to_string());
    }
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if meta.len() > MAX_DEV_DIRS_BYTES {
        return Err(format!(
            "{} exceeds max size ({MAX_DEV_DIRS_BYTES} bytes)",
            path.display()
        ));
    }
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let dirs: BTreeSet<String> =
        serde_json::from_str(&text).map_err(|e| format!("corrupt {}: {e}", path.display()))?;
    if dirs.len() > MAX_DEV_DIRS_COUNT {
        return Err(format!(
            "{} exceeds max entries ({MAX_DEV_DIRS_COUNT})",
            path.display()
        ));
    }
    Ok(dirs)
}

fn save_dev_dirs(path: &Path, dirs: &BTreeSet<String>) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("invalid path {}", path.display()))?;
    let mut text = serde_json::to_string_pretty(dirs).map_err(|e| e.to_string())?;
    text.push('\n');
    write_file_atomic(parent, path, ".plugin-dev-dirs", text.as_bytes())
}

fn lexically_normalize_path(path: &Path) -> io::Result<PathBuf> {
    use std::path::Component;

    let abs = std::path::absolute(path)?;
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                }
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    Ok(out)
}

fn path_key(path: &Path) -> Result<String, String> {
    let norm = lexically_normalize_path(path).map_err(|e| e.to_string())?;
    norm.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("non-UTF-8 path {}", norm.display()))
}

// ============================================================================
// Git URL install & flag-injection prevention
// ============================================================================

fn is_git_source(source: &str) -> bool {
    let lower = source.to_ascii_lowercase();
    lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("ssh://")
        || lower.starts_with("git://")
        || lower.starts_with("file://")
        || lower.starts_with("ext::")
        || lower.starts_with("git@")
        || (lower.ends_with(".git") && !Path::new(source).join("plugin.toml").exists())
}

fn validate_git_url(url: &str) -> Result<(), String> {
    if url.is_empty() {
        return Err("git URL cannot be empty".to_owned());
    }
    if url.starts_with('-') {
        return Err(format!(
            "refusing git URL starting with '-' to prevent option injection: {url:?}"
        ));
    }
    if url.chars().any(|c| c == '\0' || c.is_control()) {
        return Err("git URL contains control characters".to_owned());
    }
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("ext::") || lower.contains("::ext:") {
        return Err("refusing unsafe git remote helper `ext::`".to_owned());
    }
    if lower.starts_with("http://") {
        return Err(
            "refusing insecure `http://` git URL; use `https://`, `ssh://`, `git://`, or `file://`"
                .to_owned(),
        );
    }
    Ok(())
}

fn validate_git_pin(pin: &GitPin) -> Result<(), String> {
    let raw = pin.as_str();
    if raw.is_empty() || raw.len() > MAX_GIT_REF_BYTES {
        return Err(format!("git ref must be 1..={MAX_GIT_REF_BYTES} bytes"));
    }
    if raw.starts_with('-') {
        return Err(format!(
            "refusing git ref starting with '-' to prevent option injection: {raw:?}"
        ));
    }
    if raw
        .chars()
        .any(|c| c == '\0' || c.is_control() || c.is_whitespace())
    {
        return Err(format!("invalid characters in git ref {raw:?}"));
    }
    if raw.contains("..")
        || raw.contains("@{")
        || raw.ends_with(".lock")
        || raw.ends_with('/')
        || raw.contains(['^', '~', ':', '?', '*', '[', '\\'])
    {
        return Err(format!("unsafe git ref {raw:?}"));
    }
    if matches!(pin, GitPin::Commit(_)) && !is_commit_sha(raw) {
        return Err(format!(
            "invalid `--commit` SHA {raw:?}: expected 7..=64 ASCII hex digits"
        ));
    }
    Ok(())
}

fn is_commit_sha(raw: &str) -> bool {
    (7..=64).contains(&raw.len()) && raw.chars().all(|c| c.is_ascii_hexdigit())
}

fn validate_relative_subdir(subdir: &str) -> Result<(), String> {
    if subdir.is_empty()
        || subdir.contains(['\\', ':', '\0'])
        || subdir.chars().any(char::is_control)
    {
        return Err(format!("unsafe `--subdir` path {subdir:?}"));
    }
    let mut depth = 0usize;
    for comp in subdir.split('/') {
        if matches!(comp, "" | "." | "..") {
            return Err(format!("unsafe `--subdir` path {subdir:?}"));
        }
        depth += 1;
    }
    if depth > MAX_SUBDIR_DEPTH {
        return Err(format!(
            "`--subdir` {subdir:?} exceeds max depth {MAX_SUBDIR_DEPTH}"
        ));
    }
    Ok(())
}

fn resolve_safe_subdir(root: &Path, subdir: &str) -> Result<PathBuf, String> {
    let mut cur = root.to_path_buf();
    for comp in subdir.split('/') {
        cur.push(comp);
        let meta = fs::symlink_metadata(&cur).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() {
            return Err(PluginError::Link(cur.display().to_string()).to_string());
        }
        if !meta.is_dir() {
            return Err(format!(
                "`--subdir` component {} is not a directory",
                cur.display()
            ));
        }
    }
    Ok(cur)
}

fn resolve_pinned_commit(repo_dir: &Path, pin: &GitPin) -> Result<String, String> {
    match pin {
        GitPin::Tag(tag) => {
            let spec = format!("refs/tags/{tag}^{{commit}}");
            let out = run_git(
                Some(repo_dir),
                &["rev-parse", "--verify", "--end-of-options", &spec],
            )?;
            Ok(out.trim().to_owned())
        }
        GitPin::Commit(sha) => {
            let spec = format!("{sha}^{{commit}}");
            let out = run_git(
                Some(repo_dir),
                &["rev-parse", "--verify", "--end-of-options", &spec],
            )?;
            Ok(out.trim().to_owned())
        }
        GitPin::Rev(rev) => {
            let tag_spec = format!("refs/tags/{rev}^{{commit}}");
            if let Ok(out) = run_git(
                Some(repo_dir),
                &["rev-parse", "--verify", "--end-of-options", &tag_spec],
            ) {
                return Ok(out.trim().to_owned());
            }
            if is_commit_sha(rev) {
                let sha_spec = format!("{rev}^{{commit}}");
                if let Ok(out) = run_git(
                    Some(repo_dir),
                    &["rev-parse", "--verify", "--end-of-options", &sha_spec],
                ) {
                    return Ok(out.trim().to_owned());
                }
            }
            Err(format!(
                "git ref {rev:?} did not resolve to a pinned tag or commit SHA"
            ))
        }
    }
}

fn run_git(cwd: Option<&Path>, args: &[&str]) -> Result<String, String> {
    let mut cmd = ProcessCommand::new("git");
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    // Disable interactive credential prompts so headless CLI never hangs on stdin.
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    cmd.args(args);

    let output = cmd.output().map_err(|err| {
        if err.kind() == io::ErrorKind::NotFound {
            "system `git` executable was not found in PATH; install git to install plugins from Git URLs"
                .to_owned()
        } else {
            format!("failed to execute git: {err}")
        }
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        return Err(if detail.is_empty() {
            format!("git exited with status {}", output.status)
        } else {
            format!("git failed: {detail}")
        });
    }

    String::from_utf8(output.stdout).map_err(|e| format!("git output was not UTF-8: {e}"))
}

struct TempStagingDir(PathBuf);

impl TempStagingDir {
    fn create(prefix: &str) -> Result<Self, String> {
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..1024 {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = base.join(format!("{prefix}-{pid}-{seq}"));
            match create_private_dir(&candidate) {
                Ok(()) => return Ok(Self(candidate)),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err.to_string()),
            }
        }
        Err("failed to create temporary git staging directory".to_owned())
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempStagingDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder.create(path)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(path)
    }
}

// ============================================================================
// Formatting helpers
// ============================================================================

fn source_kind_label(kind: PluginSourceKind) -> &'static str {
    match kind {
        PluginSourceKind::Directory => "directory",
        PluginSourceKind::ZipArchive => "zip",
    }
}

fn record_to_json(record: &PluginRecord) -> Value {
    json!({
        "id": record.id.as_str(),
        "name": record.manifest.name,
        "version": record.manifest.version,
        "api": record.manifest.api.to_string(),
        "level": record.manifest.level.as_str(),
        "scope": record.scope.as_str(),
        "state": record.state.label(),
        "source_kind": source_kind_label(record.source_kind),
        "path": record.path.display().to_string(),
        "tree_digest": record.tree_digest.to_hex(),
        "archive_digest": record.archive_digest.map(|d| d.to_hex()),
        "sidecar_digest": record.sidecar_digest.map(|d| d.to_hex()),
        "shadowed_count": record.shadowed.len(),
    })
}

fn write_consent_guidance(stderr: &mut dyn Write, req: &omnia_plugin::ConsentRequest) {
    let _ = writeln!(
        stderr,
        "consent required for {} ({}): {}",
        req.plugin_id,
        req.level,
        req.summary()
    );
    if !req.requested_capabilities.is_empty() {
        let caps: Vec<&str> = req
            .requested_capabilities
            .iter()
            .map(|c| c.as_str())
            .collect();
        let _ = writeln!(stderr, "  capabilities: {}", caps.join(", "));
    }
    if !req.requested_net_hosts.is_empty() {
        let hosts: Vec<&str> = req.requested_net_hosts.iter().map(String::as_str).collect();
        let _ = writeln!(stderr, "  net.hosts: {}", hosts.join(", "));
    }
    if let Some(mem) = req.requested_memory_mib {
        let _ = writeln!(stderr, "  memory_mib: {mem}");
    }
    if req.level == PluginLevel::Sidecar {
        let _ = writeln!(stderr, "  warning: {NATIVE_EXEC_WARNING}");
        if let (Some(target), Some(digest)) = (&req.sidecar_target, req.sidecar_digest) {
            let _ = writeln!(stderr, "  sidecar[{target}]: sha256:{}", digest.to_hex());
        }
    }
}

fn write_json_line(stdout: &mut dyn Write, value: &Value) -> Result<(), String> {
    let mut text = serde_json::to_string(value).map_err(|e| e.to_string())?;
    text.push('\n');
    stdout.write_all(text.as_bytes()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use crate::EXIT_USAGE;
    use omnia_plugin::current_host_target;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, DateTime, ZipWriter};

    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            loop {
                let path = std::env::temp_dir().join(format!(
                    "omnia-cli-plugin-{tag}-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(err) => panic!("create scratch dir: {err}"),
                }
            }
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct Run {
        code: u8,
        stdout: String,
        stderr: String,
    }

    fn run_cli(args: &[&str]) -> Run {
        let os_args: Vec<OsString> = args.iter().map(OsString::from).collect();
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let code = crate::run(
            &os_args,
            io::Cursor::new(Vec::<u8>::new()),
            &mut stdout,
            &mut stderr,
        );
        Run {
            code,
            stdout: String::from_utf8(stdout).expect("stdout UTF-8"),
            stderr: String::from_utf8(stderr).expect("stderr UTF-8"),
        }
    }

    fn starter_bundle_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("crates/")
            .parent()
            .expect("repo root")
            .join("examples/plugins/starter-bundle")
    }

    fn write_file(root: &Path, rel: &str, bytes: &[u8]) {
        let dest = root.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        fs::write(dest, bytes).expect("write file");
    }

    fn write_wasm_plugin(
        dir: &Path,
        id: &str,
        version: &str,
        capabilities: &[&str],
        net_hosts: &[&str],
    ) {
        let caps: Vec<String> = capabilities.iter().map(|c| format!("\"{c}\"")).collect();
        let hosts: Vec<String> = net_hosts.iter().map(|h| format!("\"{h}\"")).collect();
        let net_line = if hosts.is_empty() {
            String::new()
        } else {
            format!("net.hosts = [{}]\n", hosts.join(", "))
        };
        let manifest = format!(
            r#"schema = 1
id = "{id}"
name = "Test Wasm {id}"
version = "{version}"
api = "^0.1"
level = "wasm"
description = "CLI test Level 1 Wasm plugin"
license = "MIT"

[permissions]
capabilities = [{caps}]
{net_line}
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

    fn write_sidecar_plugin(dir: &Path, id: &str, version: &str) {
        let target = current_host_target();
        let exe_name = if cfg!(windows) {
            "test-sidecar.exe"
        } else {
            "test-sidecar"
        };
        let manifest = format!(
            r#"schema = 1
id = "{id}"
name = "Test Sidecar {id}"
version = "{version}"
api = "^0.1"
level = "sidecar"
description = "CLI test Level 2 sidecar plugin"
license = "MIT"

[sidecar.targets]
{target} = "{exe_name}"

[permissions]
capabilities = ["doc.read", "ui.workbench", "sidecar.exec", "sidecar.surface"]

[[contributions.workbenches]]
id = "bench"
title = "Bench"
surface = true
"#
        );
        write_file(dir, "plugin.toml", manifest.as_bytes());
        write_file(
            dir,
            &format!("bin/{target}/{exe_name}"),
            b"fake-native-binary-payload",
        );
    }

    fn make_zip<'a>(
        files: impl IntoIterator<Item = (&'a str, &'a [u8])>,
        method: CompressionMethod,
    ) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let opts = SimpleFileOptions::default()
            .compression_method(method)
            .last_modified_time(DateTime::default());
        for (path, bytes) in files {
            zip.start_file(path, opts).expect("start zip entry");
            zip.write_all(bytes).expect("write zip entry");
        }
        zip.finish().expect("finish zip").into_inner()
    }

    fn git_run(cwd: &Path, args: &[&str]) -> String {
        let out = ProcessCommand::new("git")
            .current_dir(cwd)
            .args(args)
            .output()
            .expect("run git in test");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("git stdout UTF-8")
    }

    #[test]
    fn e1_4_usage_errors_exit_2_and_help_exits_0() {
        let cases: &[&[&str]] = &[
            &["plugin"],
            &["plugin", "frobnicate"],
            &["plugin", "help", "extra"],
            &["plugin", "verify"],
            &["plugin", "verify", "a", "b"],
            &["plugin", "verify", "--bogus", "a"],
            &["plugin", "pack"],
            &["plugin", "pack", "only-dir"],
            &["plugin", "pack", "dir", "a.oplugin", "--out", "b.oplugin"],
            &["plugin", "install"],
            &["plugin", "install", "src", "--dev", "--scope", "user"],
            &["plugin", "install", "src", "--dev", "--rev", "v0.1.0"],
            &["plugin", "install", "src", "--scope", "invalid"],
            &["plugin", "install", "src", "--rev", "v1", "--tag", "v1"],
            &["plugin", "list", "extra"],
            &["plugin", "enable"],
            &["plugin", "enable", "a", "b"],
            &["plugin", "disable"],
            &["plugin", "remove"],
            &["plugin", "remove", "a.b", "--scope", "bogus"],
        ];
        for args in cases {
            let out = run_cli(args);
            assert_eq!(out.code, EXIT_USAGE, "expected exit 2 for {args:?}");
            assert!(
                out.stdout.is_empty(),
                "expected empty stdout for {args:?}, got: {}",
                out.stdout
            );
            assert!(
                out.stderr.starts_with("omnia: ") && out.stderr.contains("usage: omnia plugin"),
                "unexpected stderr for {args:?}: {}",
                out.stderr
            );
        }

        for help_args in [
            &["plugin", "help"][..],
            &["plugin", "--help"][..],
            &["plugin", "-h"][..],
        ] {
            let out = run_cli(help_args);
            assert_eq!(out.code, EXIT_OK);
            assert_eq!(out.stdout, PLUGIN_USAGE);
            assert!(out.stderr.is_empty());
        }

        let root_help = run_cli(&["help"]);
        assert_eq!(root_help.code, EXIT_OK);
        assert!(root_help.stdout.contains("plugin <subcommand>"));
    }

    #[test]
    fn e1_4_etc_hostile_oplugin_cli_refusals() {
        let scratch = Scratch::new("hostile");
        let cfg = scratch.path().join("cfg");
        let cache = scratch.path().join("cache");
        let cfg_s = cfg.to_str().unwrap();
        let cache_s = cache.to_str().unwrap();

        let valid_wasm = r#"schema = 1
id = "example.omnia.hostile-test"
name = "Hostile Test"
version = "0.1.0"
api = "^0.1"
level = "wasm"
description = "Test manifest"
[permissions]
capabilities = ["doc.read"]
"#;

        // 1. Path traversal `../escape.wasm`
        let traversal_path = scratch.path().join("traversal.oplugin");
        fs::write(
            &traversal_path,
            make_zip(
                [
                    ("plugin.toml", valid_wasm.as_bytes()),
                    ("../escape.wasm", b"\0asm\x01\0\0\0"),
                ],
                CompressionMethod::Stored,
            ),
        )
        .unwrap();

        // 2. 150:1 zero-filled ZIP bomb
        let zeroes = vec![0u8; 150_000];
        let bomb_path = scratch.path().join("bomb.oplugin");
        fs::write(
            &bomb_path,
            make_zip(
                [
                    ("plugin.toml", valid_wasm.as_bytes()),
                    ("wasm/plugin.wasm", zeroes.as_slice()),
                ],
                CompressionMethod::Deflated,
            ),
        )
        .unwrap();

        // 3. Symlink entry inside ZIP
        let symlink_path = scratch.path().join("symlink.oplugin");
        {
            let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            zip.start_file("plugin.toml", opts).unwrap();
            zip.write_all(valid_wasm.as_bytes()).unwrap();
            zip.add_symlink("wasm/plugin.wasm", "../outside.wasm", opts)
                .unwrap();
            fs::write(&symlink_path, zip.finish().unwrap().into_inner()).unwrap();
        }

        // 4. Invalid plugin_id (EK2)
        let bad_id_path = scratch.path().join("bad-id.oplugin");
        let bad_id_manifest = valid_wasm.replace("example.omnia.hostile-test", "Bad_Plugin");
        fs::write(
            &bad_id_path,
            make_zip(
                [
                    ("plugin.toml", bad_id_manifest.as_bytes()),
                    ("wasm/plugin.wasm", b"\0asm\x01\0\0\0"),
                ],
                CompressionMethod::Stored,
            ),
        )
        .unwrap();

        // 5. Unknown schema = 99 (EK1)
        let bad_schema_path = scratch.path().join("bad-schema.oplugin");
        let future_manifest = r#"schema = 99
id = "example.omnia.future"
name = "Future"
version = "1.0.0"
api = "^0.1"
level = "bundle"
future_only = true
"#;
        fs::write(
            &bad_schema_path,
            make_zip(
                [("plugin.toml", future_manifest.as_bytes())],
                CompressionMethod::Stored,
            ),
        )
        .unwrap();

        // 6. Reserved prefix `omnia.evil` refused without `--allow-reserved-id`
        let reserved_path = scratch.path().join("reserved.oplugin");
        let reserved_manifest = valid_wasm.replace("example.omnia.hostile-test", "omnia.evil");
        fs::write(
            &reserved_path,
            make_zip(
                [
                    ("plugin.toml", reserved_manifest.as_bytes()),
                    ("wasm/plugin.wasm", b"\0asm\x01\0\0\0"),
                ],
                CompressionMethod::Stored,
            ),
        )
        .unwrap();

        for (label, path, needle) in [
            ("traversal", &traversal_path, "../escape.wasm"),
            ("bomb", &bomb_path, "100:1"),
            ("symlink", &symlink_path, "links are not allowed"),
            ("bad_id", &bad_id_path, "invalid plugin id"),
            ("bad_schema", &bad_schema_path, "schema version 99"),
            ("reserved", &reserved_path, "reserved prefix"),
        ] {
            let p = path.to_str().unwrap();
            let verify_out = run_cli(&["plugin", "verify", p]);
            assert_eq!(verify_out.code, EXIT_FAILURE, "verify {label}");
            assert!(verify_out.stdout.is_empty(), "verify {label} stdout");
            assert!(
                verify_out.stderr.contains(needle),
                "verify {label} stderr missing {needle:?}: {}",
                verify_out.stderr
            );

            let install_out = run_cli(&[
                "plugin",
                "install",
                p,
                "--config-dir",
                cfg_s,
                "--cache-dir",
                cache_s,
            ]);
            assert_eq!(install_out.code, EXIT_FAILURE, "install {label}");
            assert!(install_out.stdout.is_empty(), "install {label} stdout");
            assert!(
                install_out.stderr.contains(needle),
                "install {label} stderr missing {needle:?}: {}",
                install_out.stderr
            );
        }

        // Verify nothing was installed into user_plugins_dir.
        let list_out = run_cli(&[
            "plugin",
            "list",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
        ]);
        assert_eq!(list_out.code, EXIT_OK);
        assert!(list_out.stdout.is_empty());
    }

    #[test]
    fn e1_4_starter_bundle_full_cli_lifecycle_and_einv9_pack_determinism() {
        let scratch = Scratch::new("starter-lifecycle");
        let starter_dir = starter_bundle_dir();
        let starter_s = starter_dir.to_str().unwrap();
        let cfg = scratch.path().join("cfg");
        let cache = scratch.path().join("cache");
        let cfg_s = cfg.to_str().unwrap();
        let cache_s = cache.to_str().unwrap();

        // 1. Verify unpacked starter-bundle directory.
        let verify_dir = run_cli(&["plugin", "verify", starter_s, "--json"]);
        assert_eq!(verify_dir.code, EXIT_OK, "{}", verify_dir.stderr);
        let dir_json: Value = serde_json::from_str(verify_dir.stdout.trim()).unwrap();
        assert_eq!(dir_json["id"], json!("example.omnia.starter-bundle"));
        assert_eq!(dir_json["source_kind"], json!("directory"));
        assert_eq!(
            dir_json["bundle_counts"],
            json!({"part_packs": 1, "themes": 1, "templates": 1, "keymaps": 1})
        );

        // 2. Pack twice -> byte-identical `.oplugin` archives (`EINV9`).
        let pack_a = scratch.path().join("starter-a.oplugin");
        let pack_b = scratch.path().join("starter-b.oplugin");
        let p_a = run_cli(&["plugin", "pack", starter_s, pack_a.to_str().unwrap()]);
        let p_b = run_cli(&[
            "plugin",
            "pack",
            starter_s,
            "--out",
            pack_b.to_str().unwrap(),
        ]);
        assert_eq!(p_a.code, EXIT_OK, "{}", p_a.stderr);
        assert_eq!(p_b.code, EXIT_OK, "{}", p_b.stderr);
        assert_eq!(fs::read(&pack_a).unwrap(), fs::read(&pack_b).unwrap());

        // 3. Verify packed `.oplugin` matches directory `tree_digest` (`EINV9`).
        let verify_zip = run_cli(&["plugin", "verify", pack_a.to_str().unwrap(), "--json"]);
        assert_eq!(verify_zip.code, EXIT_OK, "{}", verify_zip.stderr);
        let zip_json: Value = serde_json::from_str(verify_zip.stdout.trim()).unwrap();
        assert_eq!(zip_json["source_kind"], json!("zip"));
        assert_eq!(zip_json["tree_digest"], dir_json["tree_digest"]);

        // 4. Install packed `.oplugin` into user-global scope.
        let install_out = run_cli(&[
            "plugin",
            "install",
            pack_a.to_str().unwrap(),
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
        ]);
        assert_eq!(install_out.code, EXIT_OK, "{}", install_out.stderr);
        assert!(
            install_out
                .stdout
                .contains("installed example.omnia.starter-bundle")
        );

        // Re-install without `--force` fails cleanly; `--force` succeeds.
        let dup_out = run_cli(&[
            "plugin",
            "install",
            pack_a.to_str().unwrap(),
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
        ]);
        assert_eq!(dup_out.code, EXIT_FAILURE);
        let force_out = run_cli(&[
            "plugin",
            "install",
            pack_a.to_str().unwrap(),
            "--force",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
        ]);
        assert_eq!(force_out.code, EXIT_OK, "{}", force_out.stderr);

        // 5. List -> ready, disable -> disabled, enable -> ready, remove -> removed.
        let list1 = run_cli(&[
            "plugin",
            "list",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
            "--json",
        ]);
        assert_eq!(list1.code, EXIT_OK);
        let l1_json: Value = serde_json::from_str(list1.stdout.trim()).unwrap();
        assert_eq!(l1_json["plugins"][0]["state"], json!("ready"));

        let dis = run_cli(&[
            "plugin",
            "disable",
            "example.omnia.starter-bundle",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
        ]);
        assert_eq!(dis.code, EXIT_OK, "{}", dis.stderr);
        assert!(dis.stdout.contains("disabled example.omnia.starter-bundle"));

        let list2 = run_cli(&[
            "plugin",
            "list",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
            "--json",
        ]);
        let l2_json: Value = serde_json::from_str(list2.stdout.trim()).unwrap();
        assert_eq!(l2_json["plugins"][0]["state"], json!("disabled"));

        let en = run_cli(&[
            "plugin",
            "enable",
            "example.omnia.starter-bundle",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
        ]);
        assert_eq!(en.code, EXIT_OK, "{}", en.stderr);
        assert!(en.stdout.contains("enabled example.omnia.starter-bundle"));

        let rem = run_cli(&[
            "plugin",
            "remove",
            "example.omnia.starter-bundle",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
        ]);
        assert_eq!(rem.code, EXIT_OK, "{}", rem.stderr);
        assert!(
            !cfg.join("plugins/example.omnia.starter-bundle.oplugin")
                .exists()
        );

        let list3 = run_cli(&[
            "plugin",
            "list",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
            "--json",
        ]);
        let l3_json: Value = serde_json::from_str(list3.stdout.trim()).unwrap();
        assert_eq!(l3_json["plugins"], json!([]));
    }

    #[test]
    fn e1_4_dev_folder_install_shadowing_and_sorted_listing() {
        let scratch = Scratch::new("dev-shadow");
        let cfg = scratch.path().join("cfg");
        let cache = scratch.path().join("cache");
        let ws = scratch.path().join("ws");
        fs::create_dir_all(&ws).unwrap();
        let cfg_s = cfg.to_str().unwrap();
        let cache_s = cache.to_str().unwrap();
        let ws_s = ws.to_str().unwrap();

        let user_dir = scratch.path().join("user-alpha");
        let dev_alpha = scratch.path().join("dev-alpha");
        let dev_zeta = scratch.path().join("dev-zeta");
        write_wasm_plugin(
            &user_dir,
            "example.omnia.alpha",
            "0.1.0",
            &["doc.read"],
            &[],
        );
        write_wasm_plugin(
            &dev_alpha,
            "example.omnia.alpha",
            "0.2.0",
            &["doc.read"],
            &[],
        );
        write_wasm_plugin(&dev_zeta, "example.omnia.zeta", "0.1.0", &["doc.read"], &[]);

        // Install zeta first, then user alpha, then dev alpha (`--dev`), checking deterministic order & shadowing.
        assert_eq!(
            run_cli(&[
                "plugin",
                "install",
                dev_zeta.to_str().unwrap(),
                "--dev",
                "--config-dir",
                cfg_s,
                "--cache-dir",
                cache_s,
            ])
            .code,
            EXIT_OK
        );
        assert_eq!(
            run_cli(&[
                "plugin",
                "install",
                user_dir.to_str().unwrap(),
                "--config-dir",
                cfg_s,
                "--cache-dir",
                cache_s,
            ])
            .code,
            EXIT_OK
        );
        assert_eq!(
            run_cli(&[
                "plugin",
                "install",
                dev_alpha.to_str().unwrap(),
                "--dev",
                "--config-dir",
                cfg_s,
                "--cache-dir",
                cache_s,
            ])
            .code,
            EXIT_OK
        );

        let list = run_cli(&[
            "plugin",
            "list",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
            "--workspace",
            ws_s,
            "--json",
        ]);
        assert_eq!(list.code, EXIT_OK);
        let parsed: Value = serde_json::from_str(list.stdout.trim()).unwrap();
        let plugins = parsed["plugins"].as_array().unwrap();
        assert_eq!(plugins.len(), 2);
        // Lexicographical PluginId order (`EINV9`): alpha before zeta.
        assert_eq!(plugins[0]["id"], json!("example.omnia.alpha"));
        assert_eq!(plugins[0]["version"], json!("0.2.0"));
        assert_eq!(plugins[0]["scope"], json!("dev_dir"));
        assert_eq!(plugins[0]["shadowed_count"], json!(1));
        assert_eq!(plugins[1]["id"], json!("example.omnia.zeta"));

        // Removing `--scope dev` unlinks dev_alpha without deleting source files on disk.
        let rem_dev = run_cli(&[
            "plugin",
            "remove",
            "example.omnia.alpha",
            "--scope",
            "dev",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
        ]);
        assert_eq!(rem_dev.code, EXIT_OK, "{}", rem_dev.stderr);
        assert!(dev_alpha.join("plugin.toml").is_file());

        // Now user_global alpha (0.1.0) is visible again.
        let list_after = run_cli(&[
            "plugin",
            "list",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
            "--json",
        ]);
        let after_json: Value = serde_json::from_str(list_after.stdout.trim()).unwrap();
        assert_eq!(after_json["plugins"][0]["version"], json!("0.1.0"));
        assert_eq!(after_json["plugins"][0]["scope"], json!("user_global"));
    }

    #[test]
    fn e1_4_einv8_workspace_trust_and_consent_gates() {
        let scratch = Scratch::new("einv8");
        let cfg = scratch.path().join("cfg");
        let cache = scratch.path().join("cache");
        let ws = scratch.path().join("ws");
        fs::create_dir_all(&ws).unwrap();
        let cfg_s = cfg.to_str().unwrap();
        let cache_s = cache.to_str().unwrap();
        let ws_s = ws.to_str().unwrap();

        let wasm_src = scratch.path().join("wasm-src");
        write_wasm_plugin(
            &wasm_src,
            "example.omnia.ws-tool",
            "0.1.0",
            &["doc.write"],
            &["example.org"],
        );
        let install_ws = run_cli(&[
            "plugin",
            "install",
            wasm_src.to_str().unwrap(),
            "--workspace",
            ws_s,
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
        ]);
        assert_eq!(install_ws.code, EXIT_OK, "{}", install_ws.stderr);

        // 1. Workspace-local starts untrusted (`EINV8`).
        let list1 = run_cli(&[
            "plugin",
            "list",
            "--workspace",
            ws_s,
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
            "--json",
        ]);
        let l1: Value = serde_json::from_str(list1.stdout.trim()).unwrap();
        assert_eq!(l1["plugins"][0]["state"], json!("untrusted_workspace"));

        // 2. Enable without `--trust-workspace` fails (`EINV8`).
        let no_trust = run_cli(&[
            "plugin",
            "enable",
            "example.omnia.ws-tool",
            "--workspace",
            ws_s,
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
        ]);
        assert_eq!(no_trust.code, EXIT_FAILURE);
        assert!(no_trust.stderr.contains("untrusted") || no_trust.stderr.contains("trusted"));

        // 3. Enable with `--trust-workspace` but without `--grant-consent` still fails (`EINV8`).
        let no_consent = run_cli(&[
            "plugin",
            "enable",
            "example.omnia.ws-tool",
            "--workspace",
            ws_s,
            "--trust-workspace",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
        ]);
        assert_eq!(no_consent.code, EXIT_FAILURE);
        assert!(no_consent.stderr.contains("--grant-consent"));
        assert!(no_consent.stderr.contains("doc.write"));
        assert!(no_consent.stderr.contains("example.org"));

        // 4. Enable with `--trust-workspace --grant-consent` succeeds.
        let ok_enable = run_cli(&[
            "plugin",
            "enable",
            "example.omnia.ws-tool",
            "--workspace",
            ws_s,
            "--trust-workspace",
            "--grant-consent",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
        ]);
        assert_eq!(ok_enable.code, EXIT_OK, "{}", ok_enable.stderr);

        // 5. Capability upgrade revokes auto-enable (`ETC-consent-gate`, `EINV8`).
        let wasm_v2 = scratch.path().join("wasm-v2");
        write_wasm_plugin(
            &wasm_v2,
            "example.omnia.ws-tool",
            "0.2.0",
            &["doc.write", "fs.workspace.write"],
            &["example.org"],
        );
        assert_eq!(
            run_cli(&[
                "plugin",
                "install",
                wasm_v2.to_str().unwrap(),
                "--workspace",
                ws_s,
                "--force",
                "--config-dir",
                cfg_s,
                "--cache-dir",
                cache_s,
            ])
            .code,
            EXIT_OK
        );
        let upgrade_refused = run_cli(&[
            "plugin",
            "enable",
            "example.omnia.ws-tool",
            "--workspace",
            ws_s,
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
        ]);
        assert_eq!(upgrade_refused.code, EXIT_FAILURE);
        assert!(upgrade_refused.stderr.contains("--grant-consent"));

        // 6. `--safe-mode` disables plugins and refuses enable (`ED13`).
        let safe_list = run_cli(&[
            "plugin",
            "list",
            "--safe-mode",
            "--workspace",
            ws_s,
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
            "--json",
        ]);
        let sl: Value = serde_json::from_str(safe_list.stdout.trim()).unwrap();
        assert_eq!(sl["plugins"][0]["state"], json!("disabled"));
        assert_eq!(
            run_cli(&[
                "plugin",
                "enable",
                "example.omnia.ws-tool",
                "--safe-mode",
                "--workspace",
                ws_s,
                "--config-dir",
                cfg_s,
                "--cache-dir",
                cache_s,
            ])
            .code,
            EXIT_FAILURE
        );

        // 7. Level 2 sidecar requires `--trust-native-exec` in addition to `--grant-consent`.
        let sidecar_src = scratch.path().join("sidecar-src");
        write_sidecar_plugin(&sidecar_src, "example.omnia.sidecar", "0.1.0");
        assert_eq!(
            run_cli(&[
                "plugin",
                "install",
                sidecar_src.to_str().unwrap(),
                "--config-dir",
                cfg_s,
                "--cache-dir",
                cache_s,
            ])
            .code,
            EXIT_OK
        );
        let sidecar_no_exec = run_cli(&[
            "plugin",
            "enable",
            "example.omnia.sidecar",
            "--grant-consent",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
        ]);
        assert_eq!(sidecar_no_exec.code, EXIT_FAILURE);
        assert!(sidecar_no_exec.stderr.contains("--trust-native-exec"));
        assert!(sidecar_no_exec.stderr.contains("full OS user rights"));

        let sidecar_ok = run_cli(&[
            "plugin",
            "enable",
            "example.omnia.sidecar",
            "--grant-consent",
            "--trust-native-exec",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
        ]);
        assert_eq!(sidecar_ok.code, EXIT_OK, "{}", sidecar_ok.stderr);
    }

    #[test]
    fn e1_4_git_url_install_pinned_local_bare_repo_and_flag_injection_refusal() {
        let scratch = Scratch::new("git-install");
        let work_repo = scratch.path().join("work-repo");
        let bare_repo = scratch.path().join("remote.git");
        let cfg = scratch.path().join("cfg");
        let cache = scratch.path().join("cache");
        let cfg_s = cfg.to_str().unwrap();
        let cache_s = cache.to_str().unwrap();

        fs::create_dir_all(&work_repo).unwrap();
        git_run(&work_repo, &["init", "-b", "main"]);
        git_run(&work_repo, &["config", "user.name", "Omnia Test"]);
        git_run(&work_repo, &["config", "user.email", "test@example.org"]);

        // Commit v0.1.0 (both at repo root and in `plugins/sub` for `--subdir` check).
        write_wasm_plugin(
            &work_repo,
            "example.omnia.git-plugin",
            "0.1.0",
            &["doc.read"],
            &[],
        );
        write_wasm_plugin(
            &work_repo.join("plugins/sub"),
            "example.omnia.sub-plugin",
            "0.1.0",
            &["doc.read"],
            &[],
        );
        git_run(&work_repo, &["add", "."]);
        git_run(&work_repo, &["commit", "-m", "v0.1.0"]);
        git_run(&work_repo, &["tag", "v0.1.0"]);
        let sha_v1 = git_run(&work_repo, &["rev-parse", "HEAD"])
            .trim()
            .to_owned();

        // Commit v0.2.0 on main (untagged).
        write_wasm_plugin(
            &work_repo,
            "example.omnia.git-plugin",
            "0.2.0",
            &["doc.read"],
            &[],
        );
        git_run(&work_repo, &["add", "."]);
        git_run(&work_repo, &["commit", "-m", "v0.2.0"]);
        let sha_v2 = git_run(&work_repo, &["rev-parse", "HEAD"])
            .trim()
            .to_owned();

        // Clone bare repo locally (zero internet access).
        git_run(
            scratch.path(),
            &[
                "clone",
                "--bare",
                work_repo.to_str().unwrap(),
                bare_repo.to_str().unwrap(),
            ],
        );
        let file_url = format!(
            "file:///{}",
            bare_repo
                .to_str()
                .unwrap()
                .trim_start_matches('/')
                .replace('\\', "/")
        );

        // 1. Unpinned install and floating branch name are refused.
        let unpinned = run_cli(&[
            "plugin",
            "install",
            &file_url,
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
        ]);
        assert_eq!(unpinned.code, EXIT_FAILURE);
        assert!(unpinned.stderr.contains("pinning"));

        let branch_ref = run_cli(&[
            "plugin",
            "install",
            &file_url,
            "--rev",
            "main",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
        ]);
        assert_eq!(branch_ref.code, EXIT_FAILURE);

        // 2. Flag-injection and unsafe remote-helper attempts are refused before spawning git.
        for bad_args in [
            vec![
                "plugin",
                "install",
                "--git",
                "--rev",
                "v0.1.0",
                "--config-dir",
                cfg_s,
                "--cache-dir",
                cache_s,
                "--",
                "--upload-pack=/bin/sh",
            ],
            vec![
                "plugin",
                "install",
                "ext::sh -c evil",
                "--rev",
                "v0.1.0",
                "--config-dir",
                cfg_s,
                "--cache-dir",
                cache_s,
            ],
            vec![
                "plugin",
                "install",
                &file_url,
                "--tag",
                "--upload-pack=evil",
                "--config-dir",
                cfg_s,
                "--cache-dir",
                cache_s,
            ],
            vec![
                "plugin",
                "install",
                &file_url,
                "--commit",
                "--help",
                "--config-dir",
                cfg_s,
                "--cache-dir",
                cache_s,
            ],
        ] {
            let out = run_cli(&bad_args);
            assert_eq!(out.code, EXIT_FAILURE, "flag injection {bad_args:?}");
            assert!(out.stdout.is_empty());
        }

        // 3. Install pinned `--tag v0.1.0` via `file://` URL.
        let tag_install = run_cli(&[
            "plugin",
            "install",
            &file_url,
            "--tag",
            "v0.1.0",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
            "--json",
        ]);
        assert_eq!(tag_install.code, EXIT_OK, "{}", tag_install.stderr);
        let tag_json: Value = serde_json::from_str(tag_install.stdout.trim()).unwrap();
        assert_eq!(tag_json["id"], json!("example.omnia.git-plugin"));
        assert_eq!(tag_json["version"], json!("0.1.0"));
        assert_eq!(tag_json["git_commit"], json!(sha_v1));

        // 4. Upgrade to pinned `--commit <sha_v2>` using `--git <bare_repo>` + `--force`.
        let commit_install = run_cli(&[
            "plugin",
            "install",
            bare_repo.to_str().unwrap(),
            "--git",
            "--commit",
            &sha_v2,
            "--force",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
            "--json",
        ]);
        assert_eq!(commit_install.code, EXIT_OK, "{}", commit_install.stderr);
        let commit_json: Value = serde_json::from_str(commit_install.stdout.trim()).unwrap();
        assert_eq!(commit_json["version"], json!("0.2.0"));
        assert_eq!(commit_json["git_commit"], json!(sha_v2));

        // 5. `--subdir` install from pinned `--rev v0.1.0`.
        let subdir_install = run_cli(&[
            "plugin",
            "install",
            &file_url,
            "--rev",
            "v0.1.0",
            "--subdir",
            "plugins/sub",
            "--config-dir",
            cfg_s,
            "--cache-dir",
            cache_s,
            "--json",
        ]);
        assert_eq!(subdir_install.code, EXIT_OK, "{}", subdir_install.stderr);
        let sub_json: Value = serde_json::from_str(subdir_install.stdout.trim()).unwrap();
        assert_eq!(sub_json["id"], json!("example.omnia.sub-plugin"));
    }
}
