### Fixes

- **The Linux hub saves its data before it stops, also on a slow disk**: it
  waited 5 s and then ended in the middle of saving. It waits up to 60 s now,
  and the log says so when that is not enough. Docker and OpenWrt kill a
  service earlier than that unless told otherwise: `docs/linux.md` has the
  settings.
