### Fixes

- **Hubs without PSRAM: groups, scenes and bindings no longer use up the
  memory.** Six rooms of six lamps with two scenes each ended in a restart
  on a hub with 24 devices. At most 8 of their requests are sent at a time,
  a lamp's report takes 0.5 KB for each group it is in instead of 1.5 KB,
  and a finished scene keeps only what failed.

### Changes

- Hubs without PSRAM: groups, scenes and bindings have a memory limit of
  their own (5 KB, 8 KB on `zrh-gw03`, `limits.groups_bytes` in
  `hub/system`): six rooms of four lamps and a group of all 24 take just
  under 5 KB, with two scenes in each and four remotes bound to rooms about
  7 KB. A new group, member, scene or binding over it is refused with a
  message that says how many more members fit. What is stored already is
  always loaded. A restore or an import leaves out whole groups that have no
  room and names them (`groups_left_out`).
