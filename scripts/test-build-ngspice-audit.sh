#!/usr/bin/env bash
# Regression checks for the macOS branch of `scripts/build-ngspice.sh --audit` (SD12 / SINV11;
# docs/release-plan.md). Builds small Mach-O fixtures with the system C compiler and asserts that
# the audit fails closed on every case an independent review found it passing:
#
#   - a non-object file;
#   - a dylib linking an external library named like libngspice (the audit once accepted any
#     ".../libngspice*.dylib" because it confused the library's own install name with a
#     dependency);
#   - a dependency whose install name has a space after an allowlisted prefix;
#   - a worker whose dependency leaves /usr/lib through "..";
#   - a worker whose /System/Library dependency ends in "/" (an empty final component);
#
# and that a dylib and an executable linking only libSystem pass. macOS only; elsewhere it prints
# SKIP and exits 0 (the Linux branch audits NEEDED sonames, not paths).
#
# Usage: bash scripts/test-build-ngspice-audit.sh
set -euo pipefail
unset CDPATH

if [ "$(uname -s)" != Darwin ]; then
  echo "SKIP  macOS audit regression checks (not macOS)"
  exit 0
fi

SCRIPT_DIR="$(CDPATH='' cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
AUDIT="$SCRIPT_DIR/build-ngspice.sh"
work="$(mktemp -d "${TMPDIR:-/tmp}/omnia-audit-test.XXXXXX")"
trap 'rm -rf "$work"' EXIT
cd "$work"

cc_q() {
  cc "$@" 2>/dev/null
}

printf 'int dep(void){return 1;}\n' > dep.c
printf 'int dep(void);\nint f(void){return dep();}\n' > lib.c
printf 'int g(void){return 2;}\n' > plain.c
printf 'int dep(void);\nint main(void){return dep() - 1;}\n' > main.c
printf 'int main(void){return 0;}\n' > hello.c

# Good fixtures.
cc_q -dynamiclib -o libngspice.dylib plain.c
cc_q -o omnia-ngspice-worker hello.c

# Bad fixtures.
printf 'not a binary\n' > libngspice-text.dylib
mkdir -p ext space dot
cc_q -dynamiclib -install_name @rpath/libngspice.0.dylib -o ext/libngspice.0.dylib dep.c
cc_q -dynamiclib -o ext/libngspice.dylib lib.c ext/libngspice.0.dylib
cc_q -dynamiclib -install_name "/usr/lib/libSystem.B.dylib extra" -o space/libspace.dylib dep.c
cc_q -dynamiclib -o space/libngspice.dylib lib.c space/libspace.dylib
cc_q -dynamiclib -install_name "/usr/lib/../..$work/dot/libdot.dylib" -o dot/libdot.dylib dep.c
cc_q -o dot/omnia-ngspice-worker main.c dot/libdot.dylib
mkdir -p slash
cc_q -dynamiclib -install_name "/System/Library/Frameworks/CoreFoundation.framework/" -o slash/libslash.dylib dep.c
cc_q -o slash/omnia-ngspice-worker main.c slash/libslash.dylib

failures=0
expect() {
  local want="$1" file="$2" label="$3" rc=0
  bash "$AUDIT" --audit "$file" > "$work/out.log" 2>&1 || rc=$?
  if { [ "$want" = pass ] && [ "$rc" -eq 0 ]; } || { [ "$want" = fail ] && [ "$rc" -ne 0 ]; }; then
    echo "PASS  audit $( [ "$want" = pass ] && echo passes || echo fails ): $label"
  else
    echo "FAIL  audit should $want ($label), exit $rc:"
    sed 's/^/      /' "$work/out.log"
    failures=$((failures + 1))
  fi
}

expect pass libngspice.dylib "dylib linking only libSystem"
expect pass omnia-ngspice-worker "worker linking only libSystem"
expect fail libngspice-text.dylib "non-object file"
expect fail ext/libngspice.dylib "external @rpath/libngspice.0.dylib dependency"
expect fail space/libngspice.dylib "install name '/usr/lib/libSystem.B.dylib extra'"
expect fail dot/omnia-ngspice-worker "worker dependency through /usr/lib/../.."
expect fail slash/omnia-ngspice-worker "worker dependency ending in '/' under /System/Library"

if [ "$failures" -ne 0 ]; then
  echo "macOS audit regression checks: $failures failed"
  exit 1
fi
echo "macOS audit regression checks: all passed"
