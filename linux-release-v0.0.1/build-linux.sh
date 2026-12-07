#!/usr/bin/env bash
set -euo pipefail

target="${1:-x86_64-unknown-linux-gnu}"
repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$repo_root"

cargo build --release --target "$target"
mkdir -p dist
install -m 0755 "target/$target/release/acidify-browser" dist/acidify-browser
printf 'Built Linux executable: %s\n' "$repo_root/dist/acidify-browser"
