### Fixes

- **The Linux hub no longer misses a stop**: with a radio on a serial port,
  the thread that reads the port could take a SIGTERM, SIGINT or SIGHUP and
  drop it. The hub then went on until its service manager killed it (systemd
  after 90 s, Docker after 10 s), without saving what it had not written yet.
