### Fixes

- **Hubs use far less memory for the messages waiting for a client's
  confirmation.** Each message took two network buffers of 1.5 KB however
  short it was, one for its header alone. Header and content go together now,
  and several short messages waiting for one client share a buffer. Hubs
  without PSRAM with two dozen busy devices had only a few KB left at such
  moments.
