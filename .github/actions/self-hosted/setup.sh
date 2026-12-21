#!/usr/bin/env bash
# A job's setup on the self-hosted build host (action.yml; docs/ci.md, "The
# self-hosted build host"). Everything lives under $ZRH_CI_CACHE/<runner>:
#   home/          HOME of the job: .rustup, .cargo (registry, rustup's
#                  proxies, espup, ldproxy), .espup (Xtensa Rust and its LLVM)
#   venv/          pip's environment (PEP 668: no system pip), on PATH last;
#   shims/         pip and pip3 of that venv, on PATH first
#   embuild/       ESP-IDF v5.5 and its tools (the workspace's .embuild)
#   embuild-s31/   ESP-IDF v6.1 (firmware/s31hub/.embuild)
#   jobs/<job>/    the job's build trees between its runs (save.sh)
# and $ZRH_CI_CACHE/ccache is shared by the runners. One job at a time per
# runner, so nothing here is shared by two jobs at once but ccache (which
# locks) and jobs/ (flock against prune.sh).
set -euo pipefail
: "${JOB:?}" "${RUNNER_NAME:?}" "${GITHUB_WORKSPACE:?}" "${GITHUB_ENV:?}" "${GITHUB_PATH:?}"

cache="${ZRH_CI_CACHE:-$HOME/ci-cache}"
r="$cache/$RUNNER_NAME"
home="$r/home"
ws="$GITHUB_WORKSPACE"
mkdir -p "$home" "$r/jobs" "$r/embuild" "$r/embuild-s31" "$r/shims" "$cache/ccache"

# What the previous job of this runner left in the workspace (it moved its
# build trees out; a job killed before its save step loses them here).
git -C "$ws" clean -ffdxq

# The runner's ESP-IDF installs, where esp-idf-sys looks (the workspace's .embuild).
ln -sfn "$r/embuild" "$ws/.embuild"
ln -sfn "$r/embuild-s31" "$ws/firmware/s31hub/.embuild"

# This job's build trees, at the paths they were built at.
dst="$r/jobs/$JOB"
exec 9>"$dst.lock"
flock 9
restored=0
if [ -f "$dst/paths" ]; then
  while read -r p; do
    [ -n "$p" ] && [ -d "$dst/tree/$p" ] || continue
    rm -rf "${ws:?}/$p"
    mkdir -p "$(dirname "$ws/$p")"
    mv "$dst/tree/$p" "$ws/$p"
    restored=$((restored + 1))
  done <"$dst/paths"
fi
rm -rf "$dst"
exec 9>&-
echo "build trees of $JOB on $RUNNER_NAME: $restored restored"

export HOME="$home" CARGO_HOME="$home/.cargo" RUSTUP_HOME="$home/.rustup"
if [ ! -x "$CARGO_HOME/bin/rustup" ]; then
  curl --proto '=https' --tlsv1.2 -sSf --retry 3 https://sh.rustup.rs |
    sh -s -- -y --no-modify-path --profile minimal --default-toolchain none
fi
# As on a GitHub-hosted runner: the latest stable, the default (an image job
# makes Xtensa Rust the default for itself).
"$CARGO_HOME/bin/rustup" toolchain install stable --profile minimal --no-self-update
"$CARGO_HOME/bin/rustup" default stable

[ -x "$r/venv/bin/pip" ] || python3 -m venv "$r/venv"
for pip in pip pip3; do
  printf '#!/bin/sh\nexec "%s" "$@"\n' "$r/venv/bin/pip" >"$r/shims/$pip"
  chmod +x "$r/shims/$pip"
done

{
  echo "HOME=$home"
  echo "CARGO_HOME=$CARGO_HOME"
  echo "RUSTUP_HOME=$RUSTUP_HOME"
  # The venv's console scripts (esptool) last: its python3 must not shadow
  # the system's (ESP-IDF refuses to make its environment from a venv).
  echo "PATH=$PATH:$r/venv/bin"
  echo "PIP_DISABLE_PIP_VERSION_CHECK=1"
  # ESP-IDF's C through ccache in every image job here.
  echo "CCACHE_DIR=$cache/ccache"
  echo "CCACHE_MAXSIZE=${ZRH_CI_CCACHE_MAX:-20G}"
  echo "CCACHE_BASEDIR=$ws"
  echo "CMAKE_C_COMPILER_LAUNCHER=ccache"
  echo "CMAKE_CXX_COMPILER_LAUNCHER=ccache"
} >>"$GITHUB_ENV"
{
  echo "$r/shims"
  echo "$CARGO_HOME/bin"
} >>"$GITHUB_PATH"
df -h "$cache" | tail -1
