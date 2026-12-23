### Changes

- **Automation rules see the state of groups**: for a condition a group's
  state was always unknown, and a group's state trigger could fire after a
  restart although nothing had changed.

### Fixes

- **Adopting a registry or importing many devices no longer uses up the
  memory**: the events of every loaded device were queued, and all the
  clients' messages made, before the first one was sent. Clients are now told
  a few events at a time, once everything is loaded, and as fast as they
  read: before, clearing or importing two dozen devices disconnected them.
  The hub goes on meanwhile; a client that is much too slow is disconnected.
  Adopted groups send `group_updated` and kept last values `entity_state`,
  which they did not.
- **No `device_updated` with `device: null`** for a device that is gone
  again; `device_removed` alone follows.
- **Importing many devices on hubs without PSRAM takes less than a third of
  the memory** (43 KB instead of 190 KB for 14 devices, 52 KB instead of
  283 KB for 24): from 14 devices on, a zrh-gw03 restarted at every try, with
  the imported network on its radio and no devices. Each device is stored as
  it goes in. `network/registry/clear` needs less, too.
- **An import the hub cannot hold is refused before the radio's network is
  touched**: for memory (`busy`, by the devices' entities and definitions),
  the device limit (`device_limit`) or the store (`store_full`).
- **`remove_missing` no longer empties the registry** when the imported
  devices were refused at the device limit or by a full store: devices are
  removed only once every device of the document is in and stored.
- **A device whose stored record could not be read is stored again** when it
  is imported after `network/registry/clear`; `stored: true` now means that
  every imported device was written.
- **`network/restore` answers once the backup's groups are stored**, and
  fails if they cannot be; groups of records that were hidden until then no
  longer come back beside them. An adopted group that replaces another with
  its ID sends `group_updated`.
- **Hubs without PSRAM close a client that falls behind while memory is low**
  instead of running out of memory, and tell what was loaded only with memory
  to spare: a stalled Wi-Fi connection could hold more than such a hub has
  left with many devices.
- **ESP hubs: a client that reads slowly no longer holds up the others**:
  every message and web request waited while the hub sent it one. When it
  stopped reading for 2 s, a message could also be cut short and the next one
  end up inside it.
- **A device no longer stays "interviewing" in the web UI** when an import or
  an adoption ends its interview.
