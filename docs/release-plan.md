# Omnia v1 release plan

This plan is the "planning needed" item of [ROADMAP.md](../ROADMAP.md) stage 5 (*Prepare and
validate a release*): the release checklist, the platform matrix, packaging, versioning and
compatibility, licence obligations, known limitations, clean-install verification and issue
reporting. Ids in this file use the `R` prefix (`RQ` open questions, `RC` checklist items); they
are not used anywhere else in the repository.

Stage 5 is **not complete**. It is complete only when every `RC` item below holds with linked
evidence. All six owner decisions (`RQ1`–`RQ6`) were answered on 2026-12-09 and all required
performance gates (`RC2`, ending with `U5.6`/`UH4`) closed on 2026-12-14; the remaining open items
(`RC3`–`RC13`) are committing the Windows golden baselines (`RC3`), CI/Orion release-bundle runs
(`RC4`, `RC5`, `RC8`), licence, compatibility, documentation, macOS hygiene and repository
PII/secrets scrub verification (`RC6`, `RC7`, `RC10`, `RC12`, `RC13`), manual clean installs (`RC9`)
and final tagging/publication (`RC11`).

Sources this plan relies on: `sim-plan.md` `SD12` and `SINV11` (bundled ngspice licensing and
build hygiene), `sim-roadmap.md` `S4.2` and `HS2` (bundle packaging, signed 2026-12-08 with
follow-ups), `docs/measurements/S3.6.md` (instrument limitations and the waived Windows golden
baselines), `ui-plan.md` `UQ3`, `UQ5`, `UD8`, `UD9` (file experience and recovery defaults) and
AGENTS.md (hard rules, machines).

## 1. Owner decisions (`RQ1`–`RQ6`)

Hard rule 4 of AGENTS.md applies: these are the owner's decisions, recorded with their dates.
ROADMAP.md's "Decisions still open" is updated to match.

| Id | Question | Decision (dated) | Blocks |
| --- | --- | --- | --- |
| `RQ1` | Which operating systems and versions are supported at launch? (ROADMAP.md "Decisions still open") | **Decided (owner, 2026-12-08 & 2026-12-09):** Windows 10 or 11 x86_64; Linux x86_64 at the glibc baseline of `ubuntu-latest` with Wayland and a Vulkan driver (Wayland-only in v1; no X11); macOS 13.0 (Ventura) or later on **both Apple silicon (`arm64`) and Intel (`x86_64`)** (`MACOSX_DEPLOYMENT_TARGET=13.0`). | `RC1` (done), `RC9`, `RC10` |
| `RQ2` | Who provides the licence notices of the Rust crates compiled into `omnia-app`, `omnia` and `omnia-ngspice-worker` (MIT, BSD and Apache-2.0 require them on binary redistribution), and with which tool? (`HS2` follow-up 5, `sim-roadmap.md` 2026-12-07 `S4.2` log) | **Decided (owner, 2026-12-09):** `THIRD_PARTY-RUST.txt` is generated deterministically at package/release time from `Cargo.lock` by the in-repo standard-library Python script `scripts/generate-rust-notices.py` (zero new crates or external tools) covering the union of normal transitive Rust dependencies across all four release targets (`x86_64-pc-windows-msvc`, `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin`), verified on every PR by `--verify` in `ci.yml`, and shipped inside every package. | `RC6` |
| `RQ3` | Are the binaries code-signed (Windows Authenticode; macOS Developer ID signing and notarisation), and are the archives signed? | **Decided (owner, 2026-12-09):** `0.1.0` ships unsigned `.msi` / `.dmg` / `.zip` / `.tar.gz` packages with SHA-256 checksums only (macOS binaries and `Omnia.app` carry ad-hoc signatures required by Apple silicon, without Developer ID signing or notarisation). Windows shows an unknown-publisher prompt, and macOS Gatekeeper refuses quarantined, unnotarised apps until the user clears the quarantine (`QUICKSTART.md`). Code signing can be added later once certificates are provisioned. | `RC11`, `RC12` |
| `RQ4` | How is Omnia distributed and updated? | **Decided (owner, 2026-12-09):** Native **Windows `.msi` installer** (built with WiX Toolset v5 `5.0.2`, MS-RL build-time CI tool only, not linked or distributed) and **macOS `.dmg` disk images** containing `Omnia.app` (for both `arm64` and `x86_64`), plus portable `.zip` (Windows) and `.tar.gz` (Linux, macOS) archives, attached to a GitHub release that the owner publishes by hand from the workflow's draft. No automatic update in `0.1.0`. | `RC11`, `RC12` |
| `RQ5` | What versioning and file-compatibility promise does v1 make? (`UD9` defers any file compatibility promise to stage 5; ROADMAP.md "Decisions still open") | **Decided (owner, 2026-12-09):** Initial release version **`0.1.0`** (semantic versioning `0.x` until `1.0.0`). Files: every release opens `.omnia` files saved by earlier releases (the loader reads format versions 2, 3 and 4 and refuses others with a typed error); any format version change is called out in the release notes. | `RC7`, `RC11` |
| `RQ6` | Who owns each checklist item on each platform? | **Decided (owner, 2026-12-09):** Owner: decisions, desktop clean-install runs, the Orion and Windows desktop sessions, publishing. Agents: scripts, workflow, documentation and evidence write-ups. CI: package builds and headless smoke tests. | Every `RC` item |

## 2. Platform matrix

