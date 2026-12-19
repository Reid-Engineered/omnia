#!/usr/bin/env bash
# Assembles an Omnia release archive for Linux or macOS (both release platforms; macOS added by
# the owner on 2026-12-08) from this checkout. See docs/release-plan.md (ROADMAP.md stage 5),
# sim-plan.md SD12 / SINV11 and sim-roadmap.md S4.2.
#
# Usage:
#   bash scripts/package-release.sh [--out <dir>] [--no-build]
#                                   [--ngspice-bundle <dir>] [--ngspice-work-dir <dir>]
#                                   [--rust-notices <file>] [--require-rust-notices]
#                                   [--smoke-test]
#
#   --out <dir>              output directory (default: <repo>/target/release-package)
#   --no-build               use the existing release binaries instead of running
#                            `cargo build --release --locked` for omnia-app, omnia and the worker
#   --ngspice-bundle <dir>   an existing SD12 bundle directory written by
#                            `scripts/build-ngspice.sh --bundle` (omnia-ngspice-<ver>-<os>-<arch>/);
#                            by default this script runs build-ngspice.sh --bundle itself
#   --ngspice-work-dir <dir> work directory passed to build-ngspice.sh (download/build cache)
#   --rust-notices <file>    pre-generated licence notices of the Rust crates compiled into the
#                            binaries, shipped as THIRD_PARTY-RUST.txt; when omitted, generated
#                            from Cargo.lock via scripts/generate-rust-notices.py
#   --require-rust-notices   fail when Rust crate licence notices cannot be included
#   --smoke-test             run scripts/smoke-test-release.sh on the finished archive
#
# Output: <out>/omnia-<version>-<os>-<arch>/ and <out>/omnia-<version>-<os>-<arch>.tar.gz plus its
# .sha256. Archive layout:
#   omnia-app, omnia                 the desktop application and the command-line tool
#   ngspice/                         the unmodified, audited SD12 bundle: omnia-ngspice-worker, the
#                                    replaceable libngspice, AUDIT.txt, MANIFEST.sha256,
#                                    REPLACING-LIBNGSPICE.txt (LGPLv2.1 s.6), licenses/, source/
#   examples/                        curated example circuits (examples/circuits/)
#   README.md, QUICKSTART.md, LICENSE, NOTICE, BRAND.md, THIRD_PARTY.md, BUILD-INFO.txt
#   SHA256SUMS.txt                   SHA-256 of every other file in the archive
#
# omnia-sim-ngspice finds ngspice/omnia-ngspice-worker beside the executables and the library
# beside the worker, so the unpacked archive runs both engines with no environment variables;
# OMNIA_NGSPICE_WORKER / OMNIA_NGSPICE_LIB still override them.
set -euo pipefail
unset CDPATH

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

sha256_check() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum -c --quiet "$1"
  else
    shasum -a 256 -c --quiet "$1"
  fi
}

out_dir="$REPO_ROOT/target/release-package"
build=1
ngspice_bundle=""
ngspice_work_dir=""
rust_notices=""
require_rust_notices=0
smoke_test=0

while [ $# -gt 0 ]; do
  case "$1" in
    --out)
      out_dir="$2"
      shift 2
      ;;
    --no-build)
      build=0
      shift
      ;;
    --ngspice-bundle)
      ngspice_bundle="$2"
      shift 2
      ;;
    --ngspice-work-dir)
      ngspice_work_dir="$2"
      shift 2
      ;;
    --rust-notices)
      rust_notices="$2"
      shift 2
      ;;
    --require-rust-notices)
      require_rust_notices=1
      shift
      ;;
    --smoke-test)
      smoke_test=1
      shift
      ;;
    -h|--help)
      sed -n '2,37p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

case "$(uname -s)" in
  Linux) os_tag="linux" ;;
  Darwin)
    os_tag="macos"
    export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-13.0}"
    ;;
  *) die "unsupported OS $(uname -s) (use scripts/package-release.ps1 on Windows)" ;;
esac
arch="$(uname -m)"

mkdir -p "$out_dir"
out_dir="$(CDPATH='' cd -- "$out_dir" && pwd)"

if [ -z "$rust_notices" ] && [ -f "$SCRIPT_DIR/generate-rust-notices.py" ]; then
  command -v python3 >/dev/null 2>&1 || die "python3 is required to generate THIRD_PARTY-RUST.txt (pass --rust-notices <file> to supply a pre-generated file)"
  echo "==> Generating THIRD_PARTY-RUST.txt from Cargo.lock"
  python3 "$SCRIPT_DIR/generate-rust-notices.py" --out "$out_dir/THIRD_PARTY-RUST.txt"
  rust_notices="$out_dir/THIRD_PARTY-RUST.txt"
