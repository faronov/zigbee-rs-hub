### Fixes

- **ESP32 images no longer lose memory with each finished job** (#490).
  Every thread that ended left about 190 bytes of internal RAM behind. On
  the images without PSRAM (`zrh-lite`, `zrh-lite-znp`, `zrh-gw03`,
  `zrh-gw90`) each backup, each diagnostics request and the hourly health
  sample runs on a thread of its own, so a hub lost about 4.5 KB a day, and
  one whose backup was requested in a loop ran out of memory within
  minutes.
