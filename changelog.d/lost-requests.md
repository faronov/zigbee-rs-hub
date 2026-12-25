### Fixes

- A request that got no answer is sent again also when the coordinator was
  busy at that moment; before, it was given up without an error, and a group,
  scene or binding stayed "pending" until the next restart.
- A request that waited for a sleeping device could take the place of a
  newer one to another device, whose answer was then lost. With no free
  sequence number a request is now refused instead of replacing another.
- A frame of a device that only happens to have the number of a request (its
  own command, the answer to another request) no longer ends that request.
- Groups and bindings: an older request no longer undoes a newer one. A lamp
  removed from a group could be put back into it, and a binding deleted
  before a sleeping remote woke was still made on the remote, also after a
  restart of the hub. A sleeping device no longer joins a group that a
  restored backup does not have.
- A command, console or reporting request to a device that is removed before
  it answers ends with the error `not_found`; before, the client got no
  result.
