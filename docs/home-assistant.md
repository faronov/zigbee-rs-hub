**English** | [Русский](home-assistant.ru.md)

# Home Assistant integration

The custom integration `zigbee_rs_hub` has its own repository,
**[faronov/ha-zigbee-rs-hub](https://github.com/faronov/ha-zigbee-rs-hub)**
and installs
and updates through HACS: HACS › ⋮ › *Custom repositories*, add
`https://github.com/faronov/ha-zigbee-rs-hub` with the type *Integration*,
download *zigbee-rs hub*, restart Home Assistant. Home Assistant then finds
most hubs by itself: *Settings › Devices & services*, **Add**, and hold the
button on the hub for 3 to 10 seconds. Otherwise choose *Add integration ›
zigbee-rs hub* and enter the host, the port (`80`; `8080` for the Linux hub)
and the API token. A copied install moves to HACS without losing
its config entry (same domain). The integration's
[reference](https://github.com/faronov/ha-zigbee-rs-hub/blob/main/docs/reference.md)
has the compatibility table, all functions and the API mapping.

In short: one persistent WebSocket connection to
`ws://<hub>/api`, a HA device per
Zigbee/GP device, entities created from the hub's entity model (device-support
section 4) with live state pushed by the hub, commands through
`entities/command`, permit join (button and service), device removal,
diagnostics. It identifies the hub by `hub/info` (`coordinator_ieee`, added for
it; minor API addition). Zigbee groups of the hub appear as devices with a
group light or switch and their scenes as HA scenes (device-support 14.9);
deleting a group device in HA deletes the group.

The integration is also a catalog client for the hubs that cannot download the
catalog themselves (the 4 MB images, the lite edition, the Linux hub on MIPS):
Home Assistant fetches the signed release files from the mirror set on the
hub (`catalog/config` `base_url`, GitHub Pages by default) and uploads them
over the API in 4 KiB chunks, resuming after a dropped connection. Service
`zigbee_rs_hub.update_catalog` (optional `config_entry_id`, `force`,
`base_url`) runs it on demand; otherwise it runs every 24 h (first two
minutes after set-up) as the hub's `auto_update` / `auto_fetch` allow, and on
`definition_needed` events when `auto_fetch` is on. A **Catalog version**
sensor shows the installed bank.
