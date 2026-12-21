### Fixes

- **On demand, a device gets its catalog definition before it is
  configured, and an interview no longer hangs in its configure**: a
  device was a catalog fetch target only once its interview was done, so
  a sleepy device whose configure never finished (some EFEKTA devices
  ignore reporting configuration) stayed on generic support in on-demand
  mode while the full catalog resolved it. Now a device is a fetch target
  from its configure on, and the configure waits up to 60 s for the
  definition while shards holding its keys are unchecked
  (`catalog/status` `missing`, `definition_needed`; a sleepy device only
  while it is awake): the device is configured by its definition, not
  first by everything generic support found. A configure op that fails is
  not resent during the interview; the interview ends 15 min after its
  configure started at the latest; failed ops are retried when their
  backoff is due (60 s, doubling to 1 h), for a sleepy device too instead
  of at every wake. An interview that reached its configure survives a
  restart as done. The device works meanwhile; the web UI shows
  "configure partial" for a device whose interview is done with
  `configure_failed`. Full mode is unchanged
  ([docs/device-support.md 5.3](docs/device-support.md#53-configure-binds-reporting-enrollment-sleepy-devices)).
- **A changed configure plan no longer leaves stale work behind**: ops the
  new plan does not have are dropped from the queue, a request parked for
  a sleepy device is not sent at its wake, one already sent is retired
  (not sent again at its timeout), and their failures (and
  `configure_failed`) are forgotten; an op queued, parked, sent already or
  in a group membership the NCP is doing is not queued twice. A failed IAS
  enrollment goes again once at once, then when its retry is due (a
  coordinator that refuses everything no longer loops), ahead of the binds
  and reporting parked for a sleepy zone's wake (right after it, their
  tries kept, encoded anew); ops the interview left
  failed are retried after their backoff once it is done. Clearing a
  reporting setting for an attribute `x-configure` leaves out sends the
  device's own default back.

### Changes

- **Definitions can say which generic configure they ask for**: the
  top-level extension `x-configure: ['0402/0000', …]` (key 68) lists the
  ZCL attributes (`cluster/attribute`) or clusters whose reporting and
  binds a definition asks for, as zigbee-herdsman-converters configures
  only what a definition's extends and `configure` ask for. A user's
  reporting setting still goes out. Without it (and on hubs before it) the
  whole generic layer is configured as before.
