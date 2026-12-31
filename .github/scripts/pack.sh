#!/usr/bin/env bash
# pack.sh <folder>: put the program for this kind of processor, which needs no
# libraries, into <folder>/task-window-<processor>-linux.tar.gz.
set -euo pipefail
cd "$(dirname "$0")/../.."

name=task-window-$(uname -m)-linux
mkdir -p "$1"
target=$(realpath "$1")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

nix build .#static --print-build-logs --no-update-lock-file --out-link "$work/result"
mkdir "$work/$name"
install -m 755 "$work/result/bin/task-window" "$work/$name/"
install -m 644 LICENSE README.md "$work/$name/"
"$work/$name/task-window" --version
tar -czf "$target/$name.tar.gz" --sort=name --owner=0 --group=0 -C "$work" "$name"
(cd "$target" && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
