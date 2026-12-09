#!/usr/bin/env bash
# Clean-install smoke test of an Omnia release archive (docs/release-plan.md, ROADMAP.md stage 5;
# sim-plan.md SD12 / SINV11). Unpacks the archive into a fresh temporary directory with every
# OMNIA_NGSPICE_* / NGSPICE_LIB variable unset, so it sees only what a user who just downloaded
# the archive would have, and checks:
#
#   1. SHA256SUMS.txt verifies and lists exactly the files in the archive; the ngspice bundle's
#      own MANIFEST.sha256 verifies;
#   2. LICENSE, NOTICE, THIRD_PARTY.md, the LGPLv2.1 s.6 replacement notice, the ngspice licence
#      texts and the unmodified ngspice source tarball are present;
#   3. `omnia version|help` and `omnia-app --version|--help` run and report the archive version;
#   4. the archive's own copy of scripts/build-ngspice.sh --audit passes on libngspice and
#      omnia-ngspice-worker, and neither omnia nor omnia-app links libngspice (SINV11);
#   5. every example circuit opens with zero ERC diagnostics and simulates to its reference
#      value on RIS-C and on the bundled ngspice (scripts/release_smoke.py), found with no
#      environment variables;
#   6. LGPLv2.1 s.6 replacement: with the bundled library moved away, OMNIA_NGSPICE_LIB pointing
#      at a copy outside the archive still runs ngspice;
#   7. `omnia-app --frames 5` opens an example and exits, when a display is available and
#      OMNIA_HEADLESS_CI is unset (skipped and reported otherwise).
#
# Usage: bash scripts/smoke-test-release.sh <omnia-<ver>-<os>-<arch>.tar.gz>
# Needs: bash, tar, gzip, sha256sum or shasum, python3 (3.8+); on Linux readelf and ldd.
set -euo pipefail
unset CDPATH
unset OMNIA_NGSPICE_LIB OMNIA_NGSPICE_WORKER NGSPICE_LIB

SCRIPT_DIR="$(CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"

die() {
  echo "FAIL  $*" >&2
  exit 1
}

pass() {
  echo "PASS  $*"
}

sha256_check() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum -c --quiet "$1"
  else
    shasum -a 256 -c --quiet "$1"
  fi
}

[ $# -eq 1 ] || die "usage: bash scripts/smoke-test-release.sh <archive.tar.gz|disk-image.dmg>"
archive="$1"
[ -f "$archive" ] || die "package not found: $archive"
archive="$(CDPATH='' cd -- "$(dirname -- "$archive")" && pwd)/$(basename -- "$archive")"
command -v python3 >/dev/null 2>&1 || die "python3 is required for the example simulation checks"

is_dmg=0
case "$archive" in
  *.dmg)
    is_dmg=1
    package_name="$(basename "$archive" .dmg)"
    ;;
  *.tar.gz)
    package_name="$(basename "$archive" .tar.gz)"
    ;;
  *)
    die "unsupported package extension (expected .tar.gz or .dmg): $archive"
    ;;
esac
version="${package_name#omnia-}"
version="${version%%-*}"

