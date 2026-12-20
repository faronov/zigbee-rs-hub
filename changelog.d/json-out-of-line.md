### Changes

- **Smaller images.** The firmware builds its JSON (API replies, events,
  records) with the hub's own `json!`: the same values, each object
  member one call instead of serde_json's inlined code. About 68 KB less
  in `zrh-gw03` (eWeLink ZB-GW03), which had only 2 KB left above its
  128 KiB reserve after 0.7.2, and less in every other image
  ([docs/coordinator-profiles.md](docs/coordinator-profiles.md#4-architecture-builds-and-budgets)).
