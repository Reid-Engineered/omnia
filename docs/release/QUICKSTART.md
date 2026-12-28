# Omnia quick start

This package holds Omnia, a schematic capture and circuit simulation application, built for one
platform. `BUILD-INFO.txt` (`Omnia.app/Contents/Resources/BUILD-INFO.txt` in `Omnia.app`) names
the version, the source commit and target platform. The release plan (`docs/release-plan.md` in
the source repository) lists the supported platforms, known limitations and release checklist.

## Installing

- **Windows (`omnia-<ver>-windows-x86_64.msi` or `.zip`):** Run the `.msi` installer to install
  Omnia into `C:\Program Files\Omnia`, add a Start Menu shortcut, associate `.omnia` files and
  put `omnia` on `PATH` — or unpack the portable `.zip` archive anywhere you can run programs.
- **macOS (`omnia-<ver>-macos-arm64.dmg` for Apple silicon, `omnia-<ver>-macos-x86_64.dmg` for
  Intel, or `.tar.gz`):** Open the `.dmg` and drag `Omnia.app` to `Applications` (requires
  macOS 13.0 Ventura or later). The `omnia` CLI lives inside `Omnia.app/Contents/MacOS/omnia`
  (and in the portable `.tar.gz`).
- **Linux (`omnia-<ver>-linux-x86_64.tar.gz`):** Unpack the archive anywhere you can run
  programs and launch `./omnia-app` or `./omnia`.

## Check the download

Before installing, unpacking or removing macOS quarantine, verify the downloaded `.msi`, `.dmg`,
`.zip` or `.tar.gz` file against the release's combined `SHA256SUMS.txt` — or against the
package-specific `<package>.sha256` file from a workflow artifact — in the download folder:

```sh
# Combined release checksums (SHA256SUMS.txt) — select and verify one package:
# Linux:
pkg="omnia-<ver>-linux-x86_64.tar.gz"
line=$(awk -v p="$pkg" 'NF == 2 && $2 == p { print }' SHA256SUMS.txt)
[ -n "$line" ] && printf '%s\n' "$line" | sha256sum -c -

# macOS (.dmg or .tar.gz):
pkg="omnia-<ver>-macos-arm64.dmg"   # or omnia-<ver>-macos-x86_64.dmg / .tar.gz
line=$(awk -v p="$pkg" 'NF == 2 && $2 == p { print }' SHA256SUMS.txt)
[ -n "$line" ] && printf '%s\n' "$line" | shasum -a 256 -c -

# Single-package workflow artifact (.sha256):
sha256sum -c omnia-<ver>-linux-x86_64.tar.gz.sha256 # Linux
shasum -a 256 -c omnia-<ver>-macos-arm64.dmg.sha256 # macOS (or -x86_64.dmg / .tar.gz)
```

```powershell
# Windows PowerShell (.msi or .zip) against combined SHA256SUMS.txt: prints True on match
$pkg = "omnia-<ver>-windows-x86_64.msi"
$line = Get-Content SHA256SUMS.txt | Where-Object { ($_ -split '  ', 2)[1] -eq $pkg }
[bool]$line -and ((Get-FileHash -Algorithm SHA256 $pkg).Hash.ToLower() -eq ($line -split '  ', 2)[0])

# Or against a single-package workflow .sha256 file: prints True on match
$hash, $file = (Get-Content "$pkg.sha256").Trim() -split '  ', 2
($file -eq $pkg) -and ((Get-FileHash -Algorithm SHA256 $pkg).Hash.ToLower() -eq $hash)
```

After unpacking a portable archive or installing the Windows `.msi`, you can also verify every
installed file from the install or unpacked directory:

```sh
sha256sum -c SHA256SUMS.txt            # Linux (.tar.gz)
shasum -a 256 -c SHA256SUMS.txt        # macOS (.tar.gz)
```

```powershell
# Windows PowerShell (installed .msi or unpacked .zip): every line must print True
Get-Content SHA256SUMS.txt | ForEach-Object {
  $hash, $file = $_ -split '  ', 2
  (Get-FileHash -Algorithm SHA256 $file).Hash.ToLower() -eq $hash
}
```

For macOS `.dmg` installs (where `Omnia.app` has no top-level `SHA256SUMS.txt`), verify the app's
ad-hoc seal and bundled ngspice manifest after copying `Omnia.app` to `/Applications`:

```sh
codesign --verify --strict /Applications/Omnia.app
(cd /Applications/Omnia.app/Contents/Resources/ngspice && shasum -a 256 -c MANIFEST.sha256)
```

## What is in the package

| Path | What it is |
| --- | --- |
| `omnia-app` (`omnia-app.exe` / `Omnia.app`) | The desktop application |
| `omnia` (`omnia.exe` / `Omnia.app/Contents/MacOS/omnia`) | The command-line tool: agent and scripting access to the same document commands (`omnia help`) |
| `ngspice/` (`Omnia.app/Contents/Resources/ngspice/`) | The bundled ngspice engine: `omnia-ngspice-worker`, the replaceable `libngspice` shared library, its build audit, licences, and source with the Omnia patch |
| `examples/` (`Omnia.app/Contents/Resources/examples/`) | Example circuits (see `examples/README.md`) |
| `LICENSE`, `NOTICE`, `BRAND.md`, `THIRD_PARTY.md`, `THIRD_PARTY-RUST.txt` | Omnia's licence, attribution, brand policy, third-party assets and Rust crate licence notices |
| `SHA256SUMS.txt` | SHA-256 of every other file (archives and Windows `.msi` install) |

