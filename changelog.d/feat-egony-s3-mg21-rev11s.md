### Experimental

- **New image: `zrh-s3-mg21-usj` for the Egony S3-MG21 coordinator on a
  V5LAN rev1.1S carrier**, field-reported: this revision has no CH340C
  (the carrier's USB-C is power only, nothing reaches UART0), so the
  image is `zrh-s3-mg21` with its console, logs and USB install on the
  ESP32-S3 Super Mini's own USB-C (the S3's USB-Serial-JTAG), with its own
  bootloader and updater (board id `s3-mg21-usj`). kirovilya ran an
  equivalent build on his rev1.1S (zigbee-rs-hub#351): the hub works and
  its console takes commands on the Super Mini's USB-C. Installed over that
  port with an erase after a backup
  ([docs/egony-s3-mg21.md](docs/egony-s3-mg21.md#v5lan-rev11s-without-the-ch340c)).
