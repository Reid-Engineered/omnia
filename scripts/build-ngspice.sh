#!/usr/bin/env bash
# Checksum-pinned SD12 libngspice build, linked-library audit and release-bundle packaging for
# Linux and macOS (both release platforms; macOS added by the owner on 2026-12-08, docs/release-plan.md).
# See sim-plan.md SD12, SINV11, SQ9 and sim-roadmap.md S1.6 / S4.2; the verified configure flags
# come from docs/measurements/S0.3.md.
#
# Usage:
#   bash scripts/build-ngspice.sh [--out <dir>] [--work-dir <dir>]
#   bash scripts/build-ngspice.sh --bundle <dir> [--worker <path>] [--out <dir>] [--work-dir <dir>]
#   bash scripts/build-ngspice.sh --audit <file>...
#
# Build mode (default, what CI and the S2.3 harness call) outputs:
#   <out>/libngspice.so     (Linux) or <out>/libngspice.dylib (macOS)
#   <out>/libngspice.sha256
#   <out>/audit.txt
#   <out>/build.stamp
#
# --bundle <dir> additionally assembles the SD12 release bundle (S4.2) in
# <dir>/omnia-ngspice-<ver>-<os>-<arch>/ plus a .tar.gz of it: the replaceable libngspice, the
# omnia-ngspice-worker (default <repo>/target/release/omnia-ngspice-worker; build it with
# `cargo build --release --locked -p omnia-ngspice-worker`), the unmodified source tarball, the
# Omnia patch applied to it (scripts/ngspice-patches/), this recipe, licence texts, the LGPLv2.1
# s.6 replacement notice, AUDIT.txt and MANIFEST.sha256.
# The linked-library audit runs on every binary in the bundle and the script exits non-zero on any
# disallowed dependency.
#
# --audit <file>... runs only the linked-library audit on existing binaries.
set -euo pipefail
unset CDPATH

NGSPICE_VER="47"
NGSPICE_URL="https://downloads.sourceforge.net/project/ngspice/ng-spice-rework/${NGSPICE_VER}/ngspice-${NGSPICE_VER}.tar.gz"
NGSPICE_SHA256="894e649651f1838a14095e5a5439e7d3aa63e87ede14d283173fda4fcdef675f"
# Omnia's one change to the pinned source (SD12, owner 2026-12-27); the file says what and why. It
# sits beside this script both in the repository and in a release bundle's source/ directory.
NGSPICE_PATCH="ngspice-patches/0001-optran-minimum-time-step.patch"

# Fixed so ngspice's embedded build date (configure honours SOURCE_DATE_EPOCH) and the bundle
# archive timestamps do not depend on when the build ran. 1735689600 = 2025-01-01T00:00:00Z.
BUILD_EPOCH="1735689600"

CONFIGURE_FLAGS=(
  --disable-dependency-tracking
  --with-ngshared
  --disable-debug
  --enable-xspice
  --disable-cider
  --disable-klu
  --disable-osdi
  --disable-openmp
  --without-x
  --with-readline=no
  --with-editline=no
  --with-fftw3=no
  ac_cv_header_sndfile_h=no
  ac_cv_lib_sndfile_sf_command=no
  ac_cv_header_samplerate_h=no
  ac_cv_lib_samplerate_src_process=no
)
BUILD_SUBDIRS=(
  src/misc
  src/maths
  src/frontend
  src/spicelib
  src/xspice/mif
  src/xspice/cm
  src/xspice/enh
  src/xspice/evt
  src/xspice/idn
)
BUILD_CFLAGS="-O2"

