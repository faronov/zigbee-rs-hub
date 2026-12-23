### Fixes

- **A hub installed from the updater after a crash loop starts at once.** The
  crashes counted as quick resets, so the first start of the new image was
  the sixth and went back to the updater, which then had to be told to start
  the hub. Recorded crashes and software restarts no longer count.
