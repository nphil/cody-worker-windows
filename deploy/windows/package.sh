#!/bin/sh
# Builds, on Linux, the folder that setup.ps1 installs from:
#   deploy/windows/package.sh [FOLDER]     (default: target/windows)
# The small window's page (web/dist) is carried inside the program: build it first, or the stand-in is carried.
# CODY_WORKER_VERSION sets the version the program says.
set -eu

root=$(cd "$(dirname "$0")/../.." && pwd)
out=${1:-$root/target/windows}
target=x86_64-pc-windows-gnu

cargo zigbuild --manifest-path "$root/Cargo.toml" --release --locked -p windows-program --target "$target"

# Microsoft's WebView2 loader comes with the crate that wraps WebView2.
loader=$(cargo metadata --manifest-path "$root/Cargo.toml" --format-version 1 --locked --filter-platform "$target" |
	tr ',' '\n' | sed 's#\\\\#/#g' | sed -n 's/.*"manifest_path":"\(.*webview2-com-sys[^"]*\)\/Cargo\.toml".*/\1/p' | head -n 1)

mkdir -p "$out"
cp "${CARGO_TARGET_DIR:-$root/target}/$target/release/cody-worker.exe" \
	"$loader/x64/WebView2Loader.dll" \
	"$root/deploy/windows/setup.ps1" \
	"$root/deploy/windows/control.ps1" \
	"$out/"
ls -l "$out"
