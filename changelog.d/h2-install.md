### New

- **A radio without firmware: the hub's own page installs it** (Thread BR board, ZBBridge-PR2). When the ESP32-H2 does not answer, Settings › Zigbee radio firmware says so in plain words and offers one button that installs the newest signed zigbee-rs radio firmware: application, bootloader and partition table, for the size and layout of the H2's flash, which the hub now reads itself. Right before it writes, the hub checks that the radio still does not answer and that the files are signed and fit it; otherwise it says why and writes nothing. If the hub has records of a network, the card says what the install means for it and links to the last backup ([docs/updating.md](docs/updating.md#a-radio-that-does-not-answer)). API 1.21: `ncp/update/probe`, `method: "recover"` in `ncp/update/start`, and `silent` in `ncp/update/status`.

### Fixes

- The radio firmware card shows why a flash was refused. Before, *Flash…* on a radio that did not answer said "Flashing…" and then nothing. It now says that the hub cannot back the radio up, asks for confirmation, and goes on.
- *Check for update* no longer says that a radio is up to date when the radio does not answer.
- Thread BR board, ZBBridge-PR2: the hub resets a radio that has never answered only twice after its start. Before, it went on, and a reset could interrupt the web flasher on the radio's own USB port.
