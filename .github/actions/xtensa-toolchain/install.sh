#!/usr/bin/env bash
# Installs ldproxy, espup and espup's Xtensa Rust toolchain as
# esp-rs/xtensa-toolchain does, at pinned versions, retrying each step with
# backoff: GitHub's release downloads fail now and then (curl saved an error
# page as the zip and unzip exited with 9; "jwt:expired"), and immediate
# retries fail alike. espup writes its export file to ~/.espup, which the
# cache keeps with the toolchain.
#   HOST, ESPUP_VERSION, LDPROXY_VERSION, TOOLCHAIN_VERSION, TARGETS (env),
#   GITHUB_TOKEN for espup's GitHub API queries.
set -euo pipefail
: "${HOST:?}" "${ESPUP_VERSION:?}" "${LDPROXY_VERSION:?}" "${TOOLCHAIN_VERSION:?}" "${TARGETS:?}"
attempts=${XTENSA_INSTALL_ATTEMPTS:-4}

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

fetch_zip() {  # url, binary
  rm -f "$work/$2.zip"
  curl -fsSL --retry 3 --retry-all-errors --connect-timeout 30 -o "$work/$2.zip" "$1" &&
    unzip -o -q "$work/$2.zip" -d "$HOME/.cargo/bin" &&
    chmod +x "$HOME/.cargo/bin/$2"
}

install_toolchain() {
  # What a failed attempt left.
  rm -rf "$HOME/.rustup/toolchains/esp" "$HOME/.espup" &&
    mkdir -p "$HOME/.espup" &&
    "$HOME/.cargo/bin/espup" install --log-level info --targets "$TARGETS" \
      --toolchain-version "$TOOLCHAIN_VERSION" --export-file "$HOME/.espup/export-esp.sh" &&
    "$HOME/.rustup/toolchains/esp/bin/rustc" --version
}

retry ldproxy fetch_zip "https://github.com/esp-rs/embuild/releases/download/ldproxy-v$LDPROXY_VERSION/ldproxy-$HOST.zip" ldproxy
retry espup fetch_zip "https://github.com/esp-rs/espup/releases/download/v$ESPUP_VERSION/espup-$HOST.zip" espup
"$HOME/.cargo/bin/espup" --version
retry "espup install" install_toolchain
