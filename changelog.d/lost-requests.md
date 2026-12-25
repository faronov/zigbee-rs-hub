### Fixes

- A request that got no answer is sent again also when the coordinator was
  busy at that moment; before, it was given up without an error, and a group,
  scene or binding stayed "pending" until the next restart.
- A request that waited for a sleeping device could take the place of a
  newer one to another device, whose answer was then lost.
- Groups and bindings: an older request no longer undoes a newer one. A lamp
  removed from a group could be put back into it, and a binding deleted
  before a sleeping remote woke was still made on the remote.
