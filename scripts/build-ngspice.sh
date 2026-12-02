#!/usr/bin/env bash
# Checksum-pinned SD12 libngspice build & dynamic-library audit script for Linux and macOS
# (sim-plan.md SD12, SINV11, SQ9; verified configure flags from docs/measurements/S0.3.md).
#
# Usage:
#   bash scripts/build-ngspice.sh [--out <dir>] [--work-dir <dir>]
#
# Outputs:
#   <out>/libngspice.so     (Linux) or <out>/libngspice.dylib (macOS)
#   <out>/libngspice.sha256
#   <out>/audit.txt
#   <out>/build.stamp
set -euo pipefail
unset CDPATH

NGSPICE_VER="47"
NGSPICE_URL="https://downloads.sourceforge.net/project/ngspice/ng-spice-rework/${NGSPICE_VER}/ngspice-${NGSPICE_VER}.tar.gz"
NGSPICE_SHA256="894e649651f1838a14095e5a5439e7d3aa63e87ede14d283173fda4fcdef675f"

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

out_dir=""
work_dir="/tmp/omnia-ngspice-build"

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
    -h|--help)
      sed -n '2,12p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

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

BUILD_STAMP="$(
  printf 'os=%s\nver=%s\nsha256=%s\ncflags=%s\nflags=%s\nsubdirs=%s\n' \
    "$target_tag" "$NGSPICE_VER" "$NGSPICE_SHA256" "$BUILD_CFLAGS" \
    "${CONFIGURE_FLAGS[*]}" "${BUILD_SUBDIRS[*]}" \
  | sha256_stdin
)"

out_lib="$out_dir/libngspice.${lib_ext}"
out_stamp="$out_dir/build.stamp"

if [ -f "$out_lib" ] && [ -f "$out_stamp" ] && [ "$(cat "$out_stamp")" = "$BUILD_STAMP" ]; then
  echo "==> Reusing cached ${out_lib} (stamp=${BUILD_STAMP:0:12})"
  exit 0
fi

tarball="$work_dir/ngspice-${NGSPICE_VER}.tar.gz"
if [ ! -f "$tarball" ]; then
  echo "==> Downloading ngspice-${NGSPICE_VER}.tar.gz..."
  curl -fL --retry 3 -o "$tarball" "$NGSPICE_URL"
fi

echo "==> Verifying tarball SHA-256..."
actual_sha="$(sha256_file "$tarball")"
if [ "$actual_sha" != "$NGSPICE_SHA256" ]; then
  echo "ERROR: tarball SHA-256 mismatch: got $actual_sha, expected $NGSPICE_SHA256" >&2
  rm -f "$tarball"
  exit 1
fi

src_dir="$work_dir/ngspice-${NGSPICE_VER}"
src_stamp="$src_dir/.omnia-src.stamp"
if [ ! -f "$src_stamp" ] || [ "$(cat "$src_stamp")" != "$NGSPICE_SHA256" ]; then
  echo "==> Extracting verified ngspice-${NGSPICE_VER}..."
  rm -rf "$src_dir"
  tar -xzf "$tarball" -C "$work_dir"
  printf '%s\n' "$NGSPICE_SHA256" > "$src_stamp"
fi

build_dir="$work_dir/build-${target_tag}"
install_dir="$work_dir/install-${target_tag}"
jobs="$(cpu_count)"

echo "==> Configuring and building libngspice.${lib_ext} (jobs=${jobs}, stamp=${BUILD_STAMP:0:12})..."
rm -rf "$build_dir" "$install_dir"
mkdir -p "$build_dir" "$install_dir"

(
  cd "$build_dir"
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

echo "==> Auditing dynamic dependencies of $out_lib (strict SD12/SINV11 allowlist)..."
if [ "$target_tag" = "linux" ]; then
  {
    echo "=== library ==="
    printf '%s bytes  %s\n' "$(file_size "$out_lib")" "$(basename "$out_lib")"
    echo "=== build stamp ==="
    printf '%s\n' "$BUILD_STAMP"
    echo "=== ldd ==="
    ldd "$out_lib"
    if command -v readelf >/dev/null 2>&1; then
      echo "=== readelf -d ==="
      readelf -d "$out_lib" | grep -E 'NEEDED|SONAME|RPATH|RUNPATH' || true
    fi
  } | tee "$out_dir/audit.txt"
  # Strict allowlist: only Linux kernel vDSO, dynamic loader, glibc, and GCC/C++ runtimes.
  ALLOWED_LINUX_REGEX='^(linux-vdso\.so\.[0-9]+|ld-linux-[a-z0-9_-]+\.so\.[0-9]+|libc\.so\.[0-9]+|libm\.so\.[0-9]+|libpthread\.so\.[0-9]+|libdl\.so\.[0-9]+|librt\.so\.[0-9]+|libgcc_s\.so\.[0-9]+|libstdc\+\+\.so\.[0-9]+)$'
  bad_libs="$(
    ldd "$out_lib" | awk '{
      token = $1
      sub(/^.*\//, "", token)
      if (token != "" && token != "statically") print token
    }' | grep -vE "$ALLOWED_LINUX_REGEX" || true
  )"
  if [ -n "$bad_libs" ]; then
    echo "ERROR: non-allowlisted dynamic libraries linked into $out_lib (SD12/SINV11):" >&2
    printf '%s\n' "$bad_libs" >&2
    rm -f "$out_lib"
    exit 1
  fi
else
  {
    echo "=== library ==="
    printf '%s bytes  %s\n' "$(file_size "$out_lib")" "$(basename "$out_lib")"
    echo "=== build stamp ==="
    printf '%s\n' "$BUILD_STAMP"
    echo "=== otool -L ==="
    otool -L "$out_lib"
  } | tee "$out_dir/audit.txt"
  # Strict allowlist: only macOS system C/C++ runtime libraries plus the library's own install name.
  ALLOWED_MACOS_REGEX='^(/usr/lib/libSystem\.B\.dylib|/usr/lib/libc\+\+\.1\.dylib|/usr/lib/libc\+\+abi\.dylib|/usr/lib/libobjc\.A\.dylib|/usr/lib/libz\.1\.dylib|.*/libngspice(\.[0-9]+)?\.dylib)$'
  bad_libs="$(
    otool -L "$out_lib" | tail -n +2 | awk '{ print $1 }' | grep -vE "$ALLOWED_MACOS_REGEX" || true
  )"
  if [ -n "$bad_libs" ]; then
    echo "ERROR: non-allowlisted dynamic libraries linked into $out_lib (SD12/SINV11):" >&2
    printf '%s\n' "$bad_libs" >&2
    rm -f "$out_lib"
    exit 1
  fi
fi

printf '%s  %s\n' "$(sha256_file "$out_lib")" "$(basename "$out_lib")" > "$out_dir/libngspice.sha256"
printf '%s\n' "$BUILD_STAMP" > "$out_stamp"

echo "==> Built and verified: $out_lib"
cat "$out_dir/libngspice.sha256"
