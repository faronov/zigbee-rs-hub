### Fixes

- **An interrupted restore or import is restored again** (API 1.17): before
  it changes the radio, a restore or an import stores a progress marker,
  removed once the backend verified the restored network, the hub stored
  its ownership and the radio runs that network. While it is set, `network/info` and `hub/system` report
  `restore_pending` (the radio's network may lack its counters, children or
  link keys), a retry restores the radio again (an import no longer takes a
  radio that only seems to run the imported network as the same one), and
  its NWK and APS frame counters start above those the interrupted attempts
  may have used (absolute minimums each backend enforces). A ZNP retry after
  a cut no longer starts again at the same counters, and an EmberZNet
  restore starts its one APS counter above every device's link key counter
  in the backup, not only the trust center's.
- **A restore is bound to the radio session it was checked in**, as the
  reset is: a restart or reconnect since refuses it before anything
  changes; only the backend's own reset of the same radio carries the
  binding on (EZSP checks the IEEE after each reset of the restore, ZNP that
  the radio's link did not connect again). The formation after a network
  reset's erase is bound to the session the radio is in after it.
- **A restore or import runs only on the network it was admitted on, and
  binds only the network it made**: the network token of the status that
  decided `force` and `confirm` is compared when the job reads the radio
  (`network_changed`); the records become a restored, imported or formed
  network's only while the radio runs it, else the request answers
  `in_doubt` with the previous backup.
