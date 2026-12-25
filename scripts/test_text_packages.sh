#!/usr/bin/env bash
# Compile exactly the packaged targets without the checkout's demo fonts.
# Run from the workspace root. Test local versions of sibling packages
# together before any of them needs to be published to crates.io.
set -euo pipefail

target=${CARGO_TARGET_DIR:-target}
mkdir -p "$target"
target=$(cd "$target" && pwd)
staging=$(mktemp -d "$target/text-packages.XXXXXXXX")
trap 'rm -rf "$staging"' EXIT

cargo package --offline --allow-dirty --no-verify --exclude-lockfile \
  -p lambda-rs -p lambda-rs-platform -p lambda-rs-args \
  -p lambda-rs-logging -p lambda-rs-profiler --target-dir "$staging"
cp Cargo.lock "$staging/"
cat > "$staging/Cargo.toml" <<'WORKSPACE'
[workspace]
members = ["lambda-rs-*"]
resolver = "2"

[patch.crates-io]
WORKSPACE

for package in "$staging"/package/*.crate; do
  tar -xzf "$package" -C "$staging"
  directory=$(basename "$package" .crate)
  name=${directory%-*}
  printf '%s = { path = "%s" }\n' "$name" "$directory" >> "$staging/Cargo.toml"
done

if find "$staging" \( -name '*.ttf' -o -name '*.otf' -o -name text_rendering \) \
    -print -quit | grep -q .; then
  echo "Unexpected demo fonts or checkout-only text benchmark in package" >&2
  exit 1
fi

# The extracted manifests use registry-style dependencies. Only the local
# sibling crates above are overridden. Reuse the checkout's compiled dependencies.
export CARGO_TARGET_DIR="$target"
cd "$staging"
cargo check --offline -p lambda-rs -p lambda-rs-platform --all-targets \
  --features lambda-rs/text,lambda-rs-platform/text
cargo test --offline -p lambda-rs --features text --doc text
