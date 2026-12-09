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
#   no task of their own);
# - the application thread (`hub_app::app::app_thread`), with the
#   `app_stack` of the resource profile the image runs its app with
#   (crates/hub-core/src/resources.rs): `psram` (zrh-donglem, zrh-zbbp:
#   their app runs only with PSRAM), `no-psram` (zrh-slzb06) or `lite`
#   (zrh-lite, zrh-lite-znp, zrh-gw90). 0.6.0's ran past the end of the
#   lite edition's 28 KiB into the heap below it (the ZNP coordinator, the
#   ZNP worker's task) on the AVATTO GW90-TI: after a catalog commit, the
#   device's definition was decoded 33 KB deep as it was resolved again;
# - the ZNP backend's worker thread (`hub::ZNP_WORKER_STACK`) and the
#   EZSP backend's (its `worker_stack` default, crates/hub-ezsp; in the
#   lite edition, whose only EZSP image is zrh-gw03,
#   `hub::LITE_EZSP_WORKER_STACK`), when the image links them;
# - the HTTP server's task (`httpd`, the profile's `http_stack`): the web
#   UI, the WebSocket API's frames, the setup access point's page and its
#   POSTs, which any host on the LAN may send without a token;
# - the EFR32 radio's streamed flasher (`radio-flash`,
#   `geckoflash::JOB_STACK`, zrh-gw03), when the image links it: the
#   network backup's API call, the Gecko bootloader's menu and the
#   XMODEM transfer;
# - the NCP UART's event task (`ncp-uart-ev`, `zrh_gateway::uart::init`:
#   2 KiB in the lite images, 3 KiB in the others; checked at 2 KiB): it
#   counts the driver's line errors and rings the ZRHP driver's bell;
# - the ZRHP host core's four threads, when the image links it, with the
#   profile's `zrhp_*_stack` (else the core's defaults): tools/zrhp-stacks.sh.
#
# Every recursion reachable from a task needs its depth stated in
# tools/stack-recursion.txt (else the check fails); the bound counts it.
# The calls through trait objects and function pointers the disassembly
# does not show are added as edges (tools/stack-edges.txt): the API's
# requests to the catalog service, the catalog's lookups in a resolution
# (they decode the definitions found, as the devices are resolved again
# after a catalog commit: 0.6.0's crash path), the HTTP server's handlers.
# The application thread and the workers keep 4 KiB besides the interrupt
# frame, the coprocessor area and the canary for the other calls through
# trait objects: the records' store and its flash, `hubdata`, the
# coordinator, the transport (about 3 KB measured on zrh-gw90:
# `hub_store::Store::kv_put` and its journal 2.1 KB, the partition write
# 0.9 KB).
#
#   tools/check-gateway-stacks.sh <xtensa objdump> <elf> <psram|no-psram|lite> [stack-check.py options]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
profile=${3:-}
main=$(sed -n 's/^CONFIG_ESP_MAIN_TASK_STACK_SIZE=\([0-9]*\)$/\1/p' "$here/../firmware/gateway/sdkconfig.defaults")
start=$(sed -n 's/^pub const START_STACK: usize = \([0-9]*\) \* 1024;$/\1/p' "$here/../firmware/gateway/src/hub.rs")
net=$(sed -n 's/^pub const NET_STACK: usize = \([0-9]*\) \* 1024;$/\1/p' "$here/../firmware/gateway/src/net.rs")
znp=$(sed -n 's/^pub const ZNP_WORKER_STACK: usize = \([0-9]*\) \* 1024;$/\1/p' "$here/../firmware/gateway/src/hub.rs")
ezsp=$(sed -n 's/^ *worker_stack: \([0-9]*\) \* 1024,$/\1/p' "$here/../crates/hub-ezsp/src/coord/mod.rs")
gecko=$(sed -n 's/^pub const JOB_STACK: usize = \([0-9]*\) \* 1024;$/\1/p' "$here/../firmware/gateway/src/geckoflash.rs")
if [ "$profile" = lite ]; then
  ezsp=$(sed -n 's/^pub const LITE_EZSP_WORKER_STACK: usize = \([0-9]*\) \* 1024;$/\1/p' "$here/../firmware/gateway/src/hub.rs")
