#!/usr/bin/env bash
# The Thread BR board's hub firmware's stacks (firmware/hub, the zrh-hub
# images), checked on a built ELF with tools/stack-check.py as the
# gateways' (tools/check-gateway-stacks.sh):
#
# - the ESP-IDF main task (`hub-main` here, CONFIG_ESP_MAIN_TASK_STACK_SIZE
#   of firmware/hub/sdkconfig.defaults): it starts the hub, the ZRHP host
#   core's subscription through a `Box<dyn FnOnce>` among it, reads a radio
#   update's state 0.6.0 stored (4 deep), and ends;
# - the application thread (`hub_app::app::app_thread`, `APP_STACK` of
#   firmware/hub/src/main.rs), with 4 KiB kept for the calls through trait
#   objects the check does not see;
# - the HTTP server's task (`httpd`, the PSRAM profile's `http_stack`):
#   the web UI, the WebSocket API, the setup access point's page;
# - the ZRHP host core's four threads with the PSRAM profile's stacks
#   (tools/zrhp-stacks.sh).
#
# The recursions' depths (tools/stack-recursion.txt) and the calls the
# check adds (tools/stack-edges.txt) are the gateways', `hub-main`'s its own.
#
#   tools/check-hub-stacks.sh <xtensa-esp32s3 objdump> <elf> [stack-check.py options]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
# The hub's own (firmware/hub/sdkconfig.defaults, applied after the bridge's), else the bridge's.
main=$(sed -n 's/^CONFIG_ESP_MAIN_TASK_STACK_SIZE=\([0-9]*\)$/\1/p' "$here/../firmware/hub/sdkconfig.defaults" "$here/../firmware/bridge/sdkconfig.defaults" | head -1)
app=$(sed -n 's/^const APP_STACK: usize = \([0-9]*\) \* 1024;$/\1/p' "$here/../firmware/hub/src/main.rs")
# The PSRAM profile's: its first `http_stack` (crates/hub-core/src/resources.rs).
http=$(sed -n 's/^ *http_stack: \([0-9]*\) \* 1024,$/\1/p' "$here/../crates/hub-core/src/resources.rs" | head -1)
if [ -z "$main" ] || [ -z "$app" ] || [ -z "$http" ]; then
  echo "main task stack ($main), APP_STACK ($app) or the HTTP server's ($http) not found"
  exit 2
fi
# The ZRHP host core's stacks: the PSRAM profile's `Some(N * 1024)` (the
# fallback without PSRAM has the same), else the core's defaults.
zrhp_field() {
  python3 - "$here/../crates/hub-core/src/resources.rs" "$1" <<'PY'
import re
import sys

src = open(sys.argv[1]).read()
m = re.search(r"pub const PSRAM: Resources = Resources \{(.*?)\n    \};", src, re.S)
f = m and re.search(r"\n\s*%s: Some\((\d+) \* 1024\)," % sys.argv[2], m.group(1))
print(int(f.group(1)) * 1024 if f else "-")
PY
}
. "$here/zrhp-stacks.sh"
zrhp_stack_args "$1" "$2" "$(zrhp_field zrhp_driver_stack)" "$(zrhp_field zrhp_lifecycle_stack)" "$(zrhp_field zrhp_pump_stack)"
python3 "$here/stack-check.py" "$1" "$2" "${@:3}" ${zrhp_args[@]+"${zrhp_args[@]}"} \
  --task "hub-main=$main:main_task" \
  --task "hub-app=$((app * 1024))/4096:hub_app::app::app_thread" \
  --task "httpd=$((http * 1024)):httpd_thread" \
  --recursions "$here/stack-recursion.txt" \
  --edges "$here/stack-edges.txt" \
  --dyn-if 'ZrhpCoordinator as hub_coord::coord::Coordinator' \
    'tbr_hub::main=hub_ncp::lifecycle::Hub::subscribe_into&hub_coord::thread::spawn_boxed'
