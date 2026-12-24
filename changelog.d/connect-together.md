### Changes

- **ESP hubs: a client that reads slowly is told how things are, not each
  step.** While it catches up, for example behind its own snapshot, it gets
  one `entity_state` for each entity that changed and one `device_updated`
  for each device. Before, every report was queued for it, and it was
  disconnected when they were too many. Button presses and other events are
  still sent each.

### Fixes

- **Hubs without PSRAM no longer run out of memory when Home Assistant and a
  browser connect at the same moment** to a hub with two dozen busy devices.
  One gets its snapshot after the other, up to 8 s later, nothing is queued
  behind what a client has not taken while memory is short, and `hub/system`,
  which both ask for again and again, needs a third of the memory.