# Linux: only the kernel vDSO, the dynamic loader, glibc and the GCC C/C++ runtimes (SD12).
ALLOWED_LINUX_REGEX='^(linux-vdso\.so\.[0-9]+|ld-linux-[a-z0-9_-]+\.so\.[0-9]+|libc\.so\.[0-9]+|libm\.so\.[0-9]+|libpthread\.so\.[0-9]+|libdl\.so\.[0-9]+|librt\.so\.[0-9]+|libgcc_s\.so\.[0-9]+|libstdc\+\+\.so\.[0-9]+)$'
# Dynamic symbols that would mean an optional GPL/LGPL module (KLU, FFTW, readline/editline, OpenMP,
# libsndfile, libsamplerate, Tcl, X11) leaked into the build. NEEDED/ldd already catch the
# libraries; this catches a mis-detected module whose library was resolved some other way.
FORBIDDEN_SYMBOL_REGEX='^_?(klu_|fftw_|fftwf_|GOMP_|omp_|readline$|rl_|add_history$|sf_open$|sf_command$|src_process$|src_new$|Tcl_|XOpenDisplay$)'
# macOS: system C/C++ runtime only. The library's own install name (LC_ID_DYLIB) is not a
# dependency and is never matched against this list.
ALLOWED_MACOS_LIB_REGEX='^(/usr/lib/libSystem\.B\.dylib|/usr/lib/libc\+\+\.1\.dylib|/usr/lib/libc\+\+abi\.dylib|/usr/lib/libobjc\.A\.dylib|/usr/lib/libz\.1\.dylib)$'
# macOS worker: any Apple system library; anything else (Homebrew, MacPorts, ...) fails.
ALLOWED_MACOS_WORKER_REGEX='^(/usr/lib/[^ ]+\.dylib|/System/Library/[^ ]+)$'

SCRIPT_DIR="$(CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(CDPATH='' cd -- "$SCRIPT_DIR/.." && pwd)"

die() {
  echo "ERROR: $*" >&2
  exit 1
}

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

sha256_stdin() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum | awk '{print $1}'
  else
    shasum -a 256 | awk '{print $1}'
  fi
}

# Verifies "<hash>  <path>" lines (relative to the current directory) read from $1.
sha256_check() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum -c --quiet "$1"
  else
    shasum -a 256 -c --quiet "$1"
  fi
}

cpu_count() {
  if command -v nproc >/dev/null 2>&1; then
    nproc
  elif command -v sysctl >/dev/null 2>&1; then
    sysctl -n hw.ncpu
  else
    echo 4
  fi
}

file_size() {
  stat -L -c '%s' "$1" 2>/dev/null || stat -L -f '%z' "$1"
}

