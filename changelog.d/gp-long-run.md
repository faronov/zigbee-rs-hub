### Fixes

- **Green Power switches bound to lights keep working on a hub that runs for
  weeks.** With a zigbee-rs radio, the hub refused every press for a bound
  light or group once the link to the radio had been up for about 25 days,
  until the radio or the hub was restarted. Present since 0.7.5.
- **A hub at its device limit no longer crashes on a Green Power press.** When
  a hub without PSRAM was full, a switch that the radio had paired made it
  restart at each press. The hub now refuses the new pairing, takes it off the
  radio again, and shows the failure in the Green Power tab.
- **Closing the network closes the Green Power window too.** The API command
  `network/permit_join` with a duration of 0 and `include_gp` opened that
  window instead; so did `gp/commissioning/open` with a duration of 0.
