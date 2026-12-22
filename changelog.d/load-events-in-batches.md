### Fixes

- **Adopting a registry or importing many devices no longer uses up the
  memory**: the events of every loaded device were queued, and all the
  clients' messages made, before the first one was sent. They now go out a few
  devices at a time, in the same order, once all the devices are loaded. After
  an adoption the `entity_state` events have the kept last values.