work="$(mktemp -d "${TMPDIR:-/tmp}/omnia-release-smoke.XXXXXX")"
mount_dir=""
cleanup() {
  if [ -n "$mount_dir" ] && [ -d "$mount_dir" ]; then
    hdiutil detach "$mount_dir" -quiet >/dev/null 2>&1 || hdiutil detach "$mount_dir" -force -quiet >/dev/null 2>&1 || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT

if [ "$is_dmg" -eq 1 ]; then
  [ "$(uname -s)" = Darwin ] || die ".dmg smoke test requires macOS"
  mount_dir="$work/mnt"
  mkdir -p "$mount_dir"
  echo "==> Mounting $(basename "$archive") at $mount_dir"
  hdiutil attach -nobrowse -readonly -mountpoint "$mount_dir" "$archive" >/dev/null
  [ -d "$mount_dir/Omnia.app" ] || die "DMG does not contain Omnia.app"
  [ -L "$mount_dir/Applications" ] || die "DMG does not contain Applications symlink"
  [ "$(readlink "$mount_dir/Applications")" = "/Applications" ] || die "DMG Applications symlink does not target /Applications"
  plutil -lint "$mount_dir/Omnia.app/Contents/Info.plist" >/dev/null || die "Omnia.app Info.plist failed plutil -lint"
  [ -s "$mount_dir/Omnia.app/Contents/Resources/Omnia.icns" ] || die "Omnia.app is missing Contents/Resources/Omnia.icns"
  cp -R "$mount_dir/Omnia.app" "$work/Omnia.app"
  hdiutil detach "$mount_dir" -quiet >/dev/null
  mount_dir=""
  bin_root="$work/Omnia.app/Contents/MacOS"
  doc_root="$work/Omnia.app/Contents/Resources"
  examples_root="$work/Omnia.app/Contents/Resources/examples"
  ngspice_root="$doc_root/ngspice"
  codesign --verify --strict "$work/Omnia.app" || die "Omnia.app failed codesign --verify --strict"
  (cd "$ngspice_root" && sha256_check MANIFEST.sha256) || die "Omnia.app ngspice/MANIFEST.sha256 does not verify"
  pass "DMG mounts cleanly, Omnia.app structure/Info.plist/icon/signature valid, ngspice/MANIFEST.sha256 verifies"
else
  echo "==> Unpacking $(basename "$archive") into $work"
  tar -xzf "$archive" -C "$work"
  pkg="$work/$package_name"
  [ -d "$pkg" ] || die "archive does not contain top-level directory $package_name/"
  bin_root="$pkg"
  doc_root="$pkg"
  examples_root="$pkg/examples"
  ngspice_root="$pkg/ngspice"

  # 1. Checksums: SHA256SUMS.txt covers exactly the archive's files, and every hash matches.
  (
    cd "$pkg"
    sha256_check SHA256SUMS.txt || die "SHA256SUMS.txt does not verify"
    listed="$(awk '{ sub(/^[0-9a-f]+  /, ""); print }' SHA256SUMS.txt | LC_ALL=C sort)"
    present="$(find . -type f ! -name SHA256SUMS.txt | sed 's|^\./||' | LC_ALL=C sort)"
    [ "$listed" = "$present" ] || die "SHA256SUMS.txt does not list exactly the files in the archive: $(diff <(printf '%s\n' "$listed") <(printf '%s\n' "$present") || true)"
    (cd ngspice && sha256_check MANIFEST.sha256) || die "ngspice/MANIFEST.sha256 does not verify"
    pass "SHA256SUMS.txt ($(wc -l < SHA256SUMS.txt | tr -d ' ') files) and ngspice/MANIFEST.sha256 verify"
  )
fi

# 2. Licence and source material.
for f in LICENSE NOTICE BRAND.md THIRD_PARTY.md README.md QUICKSTART.md BUILD-INFO.txt; do
  [ -s "$doc_root/$f" ] || die "missing or empty: $doc_root/$f"
done
for f in REPLACING-LIBNGSPICE.txt AUDIT.txt BUILD-INFO.txt \
  licenses/ngspice-COPYING.txt licenses/ngspice-numparam-readme.txt \
  source/build-ngspice.sh; do
  [ -s "$ngspice_root/$f" ] || die "missing or empty: ngspice/$f"
done
ls "$ngspice_root"/source/ngspice-*.tar.gz >/dev/null 2>&1 || die "missing the unmodified ngspice source tarball in ngspice/source/"
grep -q "Apache License" "$doc_root/LICENSE" || die "LICENSE is not the Apache-2.0 text"
grep -q "LGPLv2.1 section 6" "$ngspice_root/REPLACING-LIBNGSPICE.txt" || die "ngspice/REPLACING-LIBNGSPICE.txt lacks the LGPLv2.1 s.6 notice"
grep -q "ngspice" "$doc_root/THIRD_PARTY.md" || die "THIRD_PARTY.md has no ngspice entry"
if [ -s "$doc_root/THIRD_PARTY-RUST.txt" ]; then
  pass "licence, notice and source material present (including THIRD_PARTY-RUST.txt)"
else
  echo "WARN  THIRD_PARTY-RUST.txt is absent: Rust crate licence notices are missing"
  pass "licence, notice and source material present"
fi

# 3. Version and help.
[ "$("$bin_root/omnia" version)" = "omnia $version" ] || die "omnia version printed '$("$bin_root/omnia" version)', expected 'omnia $version'"
[ "$("$bin_root/omnia" --version)" = "omnia $version" ] || die "omnia --version disagrees with omnia version"
"$bin_root/omnia" help | grep -q "usage: omnia" || die "omnia help did not print the usage"
[ "$("$bin_root/omnia-app" --version)" = "omnia-app $version" ] || die "omnia-app --version printed '$("$bin_root/omnia-app" --version)', expected 'omnia-app $version'"
"$bin_root/omnia-app" --help | grep -q "usage: omnia-app" || die "omnia-app --help did not print the usage"
pass "omnia and omnia-app report version $version"

# 4. Linked-library audit with the archive's own recipe script, plus SINV11 for the Omnia binaries.
lib="$(find "$ngspice_root" -maxdepth 1 -type f -name 'libngspice*' | LC_ALL=C sort | awk 'NR == 1 { print }')"
[ -n "$lib" ] || die "no libngspice in $ngspice_root"
bash "$ngspice_root/source/build-ngspice.sh" --audit "$lib" "$ngspice_root/omnia-ngspice-worker" > "$work/audit.log" 2>&1 || {
  cat "$work/audit.log"
  die "build-ngspice.sh --audit failed on the packaged binaries (SD12/SINV11)"
}
pass "build-ngspice.sh --audit: $(grep -c '^PASS' "$work/audit.log") PASS lines for $(basename "$lib") and omnia-ngspice-worker"
if [ "$(uname -s)" = Darwin ]; then
  dylib_id="$(otool -D "$lib" | tail -n +2 | awk 'NR == 1 { print $1 }')"
  [ "$dylib_id" = "@loader_path/libngspice.dylib" ] || die "macOS libngspice.dylib install name is '$dylib_id', expected '@loader_path/libngspice.dylib' (RC12)"
  pass "macOS libngspice.dylib install name is @loader_path/libngspice.dylib (RC12)"
fi
for bin_name in omnia omnia-app; do
  bin="$bin_root/$bin_name"
  case "$(uname -s)" in
    Linux) deps="$(readelf -d "$bin" | sed -nE 's/.*\(NEEDED\).*\[(.*)\].*/\1/p')" ;;
    Darwin) deps="$(otool -L "$bin" | tail -n +2 | awk '{ print $1 }')" ;;
    *) die "unsupported OS for the binary audit: $(uname -s)" ;;
  esac
  if printf '%s\n' "$deps" | grep -qi 'ngspice'; then
    die "$bin_name links libngspice directly (SINV11: only omnia-ngspice-worker loads it, at run time)"
  fi
  echo "      $bin_name dynamic dependencies: $(printf '%s ' $deps)"