# ---------------------------------------------------------------------------------------------
# Linked-library audit (SD12 / SINV11). Prints a report on stdout; returns non-zero on any
# disallowed dependency. `kind` is "lib" (libngspice) or "worker" (omnia-ngspice-worker).
# ---------------------------------------------------------------------------------------------
audit_linux_binary() {
  local file="$1" kind="$2" status=0
  command -v readelf >/dev/null 2>&1 || die "readelf (binutils) is required for the Linux linked-library audit"
  command -v ldd >/dev/null 2>&1 || die "ldd is required for the Linux linked-library audit"
  echo "=== $(basename "$file") ($kind) ==="
  printf '%s bytes  sha256 %s\n' "$(file_size "$file")" "$(sha256_file "$file")"

  echo "--- readelf -d (NEEDED, SONAME, RPATH, RUNPATH) ---"
  local dyn
  dyn="$(readelf -d "$file" 2>&1)" || {
    printf '%s\n' "$dyn"
    echo "FAIL: readelf -d failed for $(basename "$file")"
    return 1
  }
  printf '%s\n' "$dyn" | grep -E 'NEEDED|SONAME|RPATH|RUNPATH' || true

  # Authoritative direct dependency list: independent of what the audit host has installed.
  local needed bad
  needed="$(printf '%s\n' "$dyn" | sed -nE 's/.*\(NEEDED\).*\[(.*)\].*/\1/p')"
  if [ -z "$needed" ]; then
    echo "FAIL: $(basename "$file") has no NEEDED entries (not a dynamically linked ELF object)"
    return 1
  fi
  bad="$(printf '%s\n' "$needed" | grep -vE "$ALLOWED_LINUX_REGEX" || true)"
  if [ -n "$bad" ]; then
    echo "FAIL: non-allowlisted NEEDED entries in $(basename "$file") (SD12/SINV11):"
    printf '  %s\n' $bad
    status=1
  fi

  # A build-directory rpath would make the bundle depend on the build host.
  local rpaths
  rpaths="$(printf '%s\n' "$dyn" | sed -nE 's/.*\((RPATH|RUNPATH)\).*\[(.*)\].*/\2/p')"
  if [ -n "$rpaths" ] && [ "$rpaths" != '$ORIGIN' ]; then
    echo "FAIL: $(basename "$file") has an RPATH/RUNPATH other than \$ORIGIN: $rpaths"
    status=1
  fi

  echo "--- ldd (resolved, transitive) ---"
  local ldd_out
  ldd_out="$(ldd "$file" 2>&1 || true)"
  printf '%s\n' "$ldd_out"
  bad="$(
    printf '%s\n' "$ldd_out" | awk '{
      token = $1
      sub(/^.*\//, "", token)
      if (token != "" && token != "statically") print token
    }' | grep -vE "$ALLOWED_LINUX_REGEX" || true
  )"
  if [ -n "$bad" ]; then
    echo "FAIL: non-allowlisted resolved libraries for $(basename "$file") (SD12/SINV11):"
    printf '  %s\n' $bad
    status=1
  fi

  if command -v nm >/dev/null 2>&1; then
    local syms
    local undefined
    if ! undefined="$(nm -D --undefined-only "$file" 2>&1)"; then
      echo "FAIL: nm -D failed for $(basename "$file"): $undefined"
      return 1
    fi
    syms="$(printf '%s\n' "$undefined" | awk '{print $NF}' | sed 's/@.*//' | grep -E "$FORBIDDEN_SYMBOL_REGEX" || true)"
    if [ -n "$syms" ]; then
      echo "FAIL: $(basename "$file") imports symbols of a disallowed optional module (SD12):"
      printf '  %s\n' $syms
      status=1
    fi
  fi

  if [ "$status" -eq 0 ]; then
    echo "PASS: $(basename "$file") links only allowlisted system/compiler runtime libraries."
  fi
  return "$status"
}

