#!/bin/sh
# Installs the committed revision as ~/.local/bin/forge and keeps the one it replaces.
set -eu
cd "$(dirname "$0")/.."
[ -z "$(git status --porcelain)" ] || { echo "Commit first: the install is named after the revision." >&2; exit 1; }
build=$(git rev-parse --short=7 HEAD)
home="$HOME/.local/share/forge"
link="$HOME/.local/bin/forge"
if [ -e "$link" ] && [ "$(readlink "$link")" != "$home/current/forge" ]; then
    echo "$link exists and is not Forge's; leaving it alone." >&2
    exit 1
fi
FORGE_BUILD=$build cargo build --release --locked
mkdir -p "$home/releases/$build" "$HOME/.local/bin"
install -m 755 target/release/forge "$home/releases/$build/forge"
if [ -L "$home/current" ] && [ "$(readlink "$home/current")" != "releases/$build" ]; then
    ln -sfn "$(readlink "$home/current")" "$home/previous"
fi
ln -sfn "releases/$build" "$home/current"
ln -sfn "$home/current/forge" "$link"
"$link" --version
"$link" status
