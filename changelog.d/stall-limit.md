### Fixes

- **A radio gap of 1.5 to 4 s no longer disconnects the hub's clients**: lost
  data is sent again after 1.5 s and after 4.5 s, but a client that took
  nothing for 4 s was closed before the second time, so Home Assistant and the
  web page both had to connect and load everything again. The limit is 6 s
  now.