fi
# The profile's `app_stack` and `http_stack` (a profile without one has its
# base's: `..Self::X`).
stacks=$(python3 - "$here/../crates/hub-core/src/resources.rs" "$profile" <<'PY'
import re
import sys

src = open(sys.argv[1]).read()
const = {"psram": "PSRAM", "no-psram": "NO_PSRAM", "lite": "LITE"}.get(sys.argv[2])


def field(name, key):
    m = re.search(r"pub const %s: Resources = Resources \{(.*?)\n    \};" % name, src, re.S)
    if not m:
        return None
    f = re.search(r"\n\s*%s: (\d+) \* 1024," % key, m.group(1))
    if f:
        return int(f.group(1)) * 1024
    base = re.search(r"\.\.Self::(\w+)", m.group(1))
    return field(base.group(1), key) if base else None


print(*((field(const, k) or "-" if const else "-") for k in ("app_stack", "http_stack")))


# The ZRHP host core's thread stacks: the profile's `Some(N * 1024)`, its
# base's, or (`None`) the core's default.
def zrhp(name, key):
    m = re.search(r"pub const %s: Resources = Resources \{(.*?)\n    \};" % name, src, re.S)
    if not m:
        return None
    f = re.search(r"\n\s*%s: (?:Some\((\d+) \* 1024\)|None)," % key, m.group(1))
    if f:
        return int(f.group(1)) * 1024 if f.group(1) else None
    base = re.search(r"\.\.Self::(\w+)", m.group(1))
    return zrhp(base.group(1), key) if base else None


print(*((zrhp(const, k) or "-" if const else "-") for k in ("zrhp_driver_stack", "zrhp_lifecycle_stack")))
PY
)
{ read -r app http; read -r zdriver zlifecycle; } <<<"$stacks"
[ "$app" = - ] && app=
[ "$http" = - ] && http=
if [ -z "$main" ] || [ -z "$start" ] || [ -z "$net" ] || [ -z "$znp" ] || [ -z "$ezsp" ] || [ -z "$app" ] || [ -z "$http" ]; then
  echo "main task stack ($main), START_STACK ($start), NET_STACK ($net), the ZNP ($znp) or EZSP ($ezsp) worker's, the app ($app) or HTTP ($http) stack of profile '$profile' not found"
  echo "usage: $0 <xtensa objdump> <elf> <psram|no-psram|lite>"
  exit 2
fi
echo "profile $profile: app stack $app B, HTTP server $http B"
. "$here/zrhp-stacks.sh"
zrhp_stack_args "$1" "$2" "$zdriver" "$zlifecycle"
# One coordinator closure per backend the image links (its coordinator's
# vtable is there), each required then: an EZSP image links ZRHP too, and
# the ZRHP closure must not stand in for a renamed EZSP one.
starter='zrh_gateway::hub::start_app'
ezsp_in='EzspCoordinator as hub_coord::coord::Coordinator'
znp_in='ZnpCoordinator as hub_coord::coord::Coordinator'
python3 "$here/stack-check.py" "$1" "$2" "${@:4}" ${zrhp_args[@]+"${zrhp_args[@]}"} \
  --task "main=$main:main_task" \
  --task "hub-start=$((start * 1024)):zrh_gateway::hub::start_thread" \
  --task "net=$((net * 1024)):zrh_gateway::net::net_thread" \
  --task "hub-app=$app/4096:hub_app::app::app_thread" \
  --task "httpd=$http:httpd_thread" \
  --task "ncp-uart-ev=2048:zrh_gateway::uart::count_events" \
  --task-if "$znp_in" "znp-worker=$((znp * 1024))/4096:hub_znp::coord::worker::Worker<T,C>::run" \
  --task-if "$ezsp_in" "ezsp-worker=$((ezsp * 1024))/4096:hub_ezsp::coord::worker::Worker<T,C>::run" \
  --task-if "zrh_gateway::geckoflash::job_thread" "radio-flash=$((gecko * 1024))/4096:zrh_gateway::geckoflash::job_thread" \
  --recursions "$here/stack-recursion.txt" \
  --edges "$here/stack-edges.txt" \
  --dyn-if "$ezsp_in" \
    "$starter=hub_ezsp::&hub_coord::watchdog::Watchdog::start&hub_coord::thread::spawn_boxed" \
  --dyn-if "$znp_in" \
    "$starter=hub_znp::&hub_coord::watchdog::Watchdog::start&hub_coord::thread::spawn_boxed" \
  --dyn-if 'ZrhpCoordinator as hub_coord::coord::Coordinator' \
    "$starter=hub_ncp::lifecycle::Hub::subscribe_into&hub_ncp::lifecycle::Hub::host_pump"
