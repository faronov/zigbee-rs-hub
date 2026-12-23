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
- **A stored network that is not up is replaced only with its waiver**
  (API 1.17): `network/reset` answers `stored_network_not_up` with a
  `waiver` bound to the radio session, the network and its state; the same
  request with `skip_backup` and that `waiver` replaces it. Anything changed
  since refuses the waiver, also a stale one sent when the radio runs a
  network. One snapshot decides the backup, the waiver and the erase, and
  the backend refuses the leave when its network is no longer that one (it
  came up or changed while the job waited).
  The web UI asks to type ERASE before it sends the waiver.
