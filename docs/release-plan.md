# Omnia v1 release plan

This plan is the "planning needed" item of [ROADMAP.md](../ROADMAP.md) stage 5 (*Prepare and
validate a release*): the release checklist, the platform matrix, packaging, versioning and
compatibility, licence obligations, known limitations, clean-install verification and issue
reporting. Ids in this file use the `R` prefix (`RQ` open questions, `RC` checklist items); they
are not used anywhere else in the repository.

Stage 5 is **not complete**. It is complete only when every `RC` item below holds with linked
evidence, and the open owner decisions (`RQ1`–`RQ6`) have dated answers. Until then this plan
records proposed defaults, marked as proposals, and the tooling builds release *candidates*.

Sources this plan relies on: `sim-plan.md` `SD12` and `SINV11` (bundled ngspice licensing and
build hygiene), `sim-roadmap.md` `S4.2` and `HS2` (bundle packaging, signed 2026-12-08 with
follow-ups), `docs/measurements/S3.6.md` (instrument limitations and the waived Windows golden
baselines), `ui-plan.md` `UQ3`, `UQ5`, `UD8`, `UD9` (file experience and recovery defaults) and
AGENTS.md (hard rules, machines).

## 1. Open owner decisions

Hard rule 4 of AGENTS.md applies: these are the owner's to answer. The proposals below are what
the packaging scripts and workflow currently do; they are not decisions. Each answer is recorded
here with its date, and ROADMAP.md's "Decisions still open" is updated to match.

| Id | Question | Proposal (not decided) | Blocks |
| --- | --- | --- | --- |
| `RQ1` | Which operating systems and versions are supported at launch? (ROADMAP.md "Decisions still open") | Windows x86_64 and Linux x86_64 as release targets, matching the `SD12` bundle targets. Minimum versions to be set by the owner: Windows 10 or 11 x64; on Linux, the glibc baseline of the build image (`ubuntu-latest` today) with Wayland or X11 and a Vulkan driver. macOS stays a developer/source platform. | `RC1`, `RC9`, `RC10` |
| `RQ2` | Who provides the licence notices of the Rust crates compiled into `omnia-app`, `omnia` and `omnia-ngspice-worker` (MIT, BSD and Apache-2.0 require them on binary redistribution), and with which tool? (`HS2` follow-up 5, `sim-roadmap.md` 2026-12-07 `S4.2` log) | A generated `THIRD_PARTY-RUST.txt` passed to the packaging scripts with `--rust-notices` / `-RustNotices`. The generator is a new tool and needs its licence logged before it is added (AGENTS.md "Dependencies"). | `RC6`; tagged builds stop at this gate |
| `RQ3` | Are the binaries code-signed, and are the archives signed? | No signing for v1 candidates: archives carry SHA-256 checksums only, and Windows shows an unknown-publisher prompt. | `RC11` |
| `RQ4` | How is Omnia distributed and updated? | `.zip` / `.tar.gz` archives attached to a GitHub release that the owner publishes by hand from the workflow's draft. No installer, package-manager entry or automatic update in v1. | `RC11` |
| `RQ5` | What versioning and file-compatibility promise does v1 make? (`UD9` defers any file compatibility promise to stage 5; ROADMAP.md "Decisions still open") | Semantic versioning of the workspace version (`0.x` until the owner calls a release `1.0`). Files: a release opens every `.omnia` file saved by an earlier release; the loader today reads document format versions 2, 3 and 4 and refuses others with a typed error. A format version change is called out in the release notes. | `RC7`, `RC11` |
| `RQ6` | Who owns each checklist item on each platform? | Owner: decisions, desktop clean-install runs, the Orion and Windows desktop sessions, publishing. Agents: scripts, workflow, documentation and evidence write-ups. CI: archive builds and headless smoke tests. | Every `RC` item |

## 2. Platform matrix

| Platform | Status for v1 | Archive | Bundled ngspice | Verified by |
| --- | --- | --- | --- | --- |
| Windows x86_64 (MSVC build, MSYS2 UCRT64 `libngspice-0.dll`) | Proposed release target (`RQ1`) | `omnia-<ver>-windows-x86_64.zip` | `SD12` bundle with exempt MinGW runtime DLLs | Release workflow on `windows-latest` (headless); owner desktop clean install (`RC9`) |
| Linux x86_64 (glibc, Wayland or X11, Vulkan) | Proposed release target (`RQ1`) | `omnia-<ver>-linux-x86_64.tar.gz` | `SD12` bundle, `libngspice.so` | Release workflow on `ubuntu-latest` (headless); Orion desktop clean install (`RC9`) |
| macOS (Apple silicon) | Developer/source platform, not a release target (`SD12`) | `package-release.sh` builds an unsigned developer archive | Developer build only, not `SD12`-audited for release | Local developer runs; certifies nothing |

