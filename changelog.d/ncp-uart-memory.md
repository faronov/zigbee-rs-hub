### Fixes

- **Gateways that keep their maker's bootloader** (SONOFF Dongle Max): the
  hub now clears the radio's UART completely before it uses it. SONOFF's
  bootloader writes its log there; had a few characters been left, all the
  hub sent would have reached the radio that many bytes late. Not seen in a
  release: found with a test image on one processor core.
