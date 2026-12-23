### Changes

- **`network/reset`, `form` and `adopt` need a ready radio session**: while
  the session negotiates they answer `invalid_state` and change nothing (a
  reset queued then could erase the radio's network without a backup once
  the session came up).
- **The leave, the formation and the adoption are bound to that session**:
  the backend (ZRHP, EZSP, ZNP) compares it right before it sends them, so a
  restart or a reconnect after the check refuses them (`invalid_state`,
  nothing changed); `network/restore` and `network/import` bind their leave
  too.
- **A stored network that is not up is replaced only with `skip_backup`**
  (`backup_incomplete` otherwise): it cannot be backed up, as an EmberZNet
  stick's held network from another coordinator. The web UI asks to type
  ERASE before it sends the waiver.
