#!/usr/bin/env bash
# The release set is the one an earlier job of the run made (hub-release.yml):
#
#   SUMS=<SHA-256 of DIR/SHA256SUMS> tools/check-release-set.sh DIR
#
# SUMS is that job's output, so it comes apart from the artifact DIR was
# downloaded from. Fails unless it is given and is the SHA-256 of
# DIR/SHA256SUMS, and DIR holds exactly the files listed there, each with its
# SHA-256. `sign` runs it before the step that has the release key;
# `docker-push` and `publish` before they lay the signature's files over the
# set (signing adds lines to SHA256SUMS).
set -euo pipefail
dir=${1:?usage: SUMS=SHA256 $0 DIR}
fail() { echo "::error::$dir is not the recorded release set: $1" >&2; exit 1; }
[[ "${SUMS:-}" =~ ^[0-9a-f]{64}$ ]] || fail "no SHA-256 of its SHA256SUMS was recorded"
[ -f "$dir/SHA256SUMS" ] || fail "no SHA256SUMS"
[ "$(sha256sum "$dir/SHA256SUMS" | cut -d' ' -f1)" = "$SUMS" ] || fail "SHA256SUMS differs"
(cd "$dir" && sha256sum -c --quiet SHA256SUMS >&2) || fail "a file differs"
diff <(cut -c67- "$dir/SHA256SUMS" | LC_ALL=C sort) <(find "$dir" -mindepth 1 ! -path "$dir/SHA256SUMS" | sed "s|^$dir/||" | LC_ALL=C sort) >&2 \
  || fail "it holds other files than its SHA256SUMS lists"
echo "$dir: the recorded release set ($SUMS)"
