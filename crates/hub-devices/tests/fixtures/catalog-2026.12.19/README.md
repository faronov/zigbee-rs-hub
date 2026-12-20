# catalog-2026.12.19 (excerpt)

Files of the published catalog release
[`catalog-2026.12.19`](https://github.com/faronov/zigbee-rs-definitions/releases/tag/catalog-2026.12.19)
of faronov/zigbee-rs-definitions, unchanged: the signed `manifest.cose`
(manifest 20261219.0, zhc 26.143.0, built with the `zdefc` of
faronov/zigbee-rs-hub#332) and the two shards that hold
`efekta/efekta_eair_monitor` (`match: [{model: EFEKTA_eAir_Monitor}]`, a
mixed-case model ID): 0x1e under its exact key `[1, "EFEKTA_eAir_Monitor"]`
and 0x03 under its lowercase key `[1, "efekta_eair_monitor"]`. The test
`hub-app` `catalog::tests_e2e::published_catalog_mixed_case_model_on_demand`
resolves the device in on-demand mode from either shard alone.

The definitions are generated from zigbee-herdsman-converters 26.143.0
(MIT, Copyright (c) 2018 Koen Kanters); zigbee-rs-definitions is MIT
licensed (its `LICENSE` and `NOTICE`).
