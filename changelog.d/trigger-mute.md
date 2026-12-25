### Fixes

- **IKEA STYRBAR: holding an arrow no longer fires `on`** (#415). The remote
  sends an `on` that no button press caused at the start of every arrow hold,
  and automations on `on` ran with it. The hub now drops it; a real press of On
  is not delayed. This needs the STYRBAR's new definition from the catalog. That
  definition also has no `recall_scene` event any more: the remote sent it only
  in the middle of an arrow hold. An automation on it no longer runs; use
  `arrow_left_hold` or `arrow_right_hold`. Older hubs that take the new
  definition still fire the `on`. For authors of definitions: `x-mute`
  ([docs/device-support.md](docs/device-support.md#67-events-and-buttons)).
