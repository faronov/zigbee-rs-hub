### Fixes

- **An update of the radio firmware no longer costs Green Power presses.**
  The hub now tells a zigbee-rs radio before it restarts it for an update
  (ESP32-H2, and the EFR32MG24 of the Dongle Max). Before, up to 63 presses
  of a switch could do nothing afterwards, if it had been used a lot within
  the last minute. This needs the radio firmware 0.1.12 or later as the one
  being replaced. A radio that does not answer is still restarted the hard
  way.
- **Green Power tab:** the hub showed "mode 2: group" as the radio's default,
  but the radio starts in mode 1 (groupcast). Changing only the security
  level no longer changes the mode, too.
