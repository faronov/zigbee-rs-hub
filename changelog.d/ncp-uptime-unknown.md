### Fixes

- **Diagnostics: no "NCP uptime 0 min" on radios that do not tell it.**
  EmberZNet, Z-Stack and ZiGate radios have no uptime to report, and the page
  showed 0. It now leaves the row out, and `network/diagnostics` gives
  `uptime_s: null`. "Free APS slots" is left out on Z-Stack and ZiGate as well:
  the number was the hub's own limit, not the radio's. The "NCP watchdog" row
  no longer says "0 min ago" when the time of the last reset is not known.
