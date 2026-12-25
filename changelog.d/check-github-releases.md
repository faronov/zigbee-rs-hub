### Fixes

- **"Check for update" on the hub's page finds a new hub release at once**, on
  hubs with an updater. Until now it read only the list of the web flasher's
  site, which got 0.7.7 42 minutes after its release. If GitHub does not
  answer, the page uses that list as before.
