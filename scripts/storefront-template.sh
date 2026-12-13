#!/usr/bin/env bash
# Writes the shop to start from (`storefront/`) as a crate that stands on its
# own, outside this workspace: what the template repository holds, so that a
# merchant starts a shop from it without cloning the platform (#865).
#
#   scripts/storefront-template.sh <dir> [--tag <tag> | --rev <commit>]
#                                         [--local] [--check]
#
# <dir> is made, or must hold nothing besides a `.git` (the clone of the
# template repository a release writes into). It receives the files of
# `storefront/` that git tracks, the ones of `storefront/template/` at its
# root (README, Dockerfile, ignore files, the workflow), a `Cargo.toml` that
# names every version itself and a `Cargo.lock` holding the versions this
# workspace was tested with.
#
# The manifest is rewritten line by line: the path to `timada-storefront`
# becomes this repository on GitHub at a tag, from which cargo takes the
# library and the crates of the workspace it depends on; a
# `name.workspace = true` becomes what the workspace's manifest says for
# that name. A line it cannot rewrite stops the script, as does one of the
# workspace's it cannot copy.
#
# --tag names the release the shop builds on: `v` and the version of
# `storefront/Cargo.toml` by default, the tag a release has just made.
# --rev names a commit instead, to try the whole of it on one that is on
# GitHub and not yet released.
#
# --check builds the crate and runs its tests where it was written.
#
# --local is for trying it on work that is not on GitHub: the library is
# taken from this checkout, the manifest staying as a release writes it. No
# `Cargo.lock` is left then: it would name this checkout's directories.
set -euo pipefail
cd "$(dirname "$0")/.."
root="$PWD"

# Where cargo takes the library from, outside the workspace.
repository="https://github.com/timayz/timada"

out=""
at=""
local_crates=0
check=0
while [ "$#" -gt 0 ]; do
  case "$1" in
    --tag | --rev)
      if [ -z "${2:-}" ]; then
        echo "$1 needs a value" >&2
        exit 1
      fi
      at="${1#--} = \"$2\""
      shift
      ;;
    --local) local_crates=1 ;;
    --check) check=1 ;;
    -*) echo "unknown option: $1" >&2; exit 1 ;;
    *) out="$1" ;;
  esac
  shift
done
if [ -z "$out" ]; then
  echo "usage: scripts/storefront-template.sh <dir> [--tag <tag> | --rev <commit>] [--local] [--check]" >&2
  exit 1
fi
if [ -z "$at" ]; then
  version="$(sed -nE 's/^version = "([^"]+)"$/\1/p' storefront/Cargo.toml | head -n 1)"
  at="tag = \"v$version\""
fi

mkdir -p "$out"
out="$(cd "$out" && pwd)"
case "$out/" in
  "$root"/*)
    # Inside the workspace, cargo would take the crate for a member of it.
    echo "$out is inside this checkout: name a directory outside it" >&2
    exit 1
    ;;
esac
if [ -n "$(ls -A "$out" | grep -vx '.git' || true)" ]; then
  echo "$out is not empty" >&2
  exit 1
fi

# The tracked files only: a local database or settings file beside them
# stays here.
git ls-files -z storefront | while IFS= read -r -d '' file; do
  case "$file" in
    storefront/Cargo.toml) continue ;;
    storefront/template/*) to="${file#storefront/template/}" ;;
    *) to="${file#storefront/}" ;;
  esac
  mkdir -p "$out/$(dirname "$to")"
  cp -P "$file" "$out/$to"
done

# One line of the workspace's manifest: `name = …` under [section].
workspace_line() {
  awk -v section="[$1]" -v name="$2" '
    $0 == section { inside = 1; next }
    /^\[/ { inside = 0 }
    inside && index($0, name " = ") == 1 { print; found = 1 }
    END { exit !found }
  ' Cargo.toml
}

{
  section=""
  while IFS= read -r line; do
    case "$line" in
      "["*) section="$line" ;;
    esac
    case "$line" in
      *.workspace\ =\ true)
        name="${line%.workspace = true}"
        if [ "$section" = "[package]" ]; then
          from="workspace.package"
        else
          from="workspace.dependencies"
        fi
        if ! workspace_line "$from" "$name"; then
          echo "storefront/Cargo.toml: the workspace has no '$name' under [$from]" >&2
          exit 1
        fi
        ;;
      timada-storefront\ =\ *path\ =\ \"../crates/storefront\"*)
        # The tag says which version: a version beside it would only be
        # one more thing to raise.
        printf 'timada-storefront = { git = "%s", %s }\n' "$repository" "$at"
        ;;
      *) printf '%s\n' "$line" ;;
    esac
  done <storefront/Cargo.toml

  # The workspace's release profile, which a crate outside it no longer has.
  printf '\n'
  awk '
    /^\[profile\.release\]$/ { inside = 1; print; found = 1; next }
    /^\[/ { inside = 0 }
    inside && NF { print }
    END { exit !found }
  ' Cargo.toml
} >"$out/Cargo.toml"

if grep -nE 'workspace|path = "\.\.' "$out/Cargo.toml" >&2; then
  echo "storefront/Cargo.toml: the lines above still lean on the workspace" >&2
  exit 1
fi

# The versions the workspace was tested with: cargo keeps the entries the
# crate uses, drops the others and writes the `timada-*` ones anew, which
# the workspace's lock file names without saying where they come from.
cp Cargo.lock "$out/Cargo.lock"

cargo_args=()
if [ "$local_crates" = 1 ]; then
  # The library alone: from this checkout it finds the crates beside it.
  cargo_args+=(--config "patch.'$repository'.timada-storefront.path=\"$root/crates/storefront\"")
fi

cd "$out"
cargo "${cargo_args[@]}" metadata --format-version 1 >/dev/null
if [ "$check" = 1 ]; then
  cargo "${cargo_args[@]}" build --locked
  cargo "${cargo_args[@]}" test --locked
fi
if [ "$local_crates" = 1 ]; then
  rm Cargo.lock
fi
echo "the shop to start from is in $out" >&2
