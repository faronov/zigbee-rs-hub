### New

- **Buttons that report their presses as an attribute can fire events** ([#459](https://github.com/faronov/zigbee-rs-hub/issues/459)). The first is the SONOFF SNZB-01M four-way button: with its new definition from the catalog it gives its 16 actions (`single_button_1` … `triple_button_4`) instead of `on` and `off`. You do not need to pair it again. Older hubs skip such a definition and treat the button as before. For authors of definitions: `attr` triggers ([docs/device-support.md](docs/device-support.md#67-events-and-buttons)).
