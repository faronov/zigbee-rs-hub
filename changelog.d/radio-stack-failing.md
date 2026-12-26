### New

- When the Zigbee stack of a zigbee-rs radio keeps failing, the network card
  warns: for how long, and when the radio restarts itself. The network stays.
  The card and the diagnostics count these restarts since the hub's start and
  show the last one. For radios with an NCP after 0.1.14. API 1.19: `stack` in
  `network/info`.
- The diagnostics name one more counter of the radio, `mac_rx_dropped`: received
  frames it dropped because its queue was full.

### Fixes

- With an EmberZNet or Z-Stack radio, a Green Power switch that lists more than
  16 commands can be paired.