| Platform | Status for v1 (`0.1.0`) | Packages | Bundled ngspice | Verified by |
| --- | --- | --- | --- | --- |
| Windows 10/11 x86_64 (MSVC build, MSYS2 UCRT64 `libngspice-0.dll`) | **Supported (`RQ1`, 2026-12-09)** | `omnia-<ver>-windows-x86_64.msi` (WiX v5) and `.zip` | `SD12` bundle with exempt MinGW runtime DLLs | Release workflow on `windows-latest` (headless); owner desktop clean install (`RC9`) |
| Linux x86_64 (glibc `ubuntu-latest`, Wayland, Vulkan) | **Supported (`RQ1`, 2026-12-09)**; Wayland only | `omnia-<ver>-linux-x86_64.tar.gz` | `SD12` bundle, `libngspice.so` | Release workflow on `ubuntu-latest` (headless); Orion desktop clean install (`RC9`) |
| macOS 13.0+ arm64 (Apple silicon) | **Supported (`RQ1`, 2026-12-08 & 2026-12-09)** | `omnia-<ver>-macos-arm64.dmg` (`Omnia.app`) and `.tar.gz` | `SD12` recipe, `libngspice.dylib` (`@loader_path/libngspice.dylib`) | Release workflow on `macos-latest` (headless); owner desktop clean install (`RC9`) |
| macOS 13.0+ x86_64 (Intel) | **Supported (`RQ1`, 2026-12-09)** | `omnia-<ver>-macos-x86_64.dmg` (`Omnia.app`) and `.tar.gz` | `SD12` recipe, `libngspice.dylib` (`@loader_path/libngspice.dylib`) | Release workflow on `macos-15-intel` (headless); owner desktop clean install on Intel hardware (`RC9`) |

Performance budgets are certified only on the Orion reference machine (AGENTS.md hard rule 3);
a platform's presence in this matrix says nothing about budgets.

## 3. Package layouts and runtime discovery

`scripts/package-release.sh` (Linux, macOS) and `scripts/package-release.ps1`
(Windows) assemble the staged directory and build:

- **Portable archives** (`.tar.gz` on Linux/macOS, `.zip` on Windows):

```
omnia-<version>-<os>-<arch>/
  omnia-app[.exe]            desktop application
  omnia[.exe]                command-line tool (`omnia help`, `omnia version`)
  ngspice/                   the audited SD12 bundle, copied as built, from build-ngspice.{sh,ps1} --bundle:
    omnia-ngspice-worker[.exe], libngspice.so | libngspice.dylib | libngspice-0.dll (+ exempt MinGW runtime DLLs),
    AUDIT.txt, BUILD-INFO.txt, MANIFEST.sha256, REPLACING-LIBNGSPICE.txt,
    licenses/, source/ngspice-47.tar.gz, source/ngspice-patches/, source/build-ngspice.{sh,ps1}
  examples/                  examples/circuits/*.omnia and its README
  README.md, QUICKSTART.md, LICENSE, NOTICE, BRAND.md, THIRD_PARTY.md,
  THIRD_PARTY-RUST.txt, BUILD-INFO.txt
  SHA256SUMS.txt             SHA-256 of every other file
```

