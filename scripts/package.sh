#!/usr/bin/env sh
# Build an installable blender-mesh package (macOS/Linux):
#   scripts/package.sh            -> target/blender-mesh-<version>-local.tar.gz
#   mesh-llm plugins install --archive target/blender-mesh-<version>-local.tar.gz --name blender-mesh --version <version>
# An installed package (rather than a [[plugin]] command) is what gives the
# plugin its "Render jobs" page in the mesh-llm console.
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' plugin.toml | head -1)
cargo build --release
root=target/package/blender-mesh
rm -rf target/package
mkdir -p "$root/bundle"
cp target/release/blender-mesh "$root/blender-mesh"
cp plugin.toml "$root/plugin.toml"
cp bundle/register-mesh-plugin-ui.js "$root/bundle/register-mesh-plugin-ui.js"
target/release/blender-mesh --print-package-manifest > "$root/plugin-manifest.json"
archive="target/blender-mesh-$version-local.tar.gz"
tar -C target/package -czf "$archive" blender-mesh
echo "$archive"