fi

if [ "$require_rust_notices" -eq 1 ] && [ -z "$rust_notices" ]; then
  die "--require-rust-notices is set but no --rust-notices file was given or generated"
fi
if [ -n "$rust_notices" ] && [ ! -s "$rust_notices" ]; then
  die "--rust-notices file is missing or empty: $rust_notices"
fi

# Workspace version from [workspace.package] in Cargo.toml (every Omnia crate inherits it).
version="$(awk '
  /^\[workspace\.package\]/ { in_pkg = 1; next }
  /^\[/ { in_pkg = 0 }
  in_pkg && /^version[[:space:]]*=/ { gsub(/.*=[[:space:]]*"|".*/, ""); print; exit }
' "$REPO_ROOT/Cargo.toml")"
[ -n "$version" ] || die "could not read [workspace.package] version from Cargo.toml"

package_name="omnia-${version}-${os_tag}-${arch}"
target_dir="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
case "$target_dir" in
  /*) ;;
  *) target_dir="$REPO_ROOT/$target_dir" ;;
esac
bin_dir="$target_dir/release"

# Commit time fixes every archive timestamp, so the archive does not depend on when it was built.
if source_epoch="$(git -C "$REPO_ROOT" log -1 --format=%ct 2>/dev/null)" && [ -n "$source_epoch" ]; then
  commit="$(git -C "$REPO_ROOT" rev-parse HEAD)"
  if [ -n "$(git -C "$REPO_ROOT" status --porcelain --untracked-files=no)" ]; then
    commit="$commit (working tree has uncommitted changes)"
  fi
else
  source_epoch="${SOURCE_DATE_EPOCH:-1735689600}"
  commit="unknown (not a git checkout)"
fi

if [ "$build" -eq 1 ]; then
  echo "==> Building release binaries (cargo build --release --locked)"
  (cd "$REPO_ROOT" && cargo build --release --locked -p omnia-app -p omnia-cli -p omnia-ngspice-worker)
fi
for bin in omnia-app omnia omnia-ngspice-worker; do
  [ -f "$bin_dir/$bin" ] || die "$bin_dir/$bin not found (build it, or drop --no-build)"
done

if [ -z "$ngspice_bundle" ]; then
  echo "==> Building the SD12 ngspice bundle (scripts/build-ngspice.sh --bundle)"
  # A fresh directory every run, so a bundle left by an earlier run (another ngspice version or
  # an older worker) can never be picked up instead of the one built now.
  rm -rf "$out_dir/ngspice-bundle"
  bundle_args=(--bundle "$out_dir/ngspice-bundle" --worker "$bin_dir/omnia-ngspice-worker")
  if [ -n "$ngspice_work_dir" ]; then
    bundle_args+=(--work-dir "$ngspice_work_dir")
  fi
  bash "$SCRIPT_DIR/build-ngspice.sh" "${bundle_args[@]}"
  bundles="$(find "$out_dir/ngspice-bundle" -mindepth 1 -maxdepth 1 -type d -name "omnia-ngspice-*-${os_tag}-${arch}")"
  [ "$(printf '%s\n' "$bundles" | grep -c .)" -eq 1 ] || die "expected exactly one bundle under $out_dir/ngspice-bundle, found: ${bundles:-none}"
  ngspice_bundle="$bundles"
fi
[ -d "$ngspice_bundle" ] || die "ngspice bundle directory not found: $ngspice_bundle"
ngspice_bundle="$(CDPATH='' cd -- "$ngspice_bundle" && pwd)"
for f in MANIFEST.sha256 AUDIT.txt REPLACING-LIBNGSPICE.txt BUILD-INFO.txt omnia-ngspice-worker; do
  [ -f "$ngspice_bundle/$f" ] || die "ngspice bundle is missing $f: $ngspice_bundle"
done
echo "==> Verifying the ngspice bundle manifest"
(cd "$ngspice_bundle" && sha256_check MANIFEST.sha256)
grep -q '^PASS: .*omnia-ngspice-worker' "$ngspice_bundle/AUDIT.txt" || die "ngspice bundle AUDIT.txt has no PASS line for omnia-ngspice-worker"
grep -q '^PASS: .*libngspice' "$ngspice_bundle/AUDIT.txt" || die "ngspice bundle AUDIT.txt has no PASS line for libngspice"

stage="$out_dir/$package_name"
echo "==> Assembling $stage"
rm -rf "$stage"
mkdir -p "$stage/examples"
install -m 755 "$bin_dir/omnia-app" "$stage/omnia-app"
install -m 755 "$bin_dir/omnia" "$stage/omnia"
cp -R "$ngspice_bundle" "$stage/ngspice"
for f in README.md LICENSE NOTICE BRAND.md THIRD_PARTY.md; do
  install -m 644 "$REPO_ROOT/$f" "$stage/$f"
done
install -m 644 "$REPO_ROOT/docs/release/QUICKSTART.md" "$stage/QUICKSTART.md"
for f in "$REPO_ROOT"/examples/circuits/*.omnia "$REPO_ROOT/examples/circuits/README.md"; do
  install -m 644 "$f" "$stage/examples/$(basename "$f")"
done
if [ -n "$rust_notices" ]; then
  install -m 644 "$rust_notices" "$stage/THIRD_PARTY-RUST.txt"
else
  echo "WARNING: no --rust-notices file: this archive lacks the licence notices of the Rust crates compiled into the binaries (open release item, docs/release-plan.md); it is not a final release." >&2
fi

rust_line="$(rustc --version 2>/dev/null || echo unknown)"
host_line="$(rustc -vV 2>/dev/null | sed -n 's/^host: //p' || true)"
cat > "$stage/BUILD-INFO.txt" <<EOF
Omnia ${version} (${os_tag} ${arch})

version          : ${version} (workspace.package.version in Cargo.toml)
source commit    : ${commit}
source timestamp : ${source_epoch} (archive mtimes)
rustc            : ${rust_line}
rust host        : ${host_line:-unknown}
cargo profile    : release (--locked)
ngspice bundle   : ngspice/ (from $(basename "$ngspice_bundle"); see ngspice/BUILD-INFO.txt)
rust notices     : $( [ -n "$rust_notices" ] && echo "THIRD_PARTY-RUST.txt" || echo "NOT INCLUDED (open release item; not a final release)" )
release platform : yes (docs/release-plan.md section 2)

Verify: sha256sum -c SHA256SUMS.txt (or shasum -a 256 -c SHA256SUMS.txt)
Replace libngspice (LGPLv2.1 section 6): see ngspice/REPLACING-LIBNGSPICE.txt
EOF

# Normalise permissions so the archive does not depend on the builder's umask.
find "$stage" -type d -exec chmod 755 {} +
find "$stage" -type f -exec chmod 644 {} +
chmod 755 "$stage/omnia-app" "$stage/omnia" "$stage/ngspice/omnia-ngspice-worker"
find "$stage/ngspice" -maxdepth 1 -type f -name 'libngspice*' -exec chmod 755 {} +
find "$stage" -exec touch -h -d "@${source_epoch}" {} + 2>/dev/null \
  || find "$stage" -exec touch -h -t "$(date -u -r "$source_epoch" +%Y%m%d%H%M.%S)" {} +

(
  cd "$stage"
  find . -type f ! -name SHA256SUMS.txt | LC_ALL=C sort | sed 's|^\./||' | while IFS= read -r rel; do
    printf '%s  %s\n' "$(sha256_file "$rel")" "$rel"
  done > SHA256SUMS.txt
  chmod 644 SHA256SUMS.txt
  sha256_check SHA256SUMS.txt
)
touch -h -d "@${source_epoch}" "$stage/SHA256SUMS.txt" 2>/dev/null \
  || touch -h -t "$(date -u -r "$source_epoch" +%Y%m%d%H%M.%S)" "$stage/SHA256SUMS.txt"
echo "==> SHA256SUMS.txt verified ($(wc -l < "$stage/SHA256SUMS.txt" | tr -d ' ') files)"

archive="$out_dir/${package_name}.tar.gz"
rm -f "$archive"
if tar --version 2>/dev/null | grep -q 'GNU tar'; then
  (cd "$out_dir" && tar --sort=name --mtime="@${source_epoch}" --owner=0 --group=0 --numeric-owner \
    --format=gnu -cf - "$package_name" | gzip -n > "$archive")
else
  # bsdtar (macOS): no --sort; file order follows the directory walk. Not byte-reproducible.
  (cd "$out_dir" && COPYFILE_DISABLE=1 tar --uid 0 --gid 0 --uname "" --gname "" -cf - "$package_name" | gzip -n > "$archive")
fi
printf '%s  %s\n' "$(sha256_file "$archive")" "$(basename "$archive")" > "$archive.sha256"
echo "==> Archive: $archive"
cat "$archive.sha256"

dmg=""
if [ "$os_tag" = "macos" ]; then
  echo "==> Assembling Omnia.app and macOS disk image (.dmg)"
  dmg_stage="$out_dir/${package_name}-dmg-stage"
  rm -rf "$dmg_stage"
  app="$dmg_stage/Omnia.app"
  mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources/examples" "$dmg_stage/examples"

  install -m 755 "$stage/omnia-app" "$app/Contents/MacOS/omnia-app"
  install -m 755 "$stage/omnia" "$app/Contents/MacOS/omnia"
  cp -R "$stage/ngspice" "$app/Contents/Resources/ngspice"

  [ -f "$REPO_ROOT/brand/omnia.icns" ] || die "brand/omnia.icns not found"
  install -m 644 "$REPO_ROOT/brand/omnia.icns" "$app/Contents/Resources/Omnia.icns"

  for f in README.md QUICKSTART.md LICENSE NOTICE BRAND.md THIRD_PARTY.md BUILD-INFO.txt; do
    install -m 644 "$stage/$f" "$app/Contents/Resources/$f"
  done
  if [ -f "$stage/THIRD_PARTY-RUST.txt" ]; then
    install -m 644 "$stage/THIRD_PARTY-RUST.txt" "$app/Contents/Resources/THIRD_PARTY-RUST.txt"
  fi
  for f in "$stage"/examples/*; do
    install -m 644 "$f" "$app/Contents/Resources/examples/$(basename "$f")"
    install -m 644 "$f" "$dmg_stage/examples/$(basename "$f")"
  done

  # Top-level convenience files in the DMG beside Omnia.app and /Applications symlink.
  ln -s /Applications "$dmg_stage/Applications"
  for f in QUICKSTART.md LICENSE NOTICE THIRD_PARTY.md; do
    install -m 644 "$stage/$f" "$dmg_stage/$f"
  done
  if [ -f "$stage/THIRD_PARTY-RUST.txt" ]; then
    install -m 644 "$stage/THIRD_PARTY-RUST.txt" "$dmg_stage/THIRD_PARTY-RUST.txt"
  fi

  # Omit CFBundleDocumentTypes until omnia-app registers GPUI's Application::on_open_urls
  # handler, otherwise Finder double-clicks launch without opening the clicked .omnia file.
  cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>Omnia</string>
  <key>CFBundleExecutable</key>
  <string>omnia-app</string>
  <key>CFBundleIconFile</key>
  <string>Omnia</string>
  <key>CFBundleIdentifier</key>
  <string>com.reid-engineered.omnia</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Omnia</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${version}</string>
  <key>CFBundleVersion</key>
  <string>${version}</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.developer-tools</string>
  <key>LSMinimumSystemVersion</key>
  <string>${MACOSX_DEPLOYMENT_TARGET}</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
EOF
  chmod 644 "$app/Contents/Info.plist"
  plutil -lint "$app/Contents/Info.plist" >/dev/null

  # Ad-hoc sign the outer bundle without --deep so ngspice/MANIFEST.sha256 stays unmodified
  # (omnia-ngspice-worker and libngspice.dylib are already ad-hoc signed before MANIFEST.sha256).
  # The x86_64 linker does not ad-hoc sign omnia, so sign the nested CLI first.
  codesign --force --sign - "$app/Contents/MacOS/omnia"
  codesign --force --sign - "$app"
  codesign --verify --strict "$app"
  (cd "$app/Contents/Resources/ngspice" && sha256_check MANIFEST.sha256)

  dmg="$out_dir/${package_name}.dmg"
  rm -f "$dmg"
  hdiutil create -volname "Omnia ${version}" -srcfolder "$dmg_stage" \
    -ov -format UDZO -imagekey zlib-level=9 "$dmg" >/dev/null
  printf '%s  %s\n' "$(sha256_file "$dmg")" "$(basename "$dmg")" > "$dmg.sha256"
  echo "==> Disk image: $dmg"
  cat "$dmg.sha256"
fi

if [ "$smoke_test" -eq 1 ]; then
  bash "$SCRIPT_DIR/smoke-test-release.sh" "$archive"
  if [ -n "$dmg" ]; then
    bash "$SCRIPT_DIR/smoke-test-release.sh" "$dmg"
  fi
fi