- **Windows `.msi` installer** (`scripts/packaging/windows/Omnia.wxs`, WiX Toolset v5): installs the
  exact staged tree above into `C:\Program Files\Omnia\`, adds a Start Menu shortcut (`Omnia`) with
  `brand/omnia.ico`, associates `.omnia` files with `omnia-app.exe`, and adds the install folder to
  the system `PATH` so `omnia` is callable from the terminal.
- **macOS `.dmg` disk image** (`Omnia <version>`): contains `Omnia.app` alongside an
  `/Applications` symlink and top-level `examples/` and licence files. Inside `Omnia.app`:
  - `Contents/Info.plist` (`com.reid-engineered.omnia`, `LSMinimumSystemVersion=13.0`; Finder
    `.omnia` document-type association is omitted until `omnia-app` registers GPUI's
    `Application::on_open_urls` handler)
  - `Contents/MacOS/omnia-app` and `Contents/MacOS/omnia` (signed Mach-O executables only, per
    Apple bundle layout rules)
  - `Contents/Resources/ngspice/` (the unmodified `SD12` bundle, discovered via
    `../Resources/ngspice/` so `ngspice/MANIFEST.sha256` verifies inside the app bundle)
  - `Contents/Resources/Omnia.icns` (from `brand/omnia.icns`), `examples/`, `README.md`,
    `QUICKSTART.md`, `LICENSE`, `NOTICE`, `BRAND.md`, `THIRD_PARTY.md`, `THIRD_PARTY-RUST.txt`,
    and `BUILD-INFO.txt`
  - Ad-hoc signed on the outer bundle (`codesign --force --sign -`, without `--deep`, verified
    with `codesign --verify --strict`) so `ngspice/MANIFEST.sha256` stays intact.

The `ngspice/` directory is the audited `S4.2` bundle copied unchanged, so its own
`MANIFEST.sha256` still verifies inside every package and `REPLACING-LIBNGSPICE.txt` stays true.

`omnia-sim-ngspice` (`crates/omnia-sim-ngspice/src/engine.rs`) resolves the engine in this order,
so an unpacked archive, installed `.msi` or `Omnia.app` runs both engines with no environment
variables:

1. **Worker:** an explicit path from the caller; else `OMNIA_NGSPICE_WORKER` when it names a
   file; else `omnia-ngspice-worker` beside the running executable; else in its `ngspice/`
   subdirectory (`RELEASE_BUNDLE_SUBDIR`); else in `../Resources/ngspice/` (the macOS `Omnia.app`
   bundle layout); else in the executable's parent directory (the Cargo test layout).
2. **Library:** an explicit path; else `OMNIA_NGSPICE_LIB`, then `NGSPICE_LIB`, when they name a
   file; else `libngspice` beside the worker; else beside the executable.

An override that names no file is skipped, and discovery continues with the bundled files. The
`discovery_tests` unit tests in that file cover the archive layout, co-located files, the
overrides, the fallback and the explicit paths.

## 4. Building release packages

| Where | Command | Result |
| --- | --- | --- |
| Notices | `python3 scripts/generate-rust-notices.py --verify` (or `--out dist/THIRD_PARTY-RUST.txt`) | Verifies (or generates) `THIRD_PARTY-RUST.txt` deterministically from `Cargo.lock` (`ci.yml` runs `--verify` on every PR) |
| Linux, macOS | `bash scripts/package-release.sh --out dist --require-rust-notices --smoke-test` | Builds the three binaries, generates `THIRD_PARTY-RUST.txt` from `Cargo.lock`, builds the `SD12` bundle, the `.tar.gz` (and `.dmg` on macOS) with `.sha256` files, then runs the smoke tests |
| Windows | `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package-release.ps1 -OutDir dist -MsysRoot C:\msys64 -RequireRustNotices -RequireMsi -SmokeTest` | Same, with MSYS2 UCRT64 for `libngspice` and WiX v5 for the `.msi` installer |
| GitHub Actions | `.github/workflows/release.yml`, run by hand (`workflow_dispatch`) or by pushing a `v*` tag | Generates `THIRD_PARTY-RUST.txt` (`--out`), builds and smoke-tests Windows (`.msi` + `.zip`), Linux (`.tar.gz`), macOS arm64 (`.dmg` + `.tar.gz`), and macOS x86_64 (`.dmg` + `.tar.gz`), uploads workflow artifacts, and on a tag creates a **draft** release with combined `SHA256SUMS.txt` |

`--no-build` / `-NoBuild` reuses existing release binaries; `--ngspice-bundle` / `-NgspiceBundle`
reuses an existing bundle directory; otherwise each run builds the bundle into a fresh
`ngspice-bundle/` directory and requires exactly one result there. By default the packaging scripts
generate `THIRD_PARTY-RUST.txt` into `<out>/THIRD_PARTY-RUST.txt`; `--rust-notices <file>` /
`-RustNotices <file>` supplies an existing file instead. `--require-rust-notices` /
`-RequireRustNotices` fails when notices cannot be included; `-RequireMsi` fails when `wix` is
not on `PATH` (`-SkipMsi` skips `.msi` for local builds without WiX).

Reproducibility: the inputs are pinned (Rust toolchain, `Cargo.lock` with `--locked`, the
checksum-pinned ngspice tarball and flags), archive entries are ordered by path and stamped with
the commit time, and owners and permissions are normalised. Bit-for-bit identical packages across
hosts are **not** claimed: the Rust binaries embed build paths, macOS `bsdtar` cannot sort, and
`.dmg` / `.msi` containers carry creation metadata.

## 5. Smoke test

`scripts/smoke-test-release.sh <archive.tar.gz|image.dmg>` and `scripts/smoke-test-release.ps1 -Archive <zip> | -Msi <msi>`
unpack, mount (`.dmg`), or administratively extract (`msiexec /a` for `.msi`) into a fresh
temporary directory with `OMNIA_NGSPICE_LIB`, `OMNIA_NGSPICE_WORKER` and `NGSPICE_LIB` unset and
check, failing on the first problem:

1. For archives and `.msi`: `SHA256SUMS.txt` verifies and lists exactly the package's files; for
   `.dmg`: mounts read-only, verifies `Applications` symlink, `plutil -lint` on `Info.plist`,
   `Omnia.icns`, `codesign --verify --strict` on `Omnia.app`, and
   `Omnia.app/Contents/Resources/ngspice/MANIFEST.sha256`; for all packages:
   `ngspice/MANIFEST.sha256` verifies.
2. `LICENSE` (Apache-2.0), `NOTICE`, `BRAND.md`, `THIRD_PARTY.md` (with its ngspice entry),
   `THIRD_PARTY-RUST.txt`, the LGPLv2.1 §6 notice, the ngspice licence texts, the unmodified
   source tarball and the Omnia patch to it are present.
   On Windows, `scripts/check-mingw-licences.ps1` requires every MinGW runtime DLL beside the
   library to have its own line in `MinGW-RUNTIME-NOTICE.txt` (owning MSYS2 package and version,
   found with `pacman -Qo` when the bundle is built, and the number of licence files) and exactly
   that many non-empty licence files in the archive. `package-release.ps1` runs the same check on
   every bundle it packages, built or reused.
3. `omnia version`, `omnia help`, `omnia-app --version` and `omnia-app --help` run and report the
   package's version.
4. The package's own `ngspice/source/build-ngspice.{sh,ps1}` audit (`--audit` / `-Audit`) passes
   on `libngspice` and `omnia-ngspice-worker`. The audit fails closed: a file it cannot inspect
   (not ELF / Mach-O / PE, no dependency listing, or a failing `nm`) is a failure, never a pass.
   On macOS, `otool -D` also verifies `libngspice.dylib`'s install name is
   `@loader_path/libngspice.dylib` (`RC12`).
   Neither `omnia` nor `omnia-app` links
   `libngspice` (`SINV11`); their dynamic dependencies are printed for the record.
5. `scripts/release_smoke.py` opens every example, requires zero ERC diagnostics, and runs each
   on `RIS-C` and the bundled `ngspice` against the values in section 7, plus engine parity.
6. LGPLv2.1 §6: with the bundled library moved out of the unpacked/copied package,
   `OMNIA_NGSPICE_LIB` pointing at a replacement outside it runs `ngspice` again. On Windows the
   replacement directory holds the library and copies of its runtime DLLs, while the runtime DLLs
   beside the worker are swapped for invalid files of the same names, so the run passes only if
   the replacement's own runtime DLLs win the search.
7. `omnia-app --frames 5 examples/wien-bridge-oscillator.omnia` opens and exits, unless
   `OMNIA_HEADLESS_CI` is set or (Linux) there is no display; the skip is printed.

Every reply from `omnia serve` is awaited for at most 120 s and each simulation job for at most
300 s, so a stalled process fails the smoke test instead of hanging it. The release workflow sets
`OMNIA_HEADLESS_CI`, so step 7 runs only in the manual clean install (`RC9`).

## 6. Release checklist

Each item names its owner (`RQ6`, decided 2026-12-09) and the evidence that closes it. Record
evidence under `docs/measurements/` or in the release pull request, and link it here when the item
closes.

| Id | Item | Owner | Status / Done when |
| --- | --- | --- | --- |
| `RC1` | Supported platforms decided | Owner | **Done (2026-12-09):** `RQ1` answered (Windows 10/11 x86_64, Linux x86_64 Wayland+Vulkan, macOS 13.0+ arm64 & x86_64); ROADMAP.md updated |
| `RC2` | Required gates accepted | Owner (Orion, Windows desktop) | **Done (2026-12-14):** `S4.4` / `HS4` **done (2026-12-09, PR #310)**; `U3.8`, `U4.7`, `U5.5`, and `U1.10` **done (2026-12-12, Orion PASS)**; `U5.6` / `UH4` **done (2026-12-14, PR #336, `docs/ui-report.md`, Orion `460/460` PASS + owner `UH4` sign-off)** |
| `RC3` | Windows golden baselines captured | Owner (Windows desktop) | **In progress (verified locally 2026-12-14):** Owner ran and approved the Windows golden suites on 2026-12-14; committing the updated PNG baselines into `tests/golden/` closes `RC3`. Saved project folders (`UD26`, U9) change Home before the tag (`UQ35`), so the Home goldens are captured again in U9.5 |
| `RC4` | `SD12` bundles executed on the release platforms | Owner / CI | **In progress (Orion Linux `x86_64` PASS 2026-12-18):** `scripts/build-ngspice.sh --bundle` on Orion at clean `main` `98d108a4` passed strict `SD12`/`SINV11` audits for both `libngspice.so` and `omnia-ngspice-worker` with `MANIFEST.sha256` verified ([`docs/measurements/RC4.md`](measurements/RC4.md), [`AUDIT.txt`](measurements/RC4/orion-2026-12-18/AUDIT.txt)); remaining platforms (Windows, macOS `arm64`, macOS `x86_64`) close on the final release workflow run |
| `RC5` | Release workflow green | Agent / CI | **Open:** A `workflow_dispatch` run of `release.yml` on the release commit passes the Windows (`.msi` + `.zip`), Linux (`.tar.gz`), macOS arm64 (`.dmg` + `.tar.gz`), and macOS x86_64 (`.dmg` + `.tar.gz`) jobs; logs and artifacts linked |
| `RC6` | Licences complete | Owner (`RQ2`), agent | **Ready for CI verification:** `THIRD_PARTY-RUST.txt` generated deterministically from `Cargo.lock` by `scripts/generate-rust-notices.py` (630 crates across all 4 release targets) ships in every package and is verified by `--verify` in `ci.yml`; `cargo deny check` green; `THIRD_PARTY.md`, `LICENSE`, `NOTICE`, `BRAND.md` and ngspice/MinGW material reviewed against package contents |
| `RC7` | File compatibility checked | Agent, owner (`RQ5`) | **Implemented (verify in CI):** `crates/omnia-doc/tests/rc7_file_compat.rs::rc7_opens_committed_v2_v3_v4_fixtures` opens committed v2 (`tests/golden/inverting-amp.ron`), v3 (`tests/golden/sim/wien-oscillator-live.ron`) and v4 (`crates/omnia-doc/tests/fixtures/rc7_v4.omnia`) fixtures, asserting expected part/net counts, content and migration round-trips; compatibility promise written into `CHANGELOG.md` `[0.1.0]` release notes |
| `RC8` | Reference circuits validated | CI | **Open:** `crates/omnia-cli/tests/release_examples.rs` and the simulation gates pass in `ci.yml` with `OMNIA_NGSPICE_REQUIRED=1`; the smoke test passes on every `.msi`, `.dmg`, `.zip` and `.tar.gz` |
| `RC9` | Clean install on each platform | Owner | **Open:** Section 8 completed on a Windows desktop (`.msi`), on a Linux Wayland desktop (Orion, `.tar.gz`), on Apple silicon macOS (`arm64` `.dmg`) and on Intel macOS (`x86_64` `.dmg`), from the candidate packages, with notes recorded |
| `RC10` | Documentation matches the packages | Agent | **Updated (verify on final candidate):** README.md, QUICKSTART.md, this plan's limitations (section 9) and the examples README describe what `0.1.0` ships |
| `RC12` | macOS release hygiene | Agent, owner (`RQ3`/`RQ4`) | **Implemented (verify in CI):** `libngspice.dylib` install name set to `@loader_path/libngspice.dylib` (checked by `smoke-test-release.sh`), `Omnia.app` + `.dmg` built for both `arm64` and `x86_64` with `MACOSX_DEPLOYMENT_TARGET=13.0` and `brand/omnia.icns`, `-psn_*` ignored in `omnia-app`, and unsigned/unnotarised status documented under `RQ3` |
| `RC13` | Repository PII, Tailscale & secrets scrub | Agent, owner | **Working tree complete (2026-12-19); history rewritten; guard extended 2026-12-24:** Working-tree text files and compressed archives scrubbed (emails, Tailscale IPs/SSH/daemon args, host IDs/battery serials/session sockets, personal hostnames, local OS usernames/home paths, `ps` CLI args/OAuth URLs/browser-tunnel args, and `tar` `uid`/`gid`/`uname`/`gname` headers zeroed), measurement and packaging scripts hardened (`uname -srm`, `ps` `comm` only, `POWER_SUPPLY_SERIAL_NUMBER` filtered, deterministic zero-owner tar with `COPYFILE_DISABLE=1` on macOS `bsdtar`), and zero-dependency CI guard (`scripts/check-pii-secrets.py` + `scripts/test_check_pii_secrets.py`) wired into `.github/workflows/ci.yml`. The guard now also scans `.tar.xz` and other compressed archives (member contents, paths, and tar owner headers), commit author/committer identity, and commit messages, with local hooks installable via `python3 scripts/install-git-hooks.py`. Open for owner: confirm GitHub cache purge after the history rewrite |
| `RC11` | Version, tag and publication | Owner | **Open:** Version `0.1.0` confirmed in `Cargo.toml` (`RQ5`), tag `v0.1.0` pushed, draft release reviewed (`.msi`, `.dmg`, `.zip`, `.tar.gz`, `SHA256SUMS.txt`, notes) and published by the owner |

## 7. Reference circuits

`examples/circuits/` holds the curated examples. Each is checked on every pull request by
`crates/omnia-cli/tests/release_examples.rs` (byte-identical to its validated source; opens; zero
ERC diagnostics; simulates on `RIS-C` and, when available, `ngspice`) and against the packaged
binaries by `scripts/release_smoke.py`. The tolerances are those of the tests that validated the
circuits; none is looser.

| Example | Source | Analysis | Check |
| --- | --- | --- | --- |
| `resistor-bridge.omnia` | `STC-lin-01` (`crates/omnia-app/src/sim/selftest.rs`) | `OP` | `vdiv` = 20/3 V within `SK4` (`|a − b| ≤ 1e-7·max(|a|, |b|) + 1e-12`), as the first-boot self-test checks it |
| `rc-lowpass.omnia` | `Catalog::builtin()` builder of the `S4.1` RC filter (1 kΩ, 159.15494309 nF) | `AC`, 40 points/decade, 10 Hz–100 kHz | −3 dB bandwidth 1 kHz within 0.5%; engine parity within 0.5% |
| `wien-bridge-oscillator.omnia` | `tests/golden/sim/wien-oscillator-live.ron` (`STC-wien-01`) | `TRAN` 20 µs to 40 ms, `uic` | Frequency after 20 ms within 0.5% of the loaded target (719.84 Hz); engine parity within 0.5% |

Measured on macOS (Apple M1 Max, local build; certifies nothing): bridge 6.66667 V on both engines; RC
1000.1 Hz on both; Wien 719.235 Hz (`RIS-C`) and 718.81 Hz (`ngspice`), parity 0.059%.

## 8. Clean-install verification (manual, `RC9`)

Run on a machine, or a fresh user account, that has never had Omnia, a Rust toolchain or ngspice
installed, at the desktop, with other applications closed. `RC9` requires running the primary
platform package for each supported platform (Windows `.msi`, Linux `.tar.gz`, macOS `arm64`
`.dmg`, and macOS `x86_64` `.dmg` on Intel hardware) and also supports verifying the portable
`.zip` / `.tar.gz` archives.

1. Download the candidate package (`.msi`, `.dmg`, `.zip` or `.tar.gz`). From a workflow run, its
   `<package>.sha256` comes with it; from the draft release, the release's combined
   `SHA256SUMS.txt` lists every package. Verify the downloaded file's SHA-256 first as
   `QUICKSTART.md` shows, then prepare the installation by package type:
   - **Windows `.msi`:** Run the `.msi` installer (record the Windows SmartScreen prompt), install
     to `C:\Program Files\Omnia`, verify `SHA256SUMS.txt` inside the install folder, confirm the
     Start Menu shortcut exists, confirm `omnia version` works in a new terminal via the
     installer's machine `PATH` entry, and confirm `.omnia` is associated with `Omnia`.
   - **Windows `.zip` / Linux `.tar.gz` / macOS `.tar.gz`:** Unpack to a path containing a space
     and verify its internal `SHA256SUMS.txt` as `QUICKSTART.md` shows.
   - **macOS `.dmg`:** Mount the `.dmg` and drag `Omnia.app` to `/Applications` (the `.dmg` has
     no top-level `SHA256SUMS.txt`). Record what Gatekeeper showed on first open, then clear the
     download quarantine as `QUICKSTART.md` shows and verify
     `codesign --verify --strict /Applications/Omnia.app` and
     `/Applications/Omnia.app/Contents/Resources/ngspice/MANIFEST.sha256`.
2. Confirm no `OMNIA_NGSPICE_*` or `NGSPICE_LIB` variable is set.
3. Run `omnia version` and `omnia-app --version` (`Omnia.app/Contents/MacOS/omnia{,-app}` on
   macOS `.dmg` installs); they print the release version.
4. Start `omnia-app` (or open `/Applications/Omnia.app`). The first-boot screen appears; the
   `ngspice` row shows its green dot (self-test passed) and neither engine row reports a failure.
5. Open each example from `examples/` (`Omnia.app/Contents/Resources/examples/` on `.dmg`), run
   its analysis (section 7) on `ngspice` and on `RIS-C`, and look at the Results dock and the
   instrument (Oscilloscope on the Wien example; place a Multimeter and a Bode Plotter on the
   others).
6. Build a small circuit from scratch, save it, quit, reopen it, and simulate it.
7. Make an edit, end the process from the task manager or `kill -9`, restart, and accept the
   recovery copy (`UD9`).
8. Run the repository's `scripts/smoke-test-release.{sh,ps1}` on the same downloaded package at
   the desktop (step 7 of section 5 runs here).
9. Remove the installed package and inspect cleanup by package type, then remove the per-user
   folders `QUICKSTART.md` names and scan the user profile for any remaining file or folder named
   Omnia (the agent-connection socket lives in the session runtime directory and goes away at
   logout):
   - **Windows `.msi`:** Uninstall via Windows Installed Apps or `msiexec /x`, confirm
     `C:\Program Files\Omnia` and the Start Menu shortcut are removed, and verify in a new shell
     and registry check that Windows Installer removed its machine `PATH` entry and `.omnia`
     file association.
   - **macOS `.dmg`:** Delete `/Applications/Omnia.app` and eject the mounted `.dmg` volume.
   - **Portable archives (`.zip` / `.tar.gz`):** Delete the unpacked directory.

Record the OS version, GPU and driver, display session and scale factor, and the result of each
step.

## 9. Known v1 limitations

- **Windows golden baselines** for the live simulation workspace were waived to pre-release
  (`RC3`).
- **Unsigned distribution (`RQ3`):** `0.1.0` ships unsigned Windows `.msi` / `.zip`, macOS `.dmg`
  (`Omnia.app`, ad-hoc signed) / `.tar.gz`, and Linux `.tar.gz` packages with SHA-256 checksums,
  and no automatic updates. Windows shows an unknown-publisher prompt, and macOS Gatekeeper
  refuses quarantined, unnotarised apps until the user clears the download quarantine
  (`QUICKSTART.md`).
- **`RIS-C` is a preview engine**; `ngspice` is the default (`SQ6`).
- **Linux is Wayland-only.** `omnia-app` enables only GPUI's `wayland` backend on Linux
  (`crates/omnia-app/Cargo.toml`), so an X11-only session cannot open a window even though the
  version, audit and simulation checks pass there (`RQ1`). Linux also needs a working Vulkan
  driver.
- **Hosted CI cannot launch the application** on any platform; launch is verified by hand
  (`RC9`).
- **An `OMNIA_NGSPICE_LIB` or `OMNIA_NGSPICE_WORKER` value that names no file is ignored** and the
  bundled file is used; check the path when replacing the library.

## 10. Replacing libngspice (LGPLv2.1 §6)

`libngspice` contains ngspice's `src/frontend/numparam`, licensed LGPL v2 or later (`SD12`).
Omnia's executables contain no LGPL code; `omnia-ngspice-worker` loads the library at run time
(`SINV11`). Each archive carries what a user needs to exercise that right:

- the exact, unmodified upstream source (`ngspice/source/ngspice-47.tar.gz`, SHA-256 in
  `ngspice/BUILD-INFO.txt`), the one Omnia patch applied to it
  (`ngspice/source/ngspice-patches/`, `SD12`) and the build recipe (`ngspice/source/build-ngspice.{sh,ps1}`);
- `ngspice/REPLACING-LIBNGSPICE.txt` with the steps: replace the library file in `ngspice/` with
  a build of the same name (on Windows keeping the runtime DLLs it imports beside it), or set
  `OMNIA_NGSPICE_LIB` to the replacement. No Omnia program is relinked. Inside a macOS
  `Omnia.app` bundle, prefer `OMNIA_NGSPICE_LIB` so the bundle signature and
  `ngspice/MANIFEST.sha256` remain intact, or re-sign the replacement library and outer `Omnia.app`
  bundle after an in-place swap (`QUICKSTART.md`).

On Windows the worker opens the library by absolute path with `LOAD_WITH_ALTERED_SEARCH_PATH`
(`crates/omnia-ngspice-worker/src/ngspice.rs`), so the DLLs a replacement imports resolve from the
replacement's own directory before the worker's directory: a replacement built with a different
runtime version uses its own runtime DLLs, not the bundled ones.

The smoke test proves the override route on every candidate (section 5, step 6).

## 11. Reporting issues

Users report problems with the bug report form (`.github/ISSUE_TEMPLATE/bug_report.yml`) at
<https://github.com/Reid-Engineered/omnia/issues/new/choose>. It asks for the `omnia version`
output, how Omnia was installed, the operating system, GPU and display session, the engine and
analysis, reproduction steps, and the `.omnia` file where possible. `QUICKSTART.md` in every
archive points there.

## 12. Findings to route

- `examples/plugins/starter-bundle/assets/templates/rc-lowpass.omnia` opens and passes ERC, but
  `sim_run` fails on both engines with `sim_failed` / `invalid_analysis` (observed on 2026-12-08
  for `OP` and `AC`). That template is not shipped in release archives; the plugin roadmap's
  owner of that file should investigate. The shipped `examples/circuits/rc-lowpass.omnia` is a
  different, validated circuit.

## Log

Newest last.

- **2026-12-08 · plan written (`chore/v1-release-packaging`):** First version of this plan with
  the packaging scripts, smoke tests, release workflow, example circuits, archive-layout
  discovery and the bug report form. Verified on macOS only (developer platform; certifies
  nothing): a developer archive built, unpacked and passed every smoke-test step, including both
  engines and the replacement route. The Windows and Linux paths run first in `release.yml`.
- **2026-12-08 · owner decision and review fixes:** The owner made macOS a supported platform
  (`RQ1`, partly answered): the plan, `release.yml` (new `macos-latest` job), the packaging
  scripts, `build-ngspice.sh` wording, README and QUICKSTART now treat macOS as a release
  platform, with `RC12` for its remaining hygiene. Fixes from the independent review of PR #308:
  MinGW runtime licence texts resolved per DLL through `pacman -Qo` (the bundle fails without
  them) and checked per DLL by the Windows smoke test; workflow uploads held until the Rust crate
  notices exist (`RQ2`); fresh bundle directory per packaging run; Linux documented as
  Wayland-only; Windows replacement library loaded with `LOAD_WITH_ALTERED_SEARCH_PATH` and the
  smoke test run with every bundled DLL removed; bounded waits and a stderr log file in
  `release_smoke.py`; the bridge check uses `SK4`; workflow refs read from the environment;
  archive-safe links in README and the checksum file named correctly for each download source.
- **2026-12-08 · re-check fixes:** The macOS linked-library audit in `build-ngspice.sh` now fails
  closed (non-Mach-O input, empty `otool -L` listing or a failing `nm` is a failure; the Linux
  `nm` step likewise), verified with a text file, a fake DLL and a shell script. Windows MinGW
  licence validation moved into `scripts/check-mingw-licences.ps1`, run by the packager on every
  bundle (built or reused) and by the smoke test, and it checks the recorded licence file count.
  The worker refuses a library path it cannot make absolute on Windows. The Windows replacement
  test now swaps the worker-side runtime DLLs for invalid files, so it proves search precedence.
  `SK4` checks reject non-finite values. The README lead image uses a repository URL.
- **2026-12-08 · third review round:** The macOS audit now reads dependencies from the
  `LC_LOAD_DYLIB`-family load commands of `otool -l` and never from `LC_ID_DYLIB`, the
  libngspice self-name exception is gone from the allowlist, and a binary with no dependency
  load command fails (verified with a dylib linking an external `@rpath/libngspice.0.dylib` and
  with a stubbed ID-only listing). `check-mingw-licences.ps1` requires the licence directory to be
  `mingw-runtime-<package>` for the package on the same line. The Windows smoke test reports the
  DLL precedence check as skipped when a bundle ships no MinGW runtime DLLs.
- **2026-12-08 · fourth review round:** The macOS audit compares each dependency's complete
  install name (the `otool -l` `name` field without its `(offset N)` suffix), so a name with
  spaces such as `/usr/lib/libSystem.B.dylib extra` fails instead of being truncated to an
  allowlisted prefix. `check-mingw-licences.ps1` accepts only MSYS2 package-name characters and
  reads the licence directory it derives from the package with `-LiteralPath`, so a notice cannot
  point the check at another directory.
- **2026-12-08 · fifth review round:** The macOS audit fails any dependency name with a `.`,
  `..` or empty path component (a worker loading a library through `/usr/lib/../../…` had
  passed the worker allowlist). `scripts/test-build-ngspice-audit.sh` now builds fixtures for
  every case the reviews found (non-object file, external `@rpath/libngspice.0.dylib`, an install
  name with a space after an allowlisted prefix, a `..` path) plus two clean binaries, and the
  macOS release job runs it; against the previous audit it reports the `..` case as failing.
  `check-mingw-licences.ps1` uses `-LiteralPath` for every lookup, so a directory name such as
  `[candidate]` cannot hide runtime DLLs.
- **2026-12-08 · sixth review round:** No blocking findings. The macOS audit also fails a
  dependency name ending in `/` (an empty final component), with a `/System/Library` fixture in
  `scripts/test-build-ngspice-audit.sh` that the previous audit passed.
- **2026-12-09 · owner decisions (`RQ1`–`RQ6`), `THIRD_PARTY-RUST.txt`, `.msi`/`.dmg`, Intel macOS:**
  Recorded dated owner answers for all six open decisions (`RQ1`–`RQ6`) and updated `RC2` for
  today's `S4.4`/`HS4` sign-off (PR #310). Added `scripts/generate-rust-notices.py` (standard
  library Python 3 + `cargo metadata --locked`) to generate `THIRD_PARTY-RUST.txt` at
  package/release time covering all 630 third-party Rust crates across all four release targets
  (`x86_64-pc-windows-msvc`, `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`,
  `x86_64-apple-darwin`), verified by `--verify` in `ci.yml` and generated by
  `package-release.{sh,ps1}` and `release.yml` (rather than committing a ~1 MB generated file into
  git). Added `brand/omnia.icns` and `brand/omnia.ico` (rendered from
  `brand/omnia-app-icon.svg`), `RC12` macOS `libngspice.dylib` install name
  (`@loader_path/libngspice.dylib`) + `MACOSX_DEPLOYMENT_TARGET=13.0`, LaunchServices `-psn_*`
  handling in `crates/omnia-app/src/main.rs`, macOS `Omnia.app` + `.dmg` packaging and smoke
  testing (`scripts/package-release.sh`, `scripts/smoke-test-release.sh`), Windows `.msi`
  packaging with WiX Toolset v5 (`scripts/packaging/windows/Omnia.wxs`,
  `scripts/package-release.ps1`, `scripts/smoke-test-release.ps1` via `msiexec /a`), and the
  `macos-15-intel` (`x86_64`) job in `.github/workflows/release.yml`.
- **2026-12-14 · `U5.6` / `UH4` signed (`RC2` closed):** Owner signed off `UH4` on
  `docs/ui-report.md` (PR #336, Orion `460/460` PASS) and confirmed running and approving Windows
  `UB8` goldens; `RC2` marked done and `RC3` updated pending PNG baseline commit to `tests/golden/`.
- **2026-12-17 · `RC7` file compatibility evidence (`RQ5`, `chore/rc7-file-compat`):** Added
  `crates/omnia-doc/tests/rc7_file_compat.rs::rc7_opens_committed_v2_v3_v4_fixtures`, loading
  committed v2 `tests/golden/inverting-amp.ron`, v3 `tests/golden/sim/wien-oscillator-live.ron`
  and a committed v4 fixture `crates/omnia-doc/tests/fixtures/rc7_v4.omnia` (saved through
  `Doc::save` with document- and part-level `ext` metadata), asserting expected part/net counts,
  designators/labels and migration round-trips. Recorded the `RQ5` compatibility promise in
  `CHANGELOG.md` `[0.1.0]`; `RC7` set to Implemented (verify in CI).
- **2026-12-18 · `RC13` added (repository PII, Tailscale & secrets scrub):** Added pre-release
  checklist item `RC13` following a repository-wide PII audit to track scrubbing personal and
  potentially sensitive data (including Tailscale SSH/IP/daemon details, personal emails, host
  `machine-id`s, local home paths/usernames, personal hostnames, tar archive owner headers, and
  process CLI arguments), hardening measurement scripts against future capture, and adding a CI
  guard.
- **2026-12-18 · `RC4` Orion `SD12` bundle audit recorded (`PASS`):** Ran
  `cargo build --release --locked -p omnia-ngspice-worker` and
  `bash scripts/build-ngspice.sh --bundle` on Orion (`i5-7300U`, Arch Linux `7.2.7-arch1-1`,
  `rustc 1.98.1`, `GCC 16.2.1`) at clean `main` `98d108a4`. Both `libngspice.so` (`ngspice-47`,
  `8,505,528` B) and `omnia-ngspice-worker` (`878,392` B) passed strict `SD12`/`SINV11`
  linked-library audits and `MANIFEST.sha256` verification (`docs/measurements/RC4.md`,
  `docs/measurements/RC4/orion-2026-12-18/AUDIT.txt`). `RC4` remains open pending the final
  release-commit workflow run across Windows and macOS (`arm64` / `x86_64`).
- **2026-12-19 · `RC13` working-tree scrub, script hardening, and CI guard (`chore/rc13-pii-secrets-scrub`):**
  Scrubbed tracked text files and compressed archives (including repacking `.tar.gz` archives with
  deterministic `uid=0`, `gid=0`, `uname=""`, `gname=""`, `mtime=0`) across emails, Tailscale
  overlay IPs/SSH/daemon arguments, persistent host IDs (`machine-id`, battery/hardware serials,
  session sockets/xauth paths), personal hostnames (keeping the documented `Orion` codename),
  local OS usernames and home paths, and `ps` CLI arguments (including OAuth URLs and
  browser/agent/tunnel flags). Timing `.csv`, `order.txt`, `planned-order.txt`, and `status.txt`
  files are byte-identical; `preserved.txt` and `U2.8` `summary.txt` had only local OS
  username/home-path prefixes redacted with all hashes, numbers, and verdicts preserved. Hardened
  23 measurement shell scripts, 17 Python measurement scripts (`A4.5`, `E0.4`, `S0.4`, `S4.4`,
  `T1.6/traced/conditions.py`, `T2.7`, `T2.7-wire`, `T2.9`, `T3.4`, `T4.6`, `T5.4`, `T6.4`,
  `T7.3`, `T7.5`, `W2.5`, `W3.7`, `W4.5`), 3 Windows `.ps1` capture scripts, and macOS `bsdtar`
  branches in `scripts/build-ngspice.sh` / `scripts/package-release.sh` (`ps` `comm` only,
  `uname -srm`, `POWER_SUPPLY_SERIAL_NUMBER` filtered, deterministic zero-owner tar with
  `COPYFILE_DISABLE=1`). Added zero-dependency `scripts/check-pii-secrets.py` +
  `scripts/test_check_pii_secrets.py` (scanning text files, `.gz`/`.tar`/`.tar.gz`/`.tgz`/`.zip`,
  tar owner headers, `stat`/`ps` owner metadata, and unsafe `.sh`/`.py` captures without printing
  matched values) and wired both into `.github/workflows/ci.yml`. Git history rewrite
  (`git filter-repo`) and GitHub cache purge remain explicitly open for owner decision.
- **2026-12-24 · `RC13` archive, commit-metadata, and hook coverage (`chore/rc13-pii-guard-extend`):**
  Extended `scripts/check-pii-secrets.py` so CI and local hooks scan `.tar.xz`/`.txz` (and
  `.tar.bz2`/`.xz`/`.bz2`) member contents, member paths, and tar owner headers; require commit
  author/committer emails to be `users.noreply.github.com` or an allowlisted bot/forge address;
  scan commit messages while allowing existing bot `Co-Authored-By` trailers; and read an optional
  gitignored denylist (`scripts/pii-denylist.local`). Added `.githooks/pre-commit`,
  `.githooks/commit-msg`, and one-command install via `python3 scripts/install-git-hooks.py`.
  CI runs `python scripts/check-pii-secrets.py --ci` on the full PR commit range.