audit_macos_binary() {
  local file="$1" kind="$2" status=0 regex bad
  echo "=== $(basename "$file") ($kind; macOS) ==="
  printf '%s bytes  sha256 %s\n' "$(file_size "$file")" "$(sha256_file "$file")"
  # Fail closed: the audit only passes on a binary it could actually inspect. `otool` exits zero
  # on a non-object file, so require a Mach-O file and at least one dependency load command
  # (every Mach-O executable or dylib links libSystem). Dependencies come from the
  # LC_LOAD_DYLIB-family load commands of `otool -l`, never from LC_ID_DYLIB (the library's own
  # install name, which `otool -L` lists like a dependency).
  local kind_line deps listing
  kind_line="$(file -b "$file" 2>&1 || true)"
  case "$kind_line" in
    *Mach-O*) ;;
    *)
      echo "FAIL: $(basename "$file") is not a Mach-O binary ($kind_line)"
      return 1
      ;;
  esac
  if ! listing="$(otool -l "$file" 2>&1)" || printf '%s\n' "$listing" | grep -q 'is not an object file'; then
    printf '%s\n' "$listing" | head -n 5
    echo "FAIL: otool -l failed for $(basename "$file")"
    return 1
  fi
  deps="$(printf '%s\n' "$listing" | awk '
    $1 == "cmd" { dep = ($2 ~ /^LC_(LOAD|LOAD_WEAK|REEXPORT|LAZY_LOAD|LOAD_UPWARD)_DYLIB$/) }
    $1 == "name" && dep {
      # The complete install name: everything between "name " and the trailing "(offset N)",
      # so a name containing spaces is compared whole, never truncated to its first word.
      line = $0
      sub(/^[ \t]*name /, "", line)
      sub(/ \(offset [0-9]+\)[ \t]*$/, "", line)
      print line
      dep = 0
    }
  ')"
  echo "--- dependency load commands (otool -l) ---"
  printf '%s\n' "$deps"
  if [ -z "$deps" ]; then
    echo "FAIL: $(basename "$file") has no dependency load commands; the audit cannot verify it"
    return 1
  fi
  if [ "$kind" = "worker" ]; then
    regex="$ALLOWED_MACOS_WORKER_REGEX"
  else
    regex="$ALLOWED_MACOS_LIB_REGEX"
  fi
  # A "." or ".." path component, or an empty one (including a trailing "/"), could leave the
  # allowlisted system directories (for example /usr/lib/../../private/tmp/x.dylib) or name no
  # library at all, so such a name always fails.
  local dotted
  dotted="$(printf '%s\n' "$deps" | grep -E '(^|/)\.\.?(/|$)|//|/$' || true)"
  if [ -n "$dotted" ]; then
    echo "FAIL: dependency names with '.', '..', empty or trailing-slash path components in $(basename "$file") (SD12/SINV11):"
    printf '%s\n' "$dotted" | sed 's/^/  /'
    status=1
  fi
  bad="$(printf '%s\n' "$deps" | grep -vE "$regex" || true)"
  if [ -n "$bad" ]; then
    echo "FAIL: non-allowlisted dynamic libraries in $(basename "$file") (SD12/SINV11):"
    printf '%s\n' "$bad" | sed 's/^/  /'
    status=1
  fi
  if command -v nm >/dev/null 2>&1; then
    local syms undefined
    if ! undefined="$(nm -u "$file" 2>&1)"; then
      echo "FAIL: nm -u failed for $(basename "$file"): $undefined"
      return 1
    fi
    syms="$(printf '%s\n' "$undefined" | awk '{print $NF}' | grep -E "$FORBIDDEN_SYMBOL_REGEX" || true)"
    if [ -n "$syms" ]; then
      echo "FAIL: $(basename "$file") imports symbols of a disallowed optional module (SD12):"
      printf '  %s\n' $syms
      status=1
    fi
  fi
  if [ "$status" -eq 0 ]; then
    echo "PASS: $(basename "$file") links only allowlisted system libraries."
  fi
  return "$status"
}

audit_binary() {
  case "$(uname -s)" in
    Linux) audit_linux_binary "$@" ;;
    Darwin) audit_macos_binary "$@" ;;
    *) die "unsupported OS for the linked-library audit: $(uname -s)" ;;
  esac
}

# ---------------------------------------------------------------------------------------------
# Argument parsing
# ---------------------------------------------------------------------------------------------
out_dir=""
work_dir="/tmp/omnia-ngspice-build"
bundle_root=""
worker_bin=""
audit_files=()

while [ $# -gt 0 ]; do
  case "$1" in
    --out)
      out_dir="$2"
      shift 2
      ;;
    --work-dir)
      work_dir="$2"
      shift 2
      ;;
    --bundle)
      bundle_root="$2"
      shift 2
      ;;
    --worker)
      worker_bin="$2"
      shift 2
      ;;
    --audit)
      shift
      while [ $# -gt 0 ] && [ "${1#--}" = "$1" ]; do
        audit_files+=("$1")
        shift
      done
      [ "${#audit_files[@]}" -gt 0 ] || die "--audit requires at least one file"
      ;;
    -h|--help)
      sed -n '2,26p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

if [ "${#audit_files[@]}" -gt 0 ]; then
  rc=0
  for f in "${audit_files[@]}"; do
    [ -f "$f" ] || die "audit target not found: $f"
    case "$(basename "$f")" in
      libngspice*) kind="lib" ;;
      *) kind="worker" ;;
    esac
    audit_binary "$f" "$kind" || rc=1
  done
  exit "$rc"
fi

