#!/usr/bin/env bash
# Package the VS Code extension once per platform, each with that platform's jsonvet from the
# release archives in DIR, as editors/vscode/jsonvet-<platform>-<version>.vsix. Run it after
# `just vsix`, which builds the bundle these packages share.
#
# Usage: scripts/vsix-platforms.sh DIR
#
# The registries serve each editor its platform's package. On linux-armhf and web, Open VSX serves
# the universal package from `just vsix`, which runs jsonvet from PATH; the Marketplace gets only
# the platform packages (release.yml says why).
set -euo pipefail

dir=$(realpath "$1")
cd "$(dirname "$0")/../editors/vscode"

# VS Code platform:Rust target. The gnu builds need glibc 2.28, as VS Code itself does.
platforms=(
  linux-x64:x86_64-unknown-linux-gnu
  linux-arm64:aarch64-unknown-linux-gnu
  alpine-x64:x86_64-unknown-linux-musl
  alpine-arm64:aarch64-unknown-linux-musl
  darwin-x64:x86_64-apple-darwin
  darwin-arm64:aarch64-apple-darwin
  win32-x64:x86_64-pc-windows-msvc
  win32-arm64:aarch64-pc-windows-msvc
)

trap 'rm -rf bin' EXIT
for pair in "${platforms[@]}"; do
  platform=${pair%%:*}
  target=${pair#*:}
  rm -rf bin
  mkdir bin
  if [[ $target == *windows* ]]; then
    unzip -q "$dir/jsonvet-$target.zip" jsonvet.exe -d bin
  else
    # -m: the archive's mtime is 0, which the .vsix's zip format cannot hold, so it lands as 2098.
    tar -xmzf "$dir/jsonvet-$target.tar.gz" -C bin jsonvet
  fi
  pnpm exec vsce package --no-dependencies --skip-license --allow-unused-files-pattern --target "$platform"
done
