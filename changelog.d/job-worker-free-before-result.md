### Fixes

- **A job started right after another one's result is no longer refused
  for low memory.** The job thread was marked free only after it had sent
  its result. On a hub with a fragmented heap, a client that started the
  next scan or diagnostics as soon as the result came could get `busy`
  ("low memory … try again when the running job ended") although no job
  was running.
