### Fixes

- After another network replaced the hub's network (a restore, a reset or an import), the hub still sent to the addresses its devices had in the former one, and listed them in the backups of the new one ([#535](https://github.com/faronov/zigbee-rs-hub/issues/535)). They now stay in the hub with their names and settings, but without an address: the hub sends them nothing until it hears from them, and a backup lists them only if the radio itself still has a key for them. When you restore a backup of the former network, the devices it names have their addresses back.