os_name="$(uname -s)"
case "$os_name" in
  Linux)
    lib_ext="so"
    target_tag="linux"
    ;;
  Darwin)
    lib_ext="dylib"
    target_tag="macos"
    ;;
  *)
    echo "Unsupported OS for build-ngspice.sh: $os_name (use build-ngspice.ps1 on Windows)" >&2
    exit 1
    ;;
esac

if [ -z "$out_dir" ]; then
  out_dir="$work_dir/out-${target_tag}"
fi

mkdir -p "$work_dir" "$out_dir"
work_dir="$(CDPATH='' cd -- "$work_dir" && pwd)"
out_dir="$(CDPATH='' cd -- "$out_dir" && pwd)"

if [ -n "$bundle_root" ]; then
  if [ -z "$worker_bin" ]; then
    worker_bin="$REPO_ROOT/target/release/omnia-ngspice-worker"
  fi
  [ -f "$worker_bin" ] || die "omnia-ngspice-worker not found at $worker_bin (run: cargo build --release --locked -p omnia-ngspice-worker, or pass --worker <path>)"
  mkdir -p "$bundle_root"
  bundle_root="$(CDPATH='' cd -- "$bundle_root" && pwd)"
fi

arch="$(uname -m)"
macos_install_id=""
macos_deploy_target=""
if [ "$target_tag" = "macos" ]; then
  macos_install_id="@loader_path/libngspice.dylib"
  macos_deploy_target="${MACOSX_DEPLOYMENT_TARGET:-13.0}"
  export MACOSX_DEPLOYMENT_TARGET="$macos_deploy_target"
fi

patch_file="$SCRIPT_DIR/$NGSPICE_PATCH"
[ -f "$patch_file" ] || die "ngspice patch not found: $patch_file"
command -v patch >/dev/null 2>&1 || die "patch is required to build libngspice"
NGSPICE_PATCH_SHA256="$(sha256_file "$patch_file")"

BUILD_STAMP="$(
  printf 'os=%s\narch=%s\nver=%s\nsha256=%s\npatch=%s\ncflags=%s\nflags=%s\nsubdirs=%s\nepoch=%s\nid=%s\ndeploy=%s\n' \
    "$target_tag" "$arch" "$NGSPICE_VER" "$NGSPICE_SHA256" "$NGSPICE_PATCH_SHA256" "$BUILD_CFLAGS" \
    "${CONFIGURE_FLAGS[*]}" "${BUILD_SUBDIRS[*]}" "$BUILD_EPOCH" "$macos_install_id" "$macos_deploy_target" \
  | sha256_stdin
)"

out_lib="$out_dir/libngspice.${lib_ext}"
out_stamp="$out_dir/build.stamp"

tarball="$work_dir/ngspice-${NGSPICE_VER}.tar.gz"
fetch_and_verify_tarball() {
  if [ ! -f "$tarball" ]; then
    echo "==> Downloading ngspice-${NGSPICE_VER}.tar.gz..."
    curl -fL --retry 3 -o "$tarball" "$NGSPICE_URL"
  fi
  echo "==> Verifying tarball SHA-256..."
  local actual_sha
  actual_sha="$(sha256_file "$tarball")"
  if [ "$actual_sha" != "$NGSPICE_SHA256" ]; then
    echo "ERROR: tarball SHA-256 mismatch: got $actual_sha, expected $NGSPICE_SHA256" >&2
    rm -f "$tarball"
    exit 1
  fi
}

# Extracts the verified tarball and applies the Omnia patch. The stamp names both, and is written
# last, so a tree from another patch or an interrupted run is replaced.
src_dir="$work_dir/ngspice-${NGSPICE_VER}"
extract_patched_source() {
  local src_stamp="$src_dir/.omnia-src.stamp" want="$NGSPICE_SHA256 $NGSPICE_PATCH_SHA256"
  if [ -f "$src_stamp" ] && [ "$(cat "$src_stamp")" = "$want" ]; then
    return 0
  fi
  echo "==> Extracting verified ngspice-${NGSPICE_VER} and applying $(basename "$patch_file")..."
  rm -rf "$src_dir"
  tar -xzf "$tarball" -C "$work_dir"
  patch -p1 -F 0 -d "$src_dir" < "$patch_file" || die "$(basename "$patch_file") does not apply to ngspice-${NGSPICE_VER}"
  printf '%s\n' "$want" > "$src_stamp"
}

