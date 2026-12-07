#!/usr/bin/env bash
# The Thread BR board's hub firmware's stacks (firmware/hub, the zrh-hub
# images), checked on a built ELF with tools/stack-check.py as the
# gateways' (tools/check-gateway-stacks.sh):
#
# - the ESP-IDF main task (CONFIG_ESP_MAIN_TASK_STACK_SIZE of
#   firmware/bridge/sdkconfig.defaults): it starts the hub, the ZRHP host
#   core's subscription through a `Box<dyn FnOnce>` among it;
# - the application thread (`hub_app::app::app_thread`, `APP_STACK` of
#   firmware/hub/src/main.rs), with 4 KiB kept for the calls through trait
#   objects the check does not see.
#
# The recursions' depths (tools/stack-recursion.txt) and the calls through
# trait objects the check adds are the gateways'.
#
#   tools/check-hub-stacks.sh <xtensa-esp32s3 objdump> <elf> [stack-check.py options]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
main=$(sed -n 's/^CONFIG_ESP_MAIN_TASK_STACK_SIZE=\([0-9]*\)$/\1/p' "$here/../firmware/bridge/sdkconfig.defaults")
app=$(sed -n 's/^const APP_STACK: usize = \([0-9]*\) \* 1024;$/\1/p' "$here/../firmware/hub/src/main.rs")
if [ -z "$main" ] || [ -z "$app" ]; then
  echo "main task stack ($main) or APP_STACK ($app) not found"
  exit 2
fi
python3 "$here/stack-check.py" "$1" "$2" "${@:3}" \
  --task "main=$main:main_task" \
  --task "hub-app=$((app * 1024))/4096:hub_app::app::app_thread" \
  --recursions "$here/stack-recursion.txt" \
  --edge 'hub_devices::api::ApiServer::handle_head=as hub_devices::api::ApiExtension<T>>::request' \
  --edge 'hub_devices::api::ApiServer::handle_text_frames=as hub_devices::api::ApiExtension<T>>::request' \
  --edge 'hub_devices::resolve::resolve=as hub_devices::resolve::Catalog>::candidates' \
  --edge 'hub_devices::resolve::resolve=as hub_devices::resolve::Catalog>::get' \
  --dyn-if 'ZrhpCoordinator as hub_coord::coord::Coordinator' \
    'tbr_hub::main=hub_ncp::lifecycle::Hub::subscribe_into&hub_coord::thread::spawn_boxed'
