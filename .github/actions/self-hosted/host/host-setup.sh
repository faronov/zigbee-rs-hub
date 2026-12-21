#!/usr/bin/env bash
# The self-hosted build host, set up from a checkout on any machine that
# reaches it over ssh (docs/ci.md, "The self-hosted build host"):
#
#   host-setup.sh install          # the runners' unit, the cache's prune timer
#   host-setup.sh register 1 2 3   # (re-)register runners alexx-pc-N (needs gh, repository admin)
#   host-setup.sh status           # runners, timer, cache size
#
# HOST (default alexx@192.168.11.86), REPO (default faronov/zigbee-rs-hub).
# Everything is the host user's: systemd --user units (lingering on), no sudo.
set -euo pipefail
HOST="${HOST:-alexx@192.168.11.86}"
REPO="${REPO:-faronov/zigbee-rs-hub}"
here="$(cd "$(dirname "$0")" && pwd)"
ssh_() { ssh -o BatchMode=yes "$HOST" "$@"; }

case "${1:-}" in
  install)
    ssh_ 'mkdir -p ~/gh-runners ~/ci-cache ~/.config/systemd/user'
    scp -q -o BatchMode=yes "$here/prune.sh" "$HOST:gh-runners/prune.sh"
    scp -q -o BatchMode=yes "$here/gh-runner@.service" "$here/zrh-ci-prune.service" "$here/zrh-ci-prune.timer" \
      "$HOST:.config/systemd/user/"
    ssh_ 'chmod +x ~/gh-runners/prune.sh && systemctl --user daemon-reload &&
      systemctl --user enable --now zrh-ci-prune.timer && systemctl --user list-timers zrh-ci-prune.timer --no-pager'
    ;;
  register)
    shift
    [ $# -gt 0 ] || { echo "register which runners (1 2 3)?" >&2; exit 2; }
    for n in "$@"; do
      token=$(gh api -X POST "repos/$REPO/actions/runners/registration-token" -q .token)
      # The runner's release: the archive in ~/gh-runners/dl (r.tgz), else the latest one.
      ssh_ "set -e
        cd ~/gh-runners
        if [ ! -f dl/r.tgz ]; then
          mkdir -p dl
          v=\$(curl -fsSL https://api.github.com/repos/actions/runner/releases/latest | sed -n 's/.*\"tag_name\": \"v\\(.*\\)\".*/\\1/p')
          curl -fsSL -o dl/r.tgz https://github.com/actions/runner/releases/download/v\$v/actions-runner-linux-x64-\$v.tar.gz
        fi
        systemctl --user stop gh-runner@$n 2>/dev/null || true
        rm -rf zrh-$n && mkdir zrh-$n && tar xzf dl/r.tgz -C zrh-$n
        cd zrh-$n
        ./config.sh --unattended --replace --url https://github.com/$REPO --token $token \
          --name alexx-pc-$n --labels zrh-build --work _work
        systemctl --user enable --now gh-runner@$n"
    done
    ;;
  status)
    gh api "repos/$REPO/actions/runners" -q '.runners[] | "\(.name) \(.status) busy=\(.busy) \([.labels[].name] | join(","))"'
    ssh_ 'systemctl --user --no-pager list-units "gh-runner@*" zrh-ci-prune.timer; du -sh ~/ci-cache/* 2>/dev/null; df -h ~/ci-cache | tail -1'
    ;;
  *)
    sed -n '2,12p' "$0"
    exit 2
    ;;
esac
