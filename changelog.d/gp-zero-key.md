### New

- **Green Power: take forgotten bindings off a light** with the API request
  `gp/targets/cleanup` (API 1.17). Hubs up to 0.7.4 forgot their bindings
  at every restart, while a light that executed one kept it
  ([docs/device-support.md](docs/device-support.md#138-gp-bindings-d23)).

### Fixes

- **Security: an on-device Green Power binding never uses an all-zero key.**
  Without a secured switch's key (the radio reports it only while key export
  is unlocked) the hub programmed zeros into the light, which protects
  nothing, and the switch did nothing there. The hub now runs such a binding
  itself, or refuses it with the reason when "on the device" is forced, and
  removes the pairings made this way.
- **Green Power: removing a binding from a light keeps the switch working
  elsewhere.** The removal told the routers to stop forwarding the switch's
  frames, also for the hub and for other lights.
- **Green Power: a removed binding does not stay in "removing"** when the
  light no longer has it or has left the network, and one deleted while it
  was changing between the light and the hub does not come back.
- **Green Power: a button event names only bindings that are in effect**,
  not refused or undecided ones.
- **Green Power: a failed commissioning shows its real reason.** Most reason
  names did not match the radio's codes, for example "Unsupported" for a
  missing key.
