### Fixes

- **On demand, a device gets its catalog definition before it is
  configured, and an interview no longer hangs in its configure**: a
  device was a catalog fetch target only once its interview was done, so
  a sleepy device whose configure never finished (some EFEKTA devices
  ignore reporting configuration) stayed on generic support in on-demand
  mode while the full catalog resolved it. Now a device is a fetch target
  from its configure on, and the configure waits up to 60 s for the
  definition (`catalog/status` `missing`, `definition_needed`; a sleepy
  device only while it is awake): the device
  is configured by its definition, not first by everything generic
  support found. A configure op that fails is not resent during the
  interview; the interview ends 15 min after its configure started at the
  latest; a sleepy device's failed ops back off like mains ones (60 s,
  doubling to 1 h) instead of going out at every wake. The
  device works meanwhile; the web UI shows "configure partial" for a
  device whose interview is done with `configure_failed`. Full
  mode is unchanged ([docs/device-support.md 5.3](docs/device-support.md#53-configure-binds-reporting-enrollment-sleepy-devices)).

### Changes

- **Definitions can say which generic entities to configure**: the
  top-level extension `x-configure: [keys]` (key 68) lists the generic
  entities whose reporting and binds a definition asks for, as
  zigbee-herdsman-converters configures only what a definition's extends
  and `configure` ask for. Without it (and on hubs before it) the whole
  generic layer is configured as before.
