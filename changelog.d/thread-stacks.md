### Changes

- **Thread stacks sized to their checked deepest paths**: more free
  internal RAM on every image. The application thread takes 28 KiB without
  PSRAM (was 32) and 32 KiB with it (was 40, the Thread BR board and the
  ZBBridge-PR2 included), the ZNP worker 11 KiB (was 12) and the EZSP
  worker 12 KiB (was 13 on the ZB-GW03, 16 elsewhere): 4–5 KiB more on the
  lite edition, 8 KiB on the SLZB-06, 12 KiB on the Dongle Max with EZSP.
  The device limits stay
  ([docs/no-psram.md](docs/no-psram.md#the-application-threads-28-kib),
  [docs/lite-edition.md](docs/lite-edition.md#stacks-after-074)).
