# RC4 — `SD12` ngspice Bundle & Linked-Library Audit on Orion

**Status: Orion Linux `x86_64` bundle audit PASS (`2026-12-18`, clean `main` `98d108a4`).**
`RC4` in [`docs/release-plan.md`](../release-plan.md) remains open until the final release-commit
workflow run confirms `PASS` across Windows and macOS (`arm64` and `x86_64`) as well.

Ids: `RC4`, `SD12`, `SINV11`, `S4.2`, `HS2`.

## 1. Machine, conditions, and provenance

- **Machine & CPU:** Orion laptop (`DMI 20HES0Y906`), Intel(R) Core(TM) i5-7300U CPU @ `2.60 GHz`
  (2 cores / 4 threads).
- **GPU:** Intel HD Graphics 620 (Mesa ANV Vulkan; unused by headless build/audit).
- **Memory:** `7.5 GiB` RAM, `4.0 GiB` swap.
- **OS:** Arch Linux (`Linux 7.2.7-arch1-1 x86_64`).
- **Display / resolution / scale / refresh:** Native `eDP-1` `1920x1080 @ 60.01 Hz`, scale `1.0`
  (`100%`), DPMS On (unused by headless build/audit).
- **Power & governor:** AC Mains online, `performance` governor on `cpu0`–`cpu3`.
- **Toolchains:** Pinned `rustc 1.98.1 (48a229cea 2026-09-01)` / `cargo 1.98.1 (797e8a9bc 2026-08-05)`
  and `cc (GCC) 16.2.1 20260810`.
- **Commit:** clean `main` `98d108a4d12775b975802aa2b8e6e655b853593e` (started over SSH with owner
  permission).
- **Command:**
  ```sh
  cargo build --release --locked -p omnia-ngspice-worker
  bash scripts/build-ngspice.sh --bundle <out-dir>
  ```

## 2. Audit verdict (`PASS`)

Evidence retained in [`docs/measurements/RC4/orion-2026-12-18/`](RC4/orion-2026-12-18/):
[`AUDIT.txt`](RC4/orion-2026-12-18/AUDIT.txt),
[`BUILD-INFO.txt`](RC4/orion-2026-12-18/BUILD-INFO.txt), and
[`MANIFEST.sha256`](RC4/orion-2026-12-18/MANIFEST.sha256).

| Artifact | Size | SHA-256 | `SD12` / `SINV11` Audit |
| --- | ---: | --- | --- |
| `libngspice.so` (`ngspice-47`, stamp `040129499020...`) | `8,505,528` B | `ec6df64d5c061bc7116db1b59d254b86c0e76427154cca78f0505bb572132de8` | **PASS** (`libm.so.6`, `libstdc++.so.6`, `libgcc_s.so.1`, `libc.so.6`, `ld-linux-x86-64.so.2`, `linux-vdso.so.1`) |
| `omnia-ngspice-worker` | `878,392` B | `f3dc733b4c11254a094b9a12be0e835b68a66b92c2e14c1b26b2df6e55c8a80d` | **PASS** (`libgcc_s.so.1`, `libc.so.6`, `ld-linux-x86-64.so.2`, `linux-vdso.so.1`) |
| `omnia-ngspice-47-linux-x86_64.tar.gz` | — | `0cbf5013dc8f4079424e02ce75499b7665b9700d7f39cac26fcc12643051c74e` | `MANIFEST.sha256` verified (`12/12` files) |

- Upstream `ngspice-47.tar.gz` SHA-256 matched pinned `894e649651f1838a14095e5a5439e7d3aa63e87ede14d283173fda4fcdef675f`.
- `src/xspice/icm` (GPLv2+ `table.cm` codemodel) skipped; zero GPL/LGPL optional libraries (`KLU`, `FFTW`, `readline`, `editline`, `OpenMP`, `libsndfile`, `libsamplerate`, `Tcl`, `X11`) linked or present in dynamic symbols.
