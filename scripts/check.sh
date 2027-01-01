#!/usr/bin/env bash
# Runs every check. Run `cargo fmt --all` first to fix formatting.
set -euo pipefail
cd "$(dirname "$0")/.."

install="cargo install --locked cargo-deny@0.22.2 typos-cli@1.53.0"
for tool in cargo-deny typos; do
  command -v "$tool" > /dev/null || { echo "Missing $tool. Install the tools with: $install"; exit 1; }
done

skipped=
skip() {
  echo "Skipped $1"
  skipped=", except the skipped ones above"
}

# Fail on warnings in these crates, not in dependencies.
export CARGO_BUILD_WARNINGS=deny

# The checks use --locked, so Cargo.lock must exist and be committed.
[ -f Cargo.lock ] || cargo generate-lockfile

cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked
cargo test --workspace --all-features --locked

# The generated code runs against a database of its own, which is deleted afterwards.
if command -v initdb > /dev/null && command -v pg_ctl > /dev/null; then
  db=$(mktemp -d)
  trap 'pg_ctl -D "$db/data" -m immediate stop > /dev/null; rm -rf "$db"' EXIT
  export LC_ALL=C
  initdb -D "$db/data" -U postgres -A trust -E UTF8 > /dev/null
  pg_ctl -D "$db/data" -o "-c listen_addresses='' -k $db" -l "$db/log" -w start > /dev/null
  psql -q -v ON_ERROR_STOP=1 -h "$db" -U postgres -f cli/example/schema.sql
  DATABASE_URL="postgres:///postgres?host=$db&user=postgres" \
    cargo test -p iskele-cli -p iskele-example-library --locked -- --ignored
else
  skip "the tests of the generated code; they need PostgreSQL (initdb, pg_ctl and psql)"
fi

cargo doc --workspace --no-deps --all-features --locked
# Its own folder: in the shared one, the next `cargo test` runs the old program.
cargo package --workspace --exclude iskele-example-library --locked --allow-dirty --quiet --target-dir target/package-check
cargo deny check
typos

# The oldest supported Rust, if that toolchain is installed.
msrv=$(sed -n 's/^rust-version = "\(.*\)"/\1/p' Cargo.toml)
if rustup toolchain list | grep -q "^$msrv"; then
  cargo "+$msrv" check --workspace --locked --all-targets --all-features
else
  skip "the Rust $msrv check; install it with: rustup toolchain install $msrv --profile minimal"
fi
# In CI nobody reads the line above.
[ -z "$skipped" ] || [ -z "${CI:-}" ] || exit 1
echo "All checks passed$skipped."