done
pass "omnia and omnia-app do not link libngspice (SINV11)"

# 5. Example circuits on both engines, discovered with no environment variables.
python3 -I "$SCRIPT_DIR/release_smoke.py" --omnia "$bin_root/omnia" --examples "$examples_root" --engines risc,ngspice \
  || die "example circuit checks failed (scripts/release_smoke.py)"
pass "example circuits validated on RIS-C and the bundled ngspice"

# 6. LGPLv2.1 s.6: a library outside the package, named by OMNIA_NGSPICE_LIB, replaces the bundled one.
mkdir -p "$work/replacement"
mv "$lib" "$work/replacement/"
OMNIA_NGSPICE_LIB="$work/replacement/$(basename "$lib")" \
  python3 -I "$SCRIPT_DIR/release_smoke.py" --omnia "$bin_root/omnia" --examples "$examples_root" --engines ngspice \
  > "$work/replace.log" 2>&1 || {
  cat "$work/replace.log"
  mv "$work/replacement/$(basename "$lib")" "$lib"
  die "ngspice did not run with OMNIA_NGSPICE_LIB pointing at a replacement library"
}
mv "$work/replacement/$(basename "$lib")" "$lib"
pass "OMNIA_NGSPICE_LIB replacement library used with the bundled one removed (LGPLv2.1 s.6)"

# 7. Desktop application launch (bounded by --frames).
display=0
if [ "$(uname -s)" = Darwin ] || [ -n "${WAYLAND_DISPLAY:-}" ] || [ -n "${DISPLAY:-}" ]; then
  display=1
fi
if [ -n "${OMNIA_HEADLESS_CI:-}" ] || [ "$display" -eq 0 ]; then
  echo "SKIP  omnia-app --frames 5: no display session (OMNIA_HEADLESS_CI set or no DISPLAY/WAYLAND_DISPLAY); --version/--help and the binary audit ran instead"
else
  "$bin_root/omnia-app" --frames 5 "$examples_root/wien-bridge-oscillator.omnia" || die "omnia-app --frames 5 failed"
  pass "omnia-app --frames 5 opened examples/wien-bridge-oscillator.omnia and exited"
fi

echo "release smoke test passed: $(basename "$archive")"
