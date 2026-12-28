### Fixes

- A Toggle could run twice, on any device, when its acknowledgement or answer was lost: the hub sent it again although the device had already switched. The hub now sends it once, and the command ends with an error when nothing comes back. The same goes for relative steps of brightness, colour and temperature and for manufacturer-specific commands. On and Off were never affected.
