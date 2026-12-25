### Fixes

- Hubs without PSRAM: a group with many members, or many groups at once, no
  longer uses up the memory while it is made. At most 8 requests about groups
  and bindings are on their way at a time, and at most 4 for each sleeping
  device; the others follow as these are answered, removals first. A member
  stays `pending` until its turn comes. A group with many scenes takes less
  memory in the lists.
- A hub with many groups answers sooner after a start: it no longer makes a
  message for each group every second only to see whether it changed.
