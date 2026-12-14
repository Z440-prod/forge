#!/bin/sh
# Swaps the current and previous releases. `scripts/rollback.sh --uninstall` removes the command.
set -eu
home="$HOME/.local/share/forge"
if [ "${1:-}" = "--uninstall" ]; then
    [ "$(readlink "$HOME/.local/bin/forge")" = "$home/current/forge" ] && rm "$HOME/.local/bin/forge"
    echo "Removed the forge command. Releases stay in $home; sessions stay in ~/.local/state/forge."
    exit 0
fi
# `scripts/rollback.sh e4e0cee` switches to a named release.
if [ -n "${1:-}" ]; then
    [ -x "$home/releases/$1/forge" ] || { echo "No release $1 in $home/releases." >&2; exit 1; }
    ln -sfn "$(readlink "$home/current")" "$home/previous"
    ln -sfn "releases/$1" "$home/current"
    "$home/current/forge" --version
    exit 0
fi
[ -L "$home/previous" ] || { echo "There is no previous release." >&2; exit 1; }
current=$(readlink "$home/current")
ln -sfn "$(readlink "$home/previous")" "$home/current"
ln -sfn "$current" "$home/previous"
"$home/current/forge" --version
"$home/current/forge" status
