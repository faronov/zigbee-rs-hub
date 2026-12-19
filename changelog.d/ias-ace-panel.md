### New

- **Keypads get answers: the hub's alarm panel** (#344, API 1.16). The
  hub only turned a keypad's IAS ACE commands into events; a keypad
  waiting for its Arm Response or panel status got a Default Response.
  The hub now has one alarm panel, off until a code is set and it is
  enabled (`alarm/config`): keypads get their Arm Response, Get Panel
  Status, Get Zone ID Map, Zone Information and Zone Status responses
  with the request's TSN and no Default Response besides, and a Panel
  Status Changed when the state changes; disarming needs the code. Its
  state (`disarmed`, `armed_home`, `armed_night`, `armed_away`, `arming`
  with the exit delay, `pending` with the entry delay, `triggered`) is set
  and read with `alarm/set` and `alarm/get` and announced as the event
  `alarm_panel`. While it is off a keypad's requests are refused
  (UNSUP_COMMAND) instead of acknowledged. The events stay. Not in
  zrh-gw03 (short of flash)
  ([docs/device-support.md](docs/device-support.md#54-client-clusters--events-remotes)).