# The stamp only describes the recipe: also require the library to match its recorded SHA-256, so a
# modified or truncated cached library is rebuilt instead of reused or bundled.
cached_ok=0
if [ -f "$out_lib" ] && [ -f "$out_stamp" ] && [ "$(cat "$out_stamp")" = "$BUILD_STAMP" ]; then
  recorded_sha="$(awk 'NR == 1 { print $1 }' "$out_dir/libngspice.sha256" 2>/dev/null || true)"
  if [ -n "$recorded_sha" ] && [ "$recorded_sha" = "$(sha256_file "$out_lib")" ]; then
    cached_ok=1
  else
    echo "==> Cached ${out_lib} does not match libngspice.sha256; rebuilding."
  fi
fi

if [ "$cached_ok" -eq 1 ]; then
  echo "==> Reusing cached ${out_lib} (stamp=${BUILD_STAMP:0:12})"
  if [ -z "$bundle_root" ]; then
    exit 0
  fi
  fetch_and_verify_tarball
else
  fetch_and_verify_tarball

  extract_patched_source

  build_dir="$work_dir/build-${target_tag}"
  install_dir="$work_dir/install-${target_tag}"
  jobs="$(cpu_count)"

  echo "==> Configuring and building libngspice.${lib_ext} (jobs=${jobs}, stamp=${BUILD_STAMP:0:12})..."
  rm -rf "$build_dir" "$install_dir"
  mkdir -p "$build_dir" "$install_dir"

  (
    cd "$build_dir"
    export SOURCE_DATE_EPOCH="$BUILD_EPOCH" TZ=UTC LC_ALL=C
    "$src_dir/configure" \
      --prefix="$install_dir" \
      "${CONFIGURE_FLAGS[@]}" \
      CFLAGS="$BUILD_CFLAGS"
    # Skip src/xspice/icm (external .cm codemodels, including GPLv2+ table.cm).
    for sub in "${BUILD_SUBDIRS[@]}"; do
      make -C "$sub" -j"$jobs"
    done
    make -C src -j"$jobs" libngspice.la
    make -C src install-libLTLIBRARIES
  )

  built_lib="$install_dir/lib/libngspice.${lib_ext}"
  if [ ! -f "$built_lib" ]; then
    built_lib="$(find "$install_dir/lib" -maxdepth 2 -name "libngspice*.${lib_ext}*" -type f | awk 'NR == 1 { print }')"
  fi
  if [ -z "$built_lib" ] || [ ! -f "$built_lib" ]; then
    echo "ERROR: built libngspice.${lib_ext} not found under $install_dir/lib" >&2
    exit 1
  fi

  cp -L "$built_lib" "$out_lib"
  chmod 755 "$out_lib"
  if [ "$target_tag" = "macos" ]; then
    # RC12: replace libtool's temporary build-directory install name with a relocatable ID,
    # then re-apply an ad-hoc signature so macOS arm64/x86_64 executes the modified Mach-O.
    install_name_tool -id "$macos_install_id" "$out_lib"
    codesign --force --sign - "$out_lib"
  fi

  echo "==> Auditing dynamic dependencies of $out_lib (strict SD12/SINV11 allowlist)..."
  {
    echo "=== build stamp ==="
    printf '%s\n' "$BUILD_STAMP"
    audit_binary "$out_lib" lib
  } > "$out_dir/audit.txt" 2>&1 || {
    cat "$out_dir/audit.txt" >&2
    echo "ERROR: linked-library audit failed for $out_lib (SD12/SINV11)" >&2
    rm -f "$out_lib"
    exit 1
  }
  cat "$out_dir/audit.txt"

  printf '%s  %s\n' "$(sha256_file "$out_lib")" "$(basename "$out_lib")" > "$out_dir/libngspice.sha256"
  printf '%s\n' "$BUILD_STAMP" > "$out_stamp"

  echo "==> Built and verified: $out_lib"
  cat "$out_dir/libngspice.sha256"
