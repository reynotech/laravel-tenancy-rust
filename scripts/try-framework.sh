#!/bin/sh
# Run the test suite against another laravel-rust release, in a temporary copy of the repository.
#
#   scripts/try-framework.sh 0.1.4                      # SQLite
#   TENANCY_TEST_DB=postgres scripts/try-framework.sh 0.1.4 --features sqlite,postgres
#
# spatie-laravel-package-tools pins `laravel-rust =0.1.0`, so the script also copies that crate
# from the cargo registry and loosens its pin in the copy. Nothing in this repository changes.
set -eu

version="${1:?usage: scripts/try-framework.sh <laravel-rust version> [cargo test args]}"
shift
[ "$#" -gt 0 ] || set -- --features sqlite

root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/tenancy-try-XXXXXX")"
echo "working copy: $work"

(cd "$root" && tar --exclude=target --exclude=.git -cf - .) | tar -xf - -C "$work"

cargo fetch --manifest-path "$root/Cargo.toml" >/dev/null
spatie="$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/spatie-laravel-package-tools-* | sort | tail -n 1)"
cp -R "$spatie" "$work/spatie-patched"

perl -pi -e "s/version = \"=0\.1\.0\"/version = \"=$version\"/" "$work/spatie-patched/Cargo.toml"
perl -pi -e "s/(package = \"laravel-rust(-database)?\", version = )\"=0\.1\.0\"/\$1\"=$version\"/; s/^spatie-laravel-package-tools = \{ version = \"[^\"]*\"/spatie-laravel-package-tools = { path = \"spatie-patched\"/" "$work/Cargo.toml"
rm -f "$work/Cargo.lock"

cd "$work"
cargo test "$@"
