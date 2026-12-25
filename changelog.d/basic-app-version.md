### Fixes

- **IKEA E1524/E1810: the hub answers the remote's version read** (#416). The
  remote reads the Basic ApplicationVersion of the hub, which said it has
  none. The hub now answers 99, as Zigbee2MQTT does: according to its code the
  remote may otherwise send repeated arrow clicks instead of arrow hold and
  release. Only this model gets the answer. Not verified on a real remote
  ([docs/device-support.md](docs/device-support.md)).
