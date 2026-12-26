### Fixes

- After a restart of the hub "last seen" is the time a device was heard last
  again, not the time of the start, also before the hub knows the time (#497).
  A battery device that had been silent for more than a day before the
  restart (the limit of the device and 6 h) becomes unavailable about a minute
  after it, instead of 25 h later or, on a hub that restarts daily, never. Its
  next frame brings it back. After a restore, an import or an adoption of
  records it counts from there, as before.
- After the update from an older version a device that has not been heard yet
  may still show the time of an earlier start: the older version has stored
  that. It only becomes unavailable later for it, never too early.