Performance budgets are certified only on the Orion reference machine (AGENTS.md hard rule 3);
a platform's presence in this matrix says nothing about budgets.

## 3. Archive layout and runtime discovery

`scripts/package-release.sh` (Linux, macOS developer builds) and `scripts/package-release.ps1`
(Windows) build the same layout:

```
omnia-<version>-<os>-<arch>/
  omnia-app[.exe]            desktop application
  omnia[.exe]                command-line tool (`omnia help`, `omnia version`)
  ngspice/                   the unmodified SD12 bundle from build-ngspice.{sh,ps1} --bundle:
    omnia-ngspice-worker[.exe], libngspice.so | libngspice-0.dll (+ exempt MinGW runtime DLLs),
    AUDIT.txt, BUILD-INFO.txt, MANIFEST.sha256, REPLACING-LIBNGSPICE.txt,
    licenses/, source/ngspice-47.tar.gz, source/build-ngspice.{sh,ps1}
  examples/                  examples/circuits/*.omnia and its README
  README.md, QUICKSTART.md, LICENSE, NOTICE, BRAND.md, THIRD_PARTY.md, BUILD-INFO.txt
  THIRD_PARTY-RUST.txt       only when RQ2 is answered and the file is supplied
  SHA256SUMS.txt             SHA-256 of every other file
```

The `ngspice/` directory is the audited `S4.2` bundle copied unchanged, so its own
`MANIFEST.sha256` still verifies inside the archive and `REPLACING-LIBNGSPICE.txt` stays true.

`omnia-sim-ngspice` (`crates/omnia-sim-ngspice/src/engine.rs`) resolves the engine in this order,
so an unpacked archive runs both engines with no environment variables:

1. **Worker:** an explicit path from the caller; else `OMNIA_NGSPICE_WORKER` when it names a
   file; else `omnia-ngspice-worker` beside the running executable; else in its `ngspice/`
   subdirectory (`RELEASE_BUNDLE_SUBDIR`); else in the executable's parent directory (the Cargo
   test layout).
2. **Library:** an explicit path; else `OMNIA_NGSPICE_LIB`, then `NGSPICE_LIB`, when they name a
   file; else `libngspice` beside the worker; else beside the executable.

An override that names no file is skipped, and discovery continues with the bundled files. The
`discovery_tests` unit tests in that file cover the archive layout, co-located files, the
overrides, the fallback and the explicit paths.

## 4. Building release candidates

| Where | Command | Result |
| --- | --- | --- |
| Linux | `bash scripts/package-release.sh --out dist --smoke-test` | Builds the three binaries, the `SD12` bundle, the archive and its `.sha256`, then runs the smoke test |
| Windows | `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package-release.ps1 -OutDir dist -MsysRoot C:\msys64 -SmokeTest` | Same, with MSYS2 UCRT64 for libngspice |
| GitHub Actions | `.github/workflows/release.yml`, run by hand (`workflow_dispatch`) or by pushing a `v*` tag | Both archives as workflow artifacts; on a tag, a **draft** release after the tag/version and `RQ2` notices checks |

`--no-build` / `-NoBuild` reuses existing release binaries; `--ngspice-bundle` / `-NgspiceBundle`
reuses an existing bundle directory. `--require-rust-notices` / `-RequireRustNotices` fails when
no notices file is supplied; the workflow sets it for tags.

Reproducibility: the inputs are pinned (Rust toolchain, `Cargo.lock` with `--locked`, the
checksum-pinned ngspice tarball and flags), archive entries are ordered by path and stamped with
the commit time, and owners and permissions are normalised. Bit-for-bit identical archives across
hosts are **not** claimed: the Rust binaries embed build paths, and macOS `bsdtar` cannot sort.

## 5. Smoke test

`scripts/smoke-test-release.sh <archive>` and `scripts/smoke-test-release.ps1 -Archive <zip>`
unpack into a fresh temporary directory with `OMNIA_NGSPICE_LIB`, `OMNIA_NGSPICE_WORKER` and
`NGSPICE_LIB` unset and check, failing on the first problem:

1. `SHA256SUMS.txt` verifies and lists exactly the archive's files; `ngspice/MANIFEST.sha256`
   verifies.
2. `LICENSE` (Apache-2.0), `NOTICE`, `BRAND.md`, `THIRD_PARTY.md` (with its ngspice entry), the
   LGPLv2.1 §6 notice, the ngspice licence texts, the unmodified source tarball and, on Windows,
   the MinGW runtime licence notice without a missing-licence warning are present.
