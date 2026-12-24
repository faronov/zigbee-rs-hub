### Fixes

- **An update on trial always ends** (images with the updater): an image
  that had too little memory to start the thread that confirms it, or whose
  confirmation failed, ran on unconfirmed for ever instead of going back to
  the last good release. It now restarts at once, or after 10 minutes at the
  latest ([updater](docs/safeboot.md)).
- **The crash report of a failed update is kept:** when a new firmware
  crashed during its trial and the updater put the last good release back,
  its crash report was lost; that release now shows it
  ([crash reports](docs/crash-reports.md)).
