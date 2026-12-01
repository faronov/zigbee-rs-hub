#!/usr/bin/env bash
# Installs ldproxy, espup and espup's Xtensa Rust toolchain as
# esp-rs/xtensa-toolchain does, at pinned versions, retrying each step with
# backoff: GitHub's release downloads fail now and then (curl saved an error
# page as the zip and unzip exited with 9; "jwt:expired"), and immediate
# retries fail alike. Each zip is checked against its pinned SHA-256
# before it is unpacked; a mismatch fails at once (not retried). espup
# writes its export file to ~/.espup, which the cache keeps with the
# toolchain.
#   HOST, ESPUP_VERSION, LDPROXY_VERSION, TOOLCHAIN_VERSION, TARGETS (env),
#   GITHUB_TOKEN for espup's GitHub API queries.
set -euo pipefail
: "${HOST:?}" "${ESPUP_VERSION:?}" "${LDPROXY_VERSION:?}" "${TOOLCHAIN_VERSION:?}" "${TARGETS:?}"
attempts=${XTENSA_INSTALL_ATTEMPTS:-4}

# SHA-256 of the release zips, per <binary>-<version>-<host>. espup's are
# the asset digests GitHub records for its release; ldproxy's release
# predates those, its are of the zips as published. A new version or host
# needs its line here.
pinned_sha256() {
  case "$1" in
    espup-0.19.0-x86_64-unknown-linux-gnu) echo e7ebeaa9085a9a4c0d4eedb6cd4d6e030d9a17c64c3534004f7b444dc5212a5e ;;
    espup-0.19.0-aarch64-unknown-linux-gnu) echo 6c2c754afc64b52ebc3fbf0701aa6a5c7322b781f30b2957c9fee2a1ec8d8a2d ;;
    ldproxy-0.3.2-x86_64-unknown-linux-gnu) echo fb7792b951ef5540bea3d840b6f38545dc202f78fcd73009d384c14c3f0a1ad2 ;;
    ldproxy-0.3.2-aarch64-unknown-linux-gnu) echo 4921860cc83a42bbc80d5b7090b5fac4b7b12ed7d133547bd888adb96700075c ;;
    *) return 1 ;;
  esac
}
espup_sha256=$(pinned_sha256 "espup-$ESPUP_VERSION-$HOST") ||
  { echo "::error::no pinned SHA-256 for espup $ESPUP_VERSION ($HOST) in $0"; exit 1; }
ldproxy_sha256=$(pinned_sha256 "ldproxy-$LDPROXY_VERSION-$HOST") ||
  { echo "::error::no pinned SHA-256 for ldproxy $LDPROXY_VERSION ($HOST) in $0"; exit 1; }

# retry <what> <command...>: up to $attempts runs, 20 s, 40 s, 80 s apart.
retry() {
  local what=$1 n=1 delay=20
  shift
  until "$@"; do
    if [ "$n" -ge "$attempts" ]; then
      echo "::error::$what failed $n times"
      return 1
    fi
    echo "::warning::$what failed (attempt $n of $attempts), retrying in ${delay}s"
    sleep "$delay"
    n=$((n + 1)) delay=$((delay * 2))
  done
}

work="${RUNNER_TEMP:?}/xtensa-toolchain"
mkdir -p "$work" "$HOME/.cargo/bin"

download() {  # url, file
  rm -f "$2"
  curl -fsSL --retry 3 --retry-all-errors --connect-timeout 30 -o "$2" "$1"
}

# install_zip <binary> <url> <sha256>: download (retried), check, unpack into ~/.cargo/bin.
install_zip() {
  local zip="$work/$1.zip" actual
  retry "$1 download" download "$2" "$zip"
  actual=$(sha256sum "$zip" | cut -d' ' -f1)
  if [ "$actual" != "$3" ]; then
    echo "::error::$1: SHA-256 mismatch for $2: got $actual, pinned $3"
    exit 1
  fi
  echo "$1: SHA-256 $actual (pinned)"
  unzip -o -q "$zip" -d "$HOME/.cargo/bin"
  chmod +x "$HOME/.cargo/bin/$1"
}

install_toolchain() {
  # What a failed attempt left.
  rm -rf "$HOME/.rustup/toolchains/esp" "$HOME/.espup" &&
    mkdir -p "$HOME/.espup" &&
    "$HOME/.cargo/bin/espup" install --log-level info --targets "$TARGETS" \
      --toolchain-version "$TOOLCHAIN_VERSION" --export-file "$HOME/.espup/export-esp.sh" &&
    "$HOME/.rustup/toolchains/esp/bin/rustc" --version
}

install_zip ldproxy "https://github.com/esp-rs/embuild/releases/download/ldproxy-v$LDPROXY_VERSION/ldproxy-$HOST.zip" "$ldproxy_sha256"
install_zip espup "https://github.com/esp-rs/espup/releases/download/v$ESPUP_VERSION/espup-$HOST.zip" "$espup_sha256"
"$HOME/.cargo/bin/espup" --version
retry "espup install" install_toolchain
