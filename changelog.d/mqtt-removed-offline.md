### Fixes

- **MQTT**: a device removed or renamed while the broker is away no longer
  leaves its old retained topics behind: the hub clears its discovery
  configs, state and availability once the broker is back. Before, a removed
  device stayed in Home Assistant until somebody deleted the topics.
