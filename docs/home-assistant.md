**English** | [Русский](home-assistant.ru.md)

# Home Assistant integration

The custom integration `zigbee_rs_hub` has its own repository,
**[faronov/ha-zigbee-rs-hub](https://github.com/faronov/ha-zigbee-rs-hub)**
(up to its 0.6.0 it was `integrations/home-assistant` here), and installs
and updates through HACS: HACS › ⋮ › *Custom repositories*, add
`https://github.com/faronov/ha-zigbee-rs-hub` with the type *Integration*,
download *zigbee-rs hub*, restart Home Assistant, then *Settings › Devices &
services › Add integration › zigbee-rs hub* (host, port `80`, the API token
from the hub console `token`). A copied install moves to HACS without losing
its config entry (same domain). Each hub release's notes name the
integration version to use; the integration's README has the compatibility
table, the installation and migration steps, tests (end to end against
`hubctl --sim serve` built from a hub release) and the API mapping.

In short: one persistent WebSocket connection to
`ws://<hub>/api` (token from the hub console `token`), a HA device per
Zigbee/GP device, entities created from the hub's entity model (device-support
section 4) with live state pushed by the hub, commands through
`entities/command`, permit join (button and service), device removal,
diagnostics. It identifies the hub by `hub/info` (`coordinator_ieee`, added for
it; minor API addition). Zigbee groups of the hub appear as devices with a
group light or switch and their scenes as HA scenes (device-support 14.9);
deleting a group device in HA deletes the group.

The integration is also a catalog client: since the hub downloads nothing,
Home Assistant fetches the signed release files from the mirror set on the
hub (`catalog/config` `base_url`, GitHub Pages by default) and uploads them
over the API in 4 KiB chunks, resuming after a dropped connection. Service
`zigbee_rs_hub.update_catalog` (optional `config_entry_id`, `force`,
`base_url`) runs it on demand; otherwise it runs every 24 h (first two
minutes after set-up) as the hub's `auto_update` / `auto_fetch` allow, and on
`definition_needed` events when `auto_fetch` is on. A **Catalog version**
sensor shows the installed bank.