fi

[ -n "$bundle_root" ] || exit 0

# ---------------------------------------------------------------------------------------------
# Release bundle (S4.2): replaceable libngspice + omnia-ngspice-worker + licence/source material.
# ---------------------------------------------------------------------------------------------
arch="$(uname -m)"
bundle_name="omnia-ngspice-${NGSPICE_VER}-${target_tag}-${arch}"
bundle_dir="$bundle_root/$bundle_name"
echo "==> Assembling bundle $bundle_dir"

# Re-audit both binaries from their final locations; a cached library is audited again here.
audit_report="$(mktemp)"
trap 'rm -f "$audit_report"' EXIT
audit_rc=0
{
  echo "Omnia ngspice bundle linked-library audit (SD12 / SINV11)"
  echo "ngspice ${NGSPICE_VER}  build stamp ${BUILD_STAMP}"
  echo
  audit_binary "$out_lib" lib || audit_rc=1
  echo
  audit_binary "$worker_bin" worker || audit_rc=1
} > "$audit_report" 2>&1 || audit_rc=1
cat "$audit_report"
[ "$audit_rc" -eq 0 ] || die "bundle linked-library audit failed (SD12/SINV11); no bundle written"

extract_patched_source
src_extract="$src_dir"
[ -f "$src_extract/COPYING" ] || die "extracted ngspice source has no COPYING"
[ -f "$src_extract/src/frontend/numparam/readme.txt" ] || die "extracted ngspice source has no numparam readme"

rm -rf "$bundle_dir"
mkdir -p "$bundle_dir/licenses" "$bundle_dir/source"
install -m 755 "$worker_bin" "$bundle_dir/omnia-ngspice-worker"
install -m 755 "$out_lib" "$bundle_dir/$(basename "$out_lib")"
cp "$audit_report" "$bundle_dir/AUDIT.txt"

# Unmodified upstream source, the Omnia patch and the recipe: together the complete source of the
# shipped library (the LGPLv2.1 s.6 source offer is satisfied by shipping them).
install -m 644 "$tarball" "$bundle_dir/source/ngspice-${NGSPICE_VER}.tar.gz"
install -m 644 "$SCRIPT_DIR/build-ngspice.sh" "$bundle_dir/source/build-ngspice.sh"
mkdir -p "$bundle_dir/source/$(dirname "$NGSPICE_PATCH")"
install -m 644 "$patch_file" "$bundle_dir/source/$NGSPICE_PATCH"

# Licence texts. ngspice COPYING holds the Modified BSD text, the Georgia Tech (XSPICE) public
# domain notice and the LGPL v2.1 text that applies to src/frontend/numparam.
install -m 644 "$src_extract/COPYING" "$bundle_dir/licenses/ngspice-COPYING.txt"
install -m 644 "$src_extract/src/frontend/numparam/readme.txt" "$bundle_dir/licenses/ngspice-numparam-readme.txt"
for f in LICENSE NOTICE THIRD_PARTY.md; do
  if [ -f "$REPO_ROOT/$f" ]; then
    install -m 644 "$REPO_ROOT/$f" "$bundle_dir/licenses/Omnia-$f"
  fi
done

toolchain_cc="$(${CC:-cc} --version 2>/dev/null | awk 'NR == 1 { print }' || true)"
cat > "$bundle_dir/BUILD-INFO.txt" <<EOF
Omnia ngspice bundle (sim-plan.md SD12, SINV11; sim-roadmap.md S4.2)

