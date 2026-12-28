### Fixes

- A restore, an import or a network reset on a hub whose store takes no more writes no longer advises `skip_backup`, which cannot help there. It says what is wrong with the store instead.
- Z-Stack: a restore also writes the network's PAN ID into the radio's configuration. The PAN ID of a temporary network stayed there. No effect on the running network is known.
