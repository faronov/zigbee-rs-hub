# The ZRHP host core's four threads for tools/stack-check.py, sourced by
# tools/check-gateway-stacks.sh and tools/check-hub-stacks.sh:
#
#   zrhp_stack_args <objdump> <elf> [driver lifecycle]
#
# sets the array `zrhp_args` to their `--task`, `--edge` and `--exclude`
# options when the image links the core (`hub_ncp::driver::link_thread`),
# else to nothing. The stacks given (bytes; empty or `-`: the core's
# default) are a resources profile's `zrhp_*_stack`; the defaults and
# `READER_STACK` are read from crates/hub-ncp.
#
# - `zrhp-rx` (`hub_ncp::driver::reader_thread`): the port's bytes to the
#   driver, for a port without a bell (`PortRx::set_bell`: a remote
#   radio's, the S3's UART); the port's read (a trait object) added as a
#   call. The gateways' UART rings one: the driver reads it.
# - the gateways' UART event task (`zrh_gateway::uart::count_events`,
#   checked by tools/check-gateway-stacks.sh): the bell it rings (the
#   driver's `hub_ncp::driver::Inbox::ring`) added as a call.
# - `zrhp-link` (`hub_ncp::driver::link_thread`): the driver and its link;
#   the port's write and line settings added as calls, and the port's read
#   (a port with a bell is read here). A link of another
#   profile than the core's own (`built_link`: 1.3 KB of frame on the
#   ESP32, the link built in its allocation) is built only for a remote
#   radio (`hub-link`): left out of an image without one; an image with
#   one is checked at the stack its driver gets, the larger of the
#   profile's and `BUILT_LINK_STACK`.
# - `hub-lifecycle` (`hub_ncp::lifecycle::Hub::run`): resumes, the NCP's
#   events into the store, and the coordinator's pump between them (no
#   thread of its own); 2 KiB more kept besides the default reserve for
#   what it calls through trait objects the check does not see: the
#   lifecycle's (the store's flash 1.0 KB, the event subscribers 0.85 KB,
#   the NCP's lines and the entropy source 0.7 KB each, measured on
#   zrh-lite) and the pump's (the application's doorbell, a channel send:
#   2.0 KB with its error path).
# - the pump's inbox (`hub_ncp::coord::pump::Inbox`), reached through
#   trait objects and added as calls: its `send` from the lifecycle's
#   event subscribers (`Hub::on_driver_event`), its `ring` (a wake of the
#   lifecycle: a channel send) from a control request's bell
#   (`hub_ncp::driver::Reply::send`, on the driver's thread) and from the
#   application queue's room bell (`hub_coord::queue::EventQueue::room_freed`,
#   on the application's thread).
zrhp_stack_args() {
  local objdump=$1 elf=$2 driver=${3:-} lifecycle=${4:-}
  local ncp nm reader built syms
  ncp="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/crates/hub-ncp/src"
  nm="${objdump%objdump}nm"
  zrhp_args=()
  syms=$("$nm" -C "$elf")
  if ! grep -q ' hub_ncp::driver::link_thread$' <<<"$syms"; then
    echo "ZRHP host core: not in this image"
    return 0
  fi
  [ "$driver" = - ] && driver=
  [ "$lifecycle" = - ] && lifecycle=
  reader=$(sed -n 's/^pub const READER_STACK: usize = \([0-9]*\) \* 1024;$/\1/p' "$ncp/driver.rs")
  [ -n "$driver" ] || driver=$(( $(sed -n 's/^pub const DRIVER_STACK: usize = \([0-9]*\) \* 1024;$/\1/p' "$ncp/driver.rs") * 1024 ))
  built=$(( $(sed -n 's/^pub const BUILT_LINK_STACK: usize = \([0-9]*\) \* 1024;$/\1/p' "$ncp/driver.rs") * 1024 ))
  [ -n "$lifecycle" ] || lifecycle=$(( $(sed -n 's/^pub const LIFECYCLE_STACK: usize = \([0-9]*\) \* 1024;$/\1/p' "$ncp/lifecycle.rs") * 1024 ))
  if [ -z "$reader" ] || [ "$driver" = 0 ] || [ "$built" = 0 ] || [ "$lifecycle" = 0 ]; then
    echo "ZRHP stacks not found: READER_STACK ($reader), driver ($driver), BUILT_LINK_STACK ($built), lifecycle ($lifecycle)"
    return 2
  fi
  # A remote radio's driver builds its link by value, on a larger stack.
  if grep -q 'hub_link::' <<<"$syms" && [ "$driver" -lt "$built" ]; then
    driver=$built
  fi
  echo "ZRHP host core: zrhp-rx $((reader * 1024)) B, zrhp-link $driver B, hub-lifecycle $lifecycle B (with the pump)"
  zrhp_args=(
    --task "zrhp-rx=$((reader * 1024)):hub_ncp::driver::reader_thread"
    --task "zrhp-link=$driver:hub_ncp::driver::link_thread"
    --task "hub-lifecycle=$lifecycle/3072:hub_ncp::lifecycle::Hub::run"
    --edge "hub_ncp::driver::reader_thread=as hub_ncp::transport::PortRx>::"
    --edge "hub_ncp::driver::Driver<T>::transmit=as hub_ncp::transport::PortTx>::write_all"
    --edge "hub_ncp::driver::Driver<T>::apply_line=as hub_ncp::transport::PortTx>::"
    --edge "hub_ncp::driver::Driver<T>::read_port=as hub_ncp::transport::PortRx>::read"
    --edge "hub_ncp::driver::Reply::send=hub_ncp::coord::pump::Inbox::ring"
    --edge "hub_ncp::lifecycle::Hub::on_driver_event=hub_ncp::coord::pump::Inbox::send"
    --edge "hub_coord::queue::EventQueue::room_freed=hub_ncp::coord::pump::Inbox::ring"
  )
  if grep -q ' zrh_gateway::uart::count_events$' <<<"$syms"; then
    zrhp_args+=(--edge "zrh_gateway::uart::count_events=hub_ncp::driver::Inbox::ring")
  fi
  # The same bell when the slot's ring is not inlined into the task.
  if grep -q ' hub_ncp::transport::BellSlot::ring$' <<<"$syms"; then
    zrhp_args+=(--edge "hub_ncp::transport::BellSlot::ring=hub_ncp::driver::Inbox::ring")
  fi
  if ! grep -q 'hub_link::' <<<"$syms"; then
    zrhp_args+=(--exclude hub_ncp::driver::built_link)
  fi
}
