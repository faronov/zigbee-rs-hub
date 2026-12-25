### Fixes

- Groups take less memory while they change. The report of a lamp takes
  0.5 KB instead of 1.5 KB for each group it is in until it is told. A client
  that is behind gets `group_updated` and `bindings_updated` once for each
  group and device that changed, as they are then, like the states of
  entities. On hubs without PSRAM a lamp in many groups could use up the
  memory.
