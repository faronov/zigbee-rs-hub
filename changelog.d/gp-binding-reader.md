### Changes

- **Hubs with Green Power: images about 15 KB smaller.** The hub reads the
  requests for switch bindings (`gp/bindings/create`, `gp/bindings/update`)
  with code of its own. It accepts the same requests as before; an error
  now names the field and the structure it is in.
