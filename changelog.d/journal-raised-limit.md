### Fixes

- A hub updated from a version before 0.5.0 whose store was completely full after an interrupted compaction could read a lower frame counter limit at its second start than at its first, and stored nothing any more without saying so. The limit is now never read lower: it is stored where there is room, else raised again at every start. A store that takes no more writes says so on the web page and in `hub/system`, with the way out: download a backup, install the hub again with its flash erased, restore the backup ([#525](https://github.com/faronov/zigbee-rs-hub/issues/525)).
