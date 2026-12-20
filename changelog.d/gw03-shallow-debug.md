### Changes

- **zrh-gw03: about 16 KB more room in its app slot.** It is built with
  derived Debug shallow (`-Zfmt-debug=shallow`, about 15 KB) and std's
  `optimize_for_size` (about 1 KB). Its logs, console output and error
  messages name an error's kind without its fields; what the hub stores or
  sends as data is the same in every image
  ([docs/crash-reports.md](docs/crash-reports.md#decoding-a-report),
  [docs/zb-gw03.md](docs/zb-gw03.md#size-and-memory)).
