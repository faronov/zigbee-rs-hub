### Fixes

- **Hubs without PSRAM no longer restart when Home Assistant connects and
  they have a few automations**: the reply with all automations took 9 KB of
  memory for each ordinary one while it was made. With 12 of them the hub ran
  out of memory, with devices from about 8 on, each time Home Assistant asked
  for them. The automations and their traces are now sent one by one, and need
  a few KB however many there are.
