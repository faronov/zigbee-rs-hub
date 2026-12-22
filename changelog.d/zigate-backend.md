### Experimental

- **ZiGate backend (Linux)**: `backend = "zigate"` runs the Linux daemon on
  a ZiGate (NXP JN5169) flashed with the Hub NCP ABI image of
  zigate-jn5169-firmware, on a serial port or behind a TCP bridge
  (`docs/zigate-backend.md`). The radio keeps the network, as with
  EmberZNet and Z-Stack: forming, the network reset, permit join, groups,
  APS data with delivery outcomes, ZDO, energy scan, the coordinator's
  tables, diagnostics and the backup export with keys. No restore, install
  codes, channel change or TX power yet. The stock ZiGate firmware (3.1e,
  3.21, 3.23) is refused with its version: it answers ZCL itself. `auto`
  never asks a ZiGate; `--probe --backend zigate` names the image.
  Host-tested against a simulated image (the coordinator contract suite)
  and partly on one JN5169 module (`docs/zigate-backend.md`, Hardware
  run); a guide for the OpenLumi gateways DGNWG05LM and ZHWG11LM
  (`docs/zigate-gateways.md`). Not in the ESP images nor the MIPS builds.
