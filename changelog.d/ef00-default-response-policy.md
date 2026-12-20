### Fixes

- **Tuya EF00 devices get the Default Response they ask for** (#347). The
  hub answered no frame of cluster 0xEF00, so a TS0601 that asks for a
  reply to its datapoint frames could repeat them. EF00 frames now follow
  ZCL's rule as every other cluster's do (and as zigbee-herdsman answers
  them): a Default Response to a unicast that asks for one, none where the
  hub sends the command's own answer (time, gateway status), and one per
  frame (a copy within 2 s gets none). A model that must not be answered
  says so in its definition: `x-no-default-response` (EF00 only, one
  command, or every frame of the device as zigbee-herdsman-converters'
  `skipDefaultResponse()`;
  [docs/device-support.md](docs/device-support.md#102-hub-behaviour)).
