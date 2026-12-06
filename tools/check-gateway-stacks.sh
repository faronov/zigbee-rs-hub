#!/usr/bin/env bash
# The gateway firmware's stacks (firmware/gateway, every board's image),
# checked on a built ELF with tools/stack-check.py:
#
# - the ESP-IDF main task (CONFIG_ESP_MAIN_TASK_STACK_SIZE of
#   firmware/gateway/sdkconfig.defaults): it runs the start-up and then the
#   console for good. 0.5.0 started the hub on it, and on the EZSP backend
#   the start (the coordinator's closure, the ASH/EZSP host) overflowed its
#   8 KiB: the hub now starts on a thread of its own
#   (`zrh_gateway::hub::start_joined`). Started on the main task again, the
#   check fails;
# - that thread (`hub::START_STACK`, firmware/gateway/src/hub.rs), with the
#   backends' coordinator closures that `App::start_backend` calls through
#   a `Box<dyn FnOnce>` (from `zrh_gateway::hub::start_app`), one per
#   backend the image links: EZSP's and ZNP's start their worker and a
#   watchdog, ZRHP's subscribes to the host core;
# - the network thread (`net::NET_STACK`, firmware/gateway/src/net.rs):
#   Ethernet, the Wi-Fi station and the setup access point, and between
#   its turns the captive DNS and the hub's mDNS name (`zrh_espapp::names`,
#   no task of their own).
#
#   tools/check-gateway-stacks.sh <xtensa objdump> <elf>
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
main=$(sed -n 's/^CONFIG_ESP_MAIN_TASK_STACK_SIZE=\([0-9]*\)$/\1/p' "$here/../firmware/gateway/sdkconfig.defaults")
start=$(sed -n 's/^pub const START_STACK: usize = \([0-9]*\) \* 1024;$/\1/p' "$here/../firmware/gateway/src/hub.rs")
net=$(sed -n 's/^pub const NET_STACK: usize = \([0-9]*\) \* 1024;$/\1/p' "$here/../firmware/gateway/src/net.rs")
if [ -z "$main" ] || [ -z "$start" ] || [ -z "$net" ]; then
  echo "main task stack ($main), START_STACK ($start) or NET_STACK ($net) not found"
  exit 2
fi
# One coordinator closure per backend the image links (its coordinator's
# vtable is there), each required then: an EZSP image links ZRHP too, and
# the ZRHP closure must not stand in for a renamed EZSP one.
app='zrh_gateway::hub::start_app'
python3 "$here/stack-check.py" "$1" "$2" \
  --task "main=$main:main_task" \
  --task "hub-start=$((start * 1024)):zrh_gateway::hub::start_thread" \
  --task "net=$((net * 1024)):zrh_gateway::net::net_thread" \
  --dyn-if 'EzspCoordinator as hub_coord::coord::Coordinator' \
    "$app=hub_ezsp::&hub_coord::watchdog::Watchdog::start&hub_coord::thread::spawn_boxed" \
  --dyn-if 'ZnpCoordinator as hub_coord::coord::Coordinator' \
    "$app=hub_znp::&hub_coord::watchdog::Watchdog::start&hub_coord::thread::spawn_boxed" \
  --dyn-if 'ZrhpCoordinator as hub_coord::coord::Coordinator' \
    "$app=hub_ncp::lifecycle::Hub::subscribe_into&hub_coord::thread::spawn_boxed"
