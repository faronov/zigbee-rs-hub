### Fixes

- **A device that lost its configuration without a leave is configured
  again** (#343). A zone or sensor reset and rejoined at once, reset while
  the hub was down, or restored onto an NCP with another IEEE address kept
  its configure results as done: its IAS enrollment, binds and reporting
  were not sent again. When a configured device joins again without a
  leave the hub saw, or announces itself, the hub now reads its IAS
  ZoneState and CIE address and one reporting configuration (only the zone
  read on its first frame after a restart) and redoes only what the device
  lost, enrollment first; a device that kept everything gets nothing more.
  A coordinator with another IEEE address re-sends every device's binds to
  the hub and IAS enrollment. Not in zrh-gw03 (short of flash)
  ([docs/device-support.md](docs/device-support.md#53-configure-binds-reporting-enrollment-sleepy-devices)).
