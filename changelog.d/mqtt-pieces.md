### Fixes

- **Hubs without PSRAM no longer need one large block of memory for the MQTT
  bridge**: when the bridge started, or fell behind and took over all devices
  again, it had the whole list made as one text (83 KB for 24 devices) and
  built a second copy of its own next to the old one. It now takes the list in
  pieces, as the web page and Home Assistant do, and one record at a time.
