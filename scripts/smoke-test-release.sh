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

[ $# -eq 1 ] || die "usage: bash scripts/smoke-test-release.sh <archive.tar.gz>"
archive="$1"
[ -f "$archive" ] || die "archive not found: $archive"
archive="$(CDPATH='' cd -- "$(dirname -- "$archive")" && pwd)/$(basename -- "$archive")"
command -v python3 >/dev/null 2>&1 || die "python3 is required for the example simulation checks"

package_name="$(basename "$archive" .tar.gz)"
version="${package_name#omnia-}"
version="${version%%-*}"

work="$(mktemp -d "${TMPDIR:-/tmp}/omnia-release-smoke.XXXXXX")"
trap 'rm -rf "$work"' EXIT
echo "==> Unpacking $(basename "$archive") into $work"
tar -xzf "$archive" -C "$work"
pkg="$work/$package_name"
[ -d "$pkg" ] || die "archive does not contain top-level directory $package_name/"
cd "$pkg"

# 1. Checksums: SHA256SUMS.txt covers exactly the archive's files, and every hash matches.
sha256_check SHA256SUMS.txt || die "SHA256SUMS.txt does not verify"
listed="$(awk '{ sub(/^[0-9a-f]+  /, ""); print }' SHA256SUMS.txt | LC_ALL=C sort)"
present="$(find . -type f ! -name SHA256SUMS.txt | sed 's|^\./||' | LC_ALL=C sort)"
[ "$listed" = "$present" ] || die "SHA256SUMS.txt does not list exactly the files in the archive: $(diff <(printf '%s\n' "$listed") <(printf '%s\n' "$present") || true)"
(cd ngspice && sha256_check MANIFEST.sha256) || die "ngspice/MANIFEST.sha256 does not verify"
pass "SHA256SUMS.txt ($(wc -l < SHA256SUMS.txt | tr -d ' ') files) and ngspice/MANIFEST.sha256 verify"

# 2. Licence and source material.
for f in LICENSE NOTICE BRAND.md THIRD_PARTY.md README.md QUICKSTART.md BUILD-INFO.txt \
  ngspice/REPLACING-LIBNGSPICE.txt ngspice/AUDIT.txt ngspice/BUILD-INFO.txt \
  ngspice/licenses/ngspice-COPYING.txt ngspice/licenses/ngspice-numparam-readme.txt \
  ngspice/source/build-ngspice.sh; do
  [ -s "$f" ] || die "missing or empty: $f"
done
ls ngspice/source/ngspice-*.tar.gz >/dev/null 2>&1 || die "missing the unmodified ngspice source tarball in ngspice/source/"
grep -q "Apache License" LICENSE || die "LICENSE is not the Apache-2.0 text"
grep -q "LGPLv2.1 section 6" ngspice/REPLACING-LIBNGSPICE.txt || die "ngspice/REPLACING-LIBNGSPICE.txt lacks the LGPLv2.1 s.6 notice"
grep -q "ngspice" THIRD_PARTY.md || die "THIRD_PARTY.md has no ngspice entry"
if [ -f THIRD_PARTY-RUST.txt ]; then
  pass "licence, notice and source material present (including THIRD_PARTY-RUST.txt)"
else
  echo "WARN  THIRD_PARTY-RUST.txt is absent: Rust crate licence notices are an open release item (docs/release-plan.md)"
  pass "licence, notice and source material present"
fi

# 3. Version and help.
[ "$(./omnia version)" = "omnia $version" ] || die "omnia version printed '$(./omnia version)', expected 'omnia $version'"
[ "$(./omnia --version)" = "omnia $version" ] || die "omnia --version disagrees with omnia version"
./omnia help | grep -q "usage: omnia" || die "omnia help did not print the usage"
[ "$(./omnia-app --version)" = "omnia-app $version" ] || die "omnia-app --version printed '$(./omnia-app --version)', expected 'omnia-app $version'"
./omnia-app --help | grep -q "usage: omnia-app" || die "omnia-app --help did not print the usage"
pass "omnia and omnia-app report version $version"

# 4. Linked-library audit with the archive's own recipe script, plus SINV11 for the Omnia binaries.
lib="$(find ngspice -maxdepth 1 -type f -name 'libngspice*' | LC_ALL=C sort | awk 'NR == 1 { print }')"
[ -n "$lib" ] || die "no libngspice in ngspice/"
bash ngspice/source/build-ngspice.sh --audit "$lib" ngspice/omnia-ngspice-worker > "$work/audit.log" 2>&1 || {
  cat "$work/audit.log"
  die "build-ngspice.sh --audit failed on the packaged binaries (SD12/SINV11)"
}
pass "build-ngspice.sh --audit: $(grep -c '^PASS' "$work/audit.log") PASS lines for $(basename "$lib") and omnia-ngspice-worker"
for bin in omnia omnia-app; do
  case "$(uname -s)" in
    Linux) deps="$(readelf -d "$bin" | sed -nE 's/.*\(NEEDED\).*\[(.*)\].*/\1/p')" ;;
    Darwin) deps="$(otool -L "$bin" | tail -n +2 | awk '{ print $1 }')" ;;
    *) die "unsupported OS for the binary audit: $(uname -s)" ;;
  esac
  if printf '%s\n' "$deps" | grep -qi 'ngspice'; then
    die "$bin links libngspice directly (SINV11: only omnia-ngspice-worker loads it, at run time)"
  fi
  echo "      $bin dynamic dependencies: $(printf '%s ' $deps)"
done
pass "omnia and omnia-app do not link libngspice (SINV11)"

# 5. Example circuits on both engines, discovered with no environment variables.
python3 -I "$SCRIPT_DIR/release_smoke.py" --omnia "$pkg/omnia" --examples "$pkg/examples" --engines risc,ngspice \
  || die "example circuit checks failed (scripts/release_smoke.py)"
pass "example circuits validated on RIS-C and the bundled ngspice"

# 6. LGPLv2.1 s.6: a library outside the archive, named by OMNIA_NGSPICE_LIB, replaces the bundled one.
mkdir -p "$work/replacement"
mv "$lib" "$work/replacement/"
OMNIA_NGSPICE_LIB="$work/replacement/$(basename "$lib")" \
  python3 -I "$SCRIPT_DIR/release_smoke.py" --omnia "$pkg/omnia" --examples "$pkg/examples" --engines ngspice \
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
  ./omnia-app --frames 5 examples/wien-bridge-oscillator.omnia || die "omnia-app --frames 5 failed"
  pass "omnia-app --frames 5 opened examples/wien-bridge-oscillator.omnia and exited"
fi

echo "release smoke test passed: $(basename "$archive")"
