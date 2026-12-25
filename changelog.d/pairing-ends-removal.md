### Fixes

- **A device paired again while its removal is still waiting stays paired.** The
  removal of a sleepy device waits up to 24 hours for it to wake up. If the
  device was reset and paired again in that time, it got the old request to leave
  and was removed at once. Pairing it again now cancels the removal.
