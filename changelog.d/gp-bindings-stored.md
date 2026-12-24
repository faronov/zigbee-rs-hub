### New

- **Green Power: take forgotten bindings off a light** with the API request
  `gp/targets/cleanup` (API 1.17). Hubs up to 0.7.4 forgot their bindings
  at every restart, while a light that ran one itself kept it
  ([docs/device-support.md](docs/device-support.md#138-gp-bindings-d23)).

### Changes

- **Green Power bindings are run by the hub.** Making the light run one
  itself (`executor: "device"`) is no longer offered, because a restart in
  between could leave both running it. If a light still has the switch, the
  hub takes it off first; until the light confirms that, the binding is
  `pending` and shows why
  ([docs/device-support.md](docs/device-support.md#138-gp-bindings-d23)).

- **Firmware for EmberZNet and Z-Stack radios only no longer contains the
  Green Power code**, which could not work there: `gp/*` API requests answer
  `unsupported` and say why. Stored bindings are kept and stay in backups.
  The image is some 65 KB smaller.
- **A Green Power press runs its binding only while it is fresh**: received in
  the present session with the radio and at most 3 seconds old. After a
  stall or a lost link the lights no longer react to an old press.

### Fixes

- **Green Power bindings survive a restart of the hub** and are part of
  network backups. They were kept in memory only and were gone after every
  restart or update. Bindings made with 0.7.4 or older are not known after
  the update: create them again. After a downgrade to 0.7.4 or older and a
  new update they have to be created again as well
  ([docs/device-support.md](docs/device-support.md#138-gp-bindings-d23)).
- **Security: the hub keeps and sends no Green Power key.** It stored a
  switch's key in its own device record when the radio reported it, and
  programmed it into lights, or zeros when it did not know the key. It now
  does neither; old records are written again without the key.
- **Green Power: removing a binding from a light keeps the switch working
  elsewhere.** The removal told the routers to stop forwarding the switch's
  frames, also for the hub and for other lights.
- **Green Power: a button event names only bindings that are in effect.**
- **Green Power: a failed commissioning shows its real reason.** Most reason
  names did not match the radio's codes, for example "Unsupported" for a
  missing key.
- **Green Power: a light added to a group is checked first.** If it runs the
  switch itself, the group's binding waits until the hub has taken that off,
  so a toggle never runs twice.
- **Restore: large backups go to the hub in smaller pieces.** With many
  groups the web page could send more at once than an ESP hub takes. A
  damaged list is refused before anything is changed.