Keep the files together: `omnia-app` and `omnia` find the ngspice engine in `ngspice/` beside
them. Omnia keeps its preferences, recent files, window state and autosave recovery copies in
per-user folders (Windows `%APPDATA%\Omnia` and `%LOCALAPPDATA%\Omnia`; Linux and macOS
`$XDG_CONFIG_HOME/omnia` and `$XDG_STATE_HOME/omnia`, by default `~/.config/omnia` and
`~/.local/state/omnia`).

## Platform notes

- **macOS (Apple silicon and Intel, macOS 13.0+):** `0.1.0` builds are ad-hoc signed rather than
  Developer ID signed or notarised, so Gatekeeper refuses to open a downloaded `Omnia.app` until
  you clear the download quarantine after checking the download's SHA-256:
  `xattr -dr com.apple.quarantine /Applications/Omnia.app` (or on the unpacked `.tar.gz` directory).
- **Linux:** the application opens its window through Wayland (an X11-only session is not
  supported in v1) and renders with Vulkan, so a working Vulkan driver is required.
- **Windows:** `0.1.0` builds are unsigned, so Windows SmartScreen may show an unknown-publisher
  prompt when running the `.msi` installer or `omnia-app.exe`.

## First run

1. Start `omnia-app` (Windows: `omnia-app.exe`; macOS `.dmg`: `/Applications/Omnia.app` or
   `/Applications/Omnia.app/Contents/MacOS/omnia-app`). On the first start the first-boot screen
   offers a simulator choice and runs a short self-test on each engine.
2. Open an example (`./omnia-app examples/rc-lowpass.omnia` from an unpacked archive or Windows
   install, or `/Applications/Omnia.app/Contents/MacOS/omnia-app
   /Applications/Omnia.app/Contents/Resources/examples/rc-lowpass.omnia` from a macOS `.dmg`
   install), or use the application's file actions.
3. Pick an analysis in the toolbar (`DC OP`, `Transient`, `AC Sweep` or `DC Sweep`) and press
   `Run`. Results appear in the Results dock; place the Oscilloscope, Multimeter or Bode Plotter
   from the instruments strip to see them on an instrument.
4. Edit, save and reopen your own circuit as an `.omnia` file.

The two engines are `ngspice` (the default) and `RIS-C` (a preview engine written in Rust). The
simulator preference chooses between them.

## Command line

From an unpacked portable archive on Linux or macOS:

```sh
./omnia version
./omnia help
printf '%s\n' \
  '{"id":1,"op":"open","params":{"path":"rc-lowpass.omnia"}}' \
  '{"id":2,"op":"sim_erc","params":{"doc_id":"d1"}}' \
  | ./omnia serve --root examples
```

From a Windows PowerShell prompt in the install or unpacked directory (`C:\Program Files\Omnia`
for `.msi` installs):

```powershell
.\omnia.exe version
.\omnia.exe help
@(
  '{"id":1,"op":"open","params":{"path":"rc-lowpass.omnia"}}'
  '{"id":2,"op":"sim_erc","params":{"doc_id":"d1"}}'
) | .\omnia.exe serve --root examples
```

From a macOS `.dmg` install in `/Applications/Omnia.app`:

```sh
/Applications/Omnia.app/Contents/MacOS/omnia version
/Applications/Omnia.app/Contents/MacOS/omnia help
printf '%s\n' \
  '{"id":1,"op":"open","params":{"path":"rc-lowpass.omnia"}}' \
  '{"id":2,"op":"sim_erc","params":{"doc_id":"d1"}}' \
  | /Applications/Omnia.app/Contents/MacOS/omnia serve \
      --root /Applications/Omnia.app/Contents/Resources/examples
```

## Replacing libngspice

`libngspice` is a replaceable shared library under the LGPL v2.1, section 6. Read
`ngspice/REPLACING-LIBNGSPICE.txt` (`Omnia.app/Contents/Resources/ngspice/REPLACING-LIBNGSPICE.txt`
in `Omnia.app`).

- **Portable archives (`.zip` / `.tar.gz`) and Windows `.msi` installs:** replace the library in
  `ngspice/` with your own build, or point the `OMNIA_NGSPICE_LIB` environment variable at it.
- **macOS `Omnia.app` (`.dmg`):** point `OMNIA_NGSPICE_LIB` at your replacement library so the
  app bundle's code signature and `ngspice/MANIFEST.sha256` remain intact. Modifying
  `Omnia.app/Contents/Resources/ngspice/libngspice.dylib` in place invalidates the app's seal
  (and `ngspice/MANIFEST.sha256`); if you replace it in place, ad-hoc sign the replacement and
  re-sign the outer bundle before verifying:

  ```sh
  codesign --force --sign - /Applications/Omnia.app/Contents/Resources/ngspice/libngspice.dylib
  codesign --force --sign - /Applications/Omnia.app
  codesign --verify --strict /Applications/Omnia.app
  ```

`OMNIA_NGSPICE_WORKER` likewise overrides the worker program. Neither variable is needed for the
bundled engine.

## Reporting a problem

Open an issue with the bug report form at
<https://github.com/Reid-Engineered/omnia/issues/new/choose> and include the output of
`omnia version`, your operating system, GPU and display session, the engine (`ngspice` or
`RIS-C`), the analysis, and the steps or `.omnia` file that reproduce it.