3. `omnia version`, `omnia help`, `omnia-app --version` and `omnia-app --help` run and report the
   archive's version.
4. The archive's own `ngspice/source/build-ngspice.{sh,ps1}` audit (`--audit` / `-Audit`) passes
   on `libngspice` and `omnia-ngspice-worker`, and neither `omnia` nor `omnia-app` links
   `libngspice` (`SINV11`); their dynamic dependencies are printed for the record.
5. `scripts/release_smoke.py` opens every example, requires zero ERC diagnostics, and runs each
   on `RIS-C` and the bundled `ngspice` against the values in section 7, plus engine parity.
6. LGPLv2.1 §6: with the bundled library moved out of the archive, `OMNIA_NGSPICE_LIB` pointing at
   the moved copy runs `ngspice` again.
7. `omnia-app --frames 5 examples/wien-bridge-oscillator.omnia` opens and exits, unless
   `OMNIA_HEADLESS_CI` is set or (Linux) there is no display; the skip is printed.

Hosted runners have no desktop or GPU, so step 7 runs only in the manual clean install (`RC9`).

## 6. Release checklist

Each item names its owner (proposed in `RQ6`) and the evidence that closes it. Record evidence
under `docs/measurements/` or in the release pull request, and link it here when the item closes.

| Id | Item | Owner | Done when |
| --- | --- | --- | --- |
| `RC1` | Supported platforms decided | Owner | `RQ1` answered with a date; ROADMAP.md "Decisions still open" updated |
| `RC2` | Required gates accepted | Owner (Orion, Windows desktop) | Every gate the owner names as release-blocking is accepted in its roadmap. As of 2026-12-08 these are open: `S4.4` / `HS4` (needs-human, Orion campaign in progress), `U1.10` (needs-human), `U3.8` and `U4.7` (needs-human after Orion FAIL results), `U5.5` (needs-human) and `U5.6` / `UH4` (todo) |
| `RC3` | Windows golden baselines captured | Owner (Windows desktop) | The `S3.6` desktop baselines waived on 2026-12-08 to pre-release (PR #299, `docs/measurements/S3.6.md`) are captured and committed |
| `RC4` | `SD12` bundles executed on the release platforms | Owner / CI | `HS2` follow-ups 1 and 2: `build-ngspice.sh --bundle` on Orion (or another Linux host) and `build-ngspice.ps1 -BundleDir` on Windows show `PASS` in `AUDIT.txt`; the release workflow's bundle steps do this on hosted runners, and the Orion run is recorded separately |
| `RC5` | Release workflow green | Agent / CI | A `workflow_dispatch` run of `release.yml` on the release commit passes both jobs; artifacts and logs linked |
| `RC6` | Licences complete | Owner decides (`RQ2`), agent implements | `THIRD_PARTY-RUST.txt` (or the owner's chosen form) ships in both archives; `THIRD_PARTY.md`, `LICENSE`, `NOTICE`, `BRAND.md` and the ngspice/MinGW material reviewed against the archive contents; `cargo deny check` green |
| `RC7` | File compatibility checked | Agent, owner approves `RQ5` | Files saved by the previous release (and the committed v2, v3 and v4 fixtures) open in the candidate; the promise chosen in `RQ5` is written into the release notes |
| `RC8` | Reference circuits validated | CI | `crates/omnia-cli/tests/release_examples.rs` and the simulation gates pass in `ci.yml` with `OMNIA_NGSPICE_REQUIRED=1`; the smoke test passes on both archives |
| `RC9` | Clean install on each platform | Owner | Section 8 completed on a Windows desktop and on a Linux desktop (Orion), from the workflow's archives, with notes recorded |
| `RC10` | Documentation matches the archives | Agent | README.md, QUICKSTART.md, this plan's limitations (section 9) and the examples README describe what the candidate does |
| `RC11` | Version, tag and publication | Owner | Version set in `Cargo.toml` (`RQ5`), tag `v<version>` pushed, draft release reviewed (archives, `SHA256SUMS.txt`, notes, `RQ3`/`RQ4` choices) and published by the owner |

## 7. Reference circuits

`examples/circuits/` holds the curated examples. Each is checked on every pull request by
`crates/omnia-cli/tests/release_examples.rs` (byte-identical to its validated source; opens; zero
ERC diagnostics; simulates on `RIS-C` and, when available, `ngspice`) and against the packaged
binaries by `scripts/release_smoke.py`. The tolerances are those of the tests that validated the
circuits; none is looser.

| Example | Source | Analysis | Check |
| --- | --- | --- | --- |
| `resistor-bridge.omnia` | `STC-lin-01` (`crates/omnia-app/src/sim/selftest.rs`) | `OP` | `vdiv` = 20/3 V within 1 mV |
| `rc-lowpass.omnia` | `Catalog::builtin()` builder of the `S4.1` RC filter (1 kΩ, 159.15494309 nF) | `AC`, 40 points/decade, 10 Hz–100 kHz | −3 dB bandwidth 1 kHz within 0.5%; engine parity within 0.5% |
| `wien-bridge-oscillator.omnia` | `tests/golden/sim/wien-oscillator-live.ron` (`STC-wien-01`) | `TRAN` 20 µs to 40 ms, `uic` | Frequency after 20 ms within 0.5% of the loaded target (719.84 Hz); engine parity within 0.5% |

Measured on macOS (developer build; certifies nothing): bridge 6.66667 V on both engines; RC
1000.1 Hz on both; Wien 719.235 Hz (`RIS-C`) and 718.81 Hz (`ngspice`), parity 0.059%.

## 8. Clean-install verification (manual, `RC9`)

Run on a machine, or a fresh user account, that has never had Omnia, a Rust toolchain or ngspice
installed, at the desktop, with other applications closed.

1. Download the archive and its `.sha256` from the workflow run or the draft release. Check the
   archive's hash, unpack it to a path with a space in it, and verify `SHA256SUMS.txt` as
   `QUICKSTART.md` shows.
2. Confirm no `OMNIA_NGSPICE_*` or `NGSPICE_LIB` variable is set.
3. Run `omnia version` and `omnia-app --version`; they print the release version.
4. Start `omnia-app`. The first-boot screen appears; both engine self-tests report passing.
5. Open each example from `examples/`, run its analysis (section 7) on `ngspice` and on `RIS-C`,
   and look at the Results dock and the instrument (Oscilloscope on the Wien example; place a
   Multimeter and a Bode Plotter on the others).
6. Build a small circuit from scratch, save it, quit, reopen it, and simulate it.
7. Make an edit, end the process from the task manager or `kill -9`, restart, and accept the
   recovery copy (`UD9`).
8. Run the repository's `scripts/smoke-test-release.{sh,ps1}` on the same archive at the desktop
   (step 7 of section 5 runs here).
9. Delete the unpacked directory and the per-user folders `QUICKSTART.md` names, then look for
   any other file or folder named Omnia in the user profile and record it (the agent-connection
   socket lives in the session runtime directory and goes away at logout).

Record the OS version, GPU and driver, display session and scale factor, and the result of each
step.

## 9. Known v1 limitations

- **Multimeter current and resistance modes.** `XMM1` populates `DC V` and `AC V`; `DC I`,
  `AC I` and `R` stay empty until the `SD10` `V = 0` branch-current lowering lands
  (`docs/measurements/S3.6.md`).
- **Windows golden baselines** for the live simulation workspace were waived to pre-release
  (`RC3`).
- **No macOS release.** macOS builds are for development; the macOS libngspice is not an `SD12`
  release build.
- **Unsigned, archive-only distribution** pending `RQ3` and `RQ4`: no installer, no automatic
  updates, and Windows shows an unknown-publisher prompt.
- **No file compatibility promise** until `RQ5` is answered (`UD9`).
- **Rust crate licence notices** are not yet in the archives (`RQ2`); candidates without them are
  not final releases, and `BUILD-INFO.txt` says so.
- **`RIS-C` is a preview engine**; `ngspice` is the default (`SQ6`).
- **Linux needs a working Vulkan driver** and a Wayland or X11 session; hosted CI cannot launch
  the application, so launch is verified by hand (`RC9`).
- **An `OMNIA_NGSPICE_LIB` or `OMNIA_NGSPICE_WORKER` value that names no file is ignored** and the
  bundled file is used; check the path when replacing the library.

## 10. Replacing libngspice (LGPLv2.1 §6)

`libngspice` contains ngspice's `src/frontend/numparam`, licensed LGPL v2 or later (`SD12`).
Omnia's executables contain no LGPL code; `omnia-ngspice-worker` loads the library at run time
(`SINV11`). Each archive carries what a user needs to exercise that right:

- the exact, unmodified upstream source (`ngspice/source/ngspice-47.tar.gz`, SHA-256 in
  `ngspice/BUILD-INFO.txt`) and the build recipe (`ngspice/source/build-ngspice.{sh,ps1}`);
- `ngspice/REPLACING-LIBNGSPICE.txt` with the steps: replace the library file in `ngspice/` with
  a build of the same name (on Windows keeping the runtime DLLs it imports beside it), or set
  `OMNIA_NGSPICE_LIB` to the replacement. No Omnia program is relinked.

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
