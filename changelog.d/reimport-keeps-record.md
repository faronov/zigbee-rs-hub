### Fixes

- **A device imported again right after an import removed it is stored**: the
  second import wrote its record and then ran the deletion the first had left
  for later. The hub said `stored: true`, but the device was gone if the power
  failed in the next seconds.