platform         : ${target_tag} ${arch}
ngspice version  : ${NGSPICE_VER} (upstream release with one Omnia patch)
source tarball   : ${NGSPICE_URL}
source sha256    : ${NGSPICE_SHA256} (unmodified upstream tarball)
patch            : source/${NGSPICE_PATCH}
patch sha256     : ${NGSPICE_PATCH_SHA256}
build stamp      : ${BUILD_STAMP}
SOURCE_DATE_EPOCH: ${BUILD_EPOCH}
CFLAGS           : ${BUILD_CFLAGS}
configure flags  : ${CONFIGURE_FLAGS[*]}
build subdirs    : ${BUILD_SUBDIRS[*]}
                   (src/xspice/icm is skipped: it holds the GPLv2+ table.cm codemodel)
compiler         : ${toolchain_cc}
build host       : $(uname -sr)

Rebuild: bash source/build-ngspice.sh --out <dir> --work-dir <dir>
(build prerequisites: a C/C++ toolchain, GNU make, bison, flex, patch)
EOF

cat > "$bundle_dir/REPLACING-LIBNGSPICE.txt" <<EOF
Replacing libngspice (LGPLv2.1 section 6)

This bundle ships ngspice ${NGSPICE_VER} with one Omnia patch, source/${NGSPICE_PATCH}
(the file says what it changes and why). ngspice is released under the Modified BSD licence, but
its src/frontend/numparam component is licensed LGPL v2 or later (see licenses/ngspice-COPYING.txt
and licenses/ngspice-numparam-readme.txt) and is compiled into $(basename "$out_lib").

Omnia does not link against libngspice. The Omnia executables contain no LGPL code: the
omnia-ngspice-worker process loads $(basename "$out_lib") at run time from the path it is given
with --lib (or the OMNIA_NGSPICE_LIB / NGSPICE_LIB environment variable). The Omnia simulation
host (omnia-sim-ngspice) looks for $(basename "$out_lib") in the directory of
omnia-ngspice-worker, unless OMNIA_NGSPICE_LIB / NGSPICE_LIB names a file, and passes that path
with --lib. $(basename "$out_lib") is an ordinary shared library that you may replace.

To use your own build:
  1. Obtain the source: source/ngspice-${NGSPICE_VER}.tar.gz in this bundle is the exact
     unmodified upstream tarball ($NGSPICE_SHA256), and source/build-ngspice.sh applies the
     Omnia patch to it. Apply your changes, or use another release.
  2. Build a shared library with the recipe in BUILD-INFO.txt and source/build-ngspice.sh.
  3. Replace $(basename "$out_lib") in this directory with your build (same file name), or
     point OMNIA_NGSPICE_LIB at it. No relinking of any Omnia program is needed.

The replacement must export the ngspice shared-library API (sharedspice.h of ngspice ${NGSPICE_VER}).
Omnia verifies nothing about a replacement beyond loading it; a library built with other flags
is outside the audited SD12 configuration.
EOF

# MANIFEST.sha256: every other file in the bundle, sorted by path, in sha256sum format.
(
  cd "$bundle_dir"
  find . -type f ! -name MANIFEST.sha256 | LC_ALL=C sort | sed 's|^\./||' | while IFS= read -r rel; do
    printf '%s  %s\n' "$(sha256_file "$rel")" "$rel"
  done > MANIFEST.sha256
  sha256_check MANIFEST.sha256
)
echo "==> Manifest verified: $bundle_dir/MANIFEST.sha256"

archive="$bundle_root/${bundle_name}.tar.gz"
if tar --version 2>/dev/null | grep -q 'GNU tar'; then
  (cd "$bundle_root" && tar --sort=name --mtime="@${BUILD_EPOCH}" --owner=0 --group=0 --numeric-owner -cf - "$bundle_name" | gzip -n > "$archive")
else
  (cd "$bundle_root" && COPYFILE_DISABLE=1 tar --uid 0 --gid 0 --uname "" --gname "" -cf - "$bundle_name" | gzip -n > "$archive")
fi
printf '%s  %s\n' "$(sha256_file "$archive")" "$(basename "$archive")" > "$archive.sha256"

echo "==> Bundle ready: $bundle_dir"
echo "==> Archive: $archive"
cat "$archive.sha256"
