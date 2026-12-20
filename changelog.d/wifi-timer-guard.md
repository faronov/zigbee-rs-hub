### Fixes

- **A rare Wi-Fi driver assert no longer restarts the hub.** A hub on
  Wi-Fi restarted once after 23 h up: the closed Wi-Fi driver, handling a
  management frame from the access point, armed a timer that was not set
  up, and ESP-IDF's assert (`ets_timer_arm`, `timer_initialized`) stopped
  it; ESP-IDF names no fix for it yet. Every ESP image now arms the
  driver's timers through a guard that leaves such a timer unarmed, logs a
  warning, and counts it in `hub/system` `wifi.timer_skips`
  ([docs/crash-reports.md](docs/crash-reports.md#the-wi-fi-drivers-timer-assert)).
