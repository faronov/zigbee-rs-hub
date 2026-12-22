### Fixes

- **Alarm panel: `alarm/set` no longer arms out of an alarm or its entry
  delay.** While the panel is `pending` or `triggered`, an armed state is
  refused with `invalid_state` (not ready), as a keypad's Arm is (0x05);
  before, it cancelled the entry delay or the alarm without the code.
  Disarming ends them
  ([device-support 5.4](docs/device-support.md#54-client-clusters--events-remotes)).
