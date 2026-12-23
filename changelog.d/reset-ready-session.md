### Changes

- **`network/reset`, `form` and `adopt` need a ready radio session**: while
  the session negotiates they answer `invalid_state` and change nothing (a
  reset queued then could erase the radio's network without a backup once
  the session came up).
- **The leave, the formation and the adoption are bound to that session**:
  the backend compares it right before it sends them, so a restart or a
  reconnect after the check refuses them (`invalid_state`, nothing changed).
  ZRHP binds them to the host's own session generation (a reboot that keeps
  the NCP's cookie is another session); ZNP runs no admin job before a
  reconnected radio is verified (a new session when the check is not
  answered within 30 s), and EmberZNet starts a new session when the radio's
  TCP link connects again. A ZRHP leave or formation the NCP already
  received before its session changed answers "outcome unknown", not
  "nothing was sent". `network/restore` and `network/import`
  bind their leave too.
- **`network/reset` confirms the network the client was shown** (API 1.17):
  `network/info` has a `token` (this start of the hub, the radio and its
  session, the network's state and identity, a held network in full, and a
  revision every network-state indication raises). A reset that erases a
  network needs it (`token_required` without), and refuses
  (`network_changed`, nothing changed, no backup) when the radio's network
  is another one: it came up, went down or changed, also and back again,
  or the radio or the hub restarted. The token is compared at the start,
  right before the erase, and its network once more by the code that sends
  the leave, after the indications that came during its preparatory reads
  (EZSP, ZNP), or by the ZRHP driver when it takes the leave for the wire.
  A stored network that is not up (no backup possible) is replaced with
  `skip_backup` and the same token. The web UI sends the token of the
  network it shows when RESET is confirmed and asks to type ERASE before
  `skip_backup`.
- **A request that timed out unsent never goes out later** (ZRHP), and a
  leave or formation sent without an answer before the link reset answers
  `in_doubt`, keeping `previous_backup`.
