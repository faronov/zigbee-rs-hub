**English** | [Русский](zigate-gateways-backup.ru.md)

# Stage 1: back up the radio of a JN5169 gateway (read only)

For testers with a Xiaomi Gateway EU **DGNWG05LM** or an Aqara Hub
**ZHWG11LM** running [OpenLumi](https://openlumi.github.io/). This stage
changes nothing: one small tool reads the gateway's Zigbee chip (JN5169)
and stores a full copy of it: its firmware (flash) and its network
(EEPROM). It finds out whether these gateways can be backed up at all, and
the copy is your way back before stage 2 (the zigbee-rs hub and its radio
firmware) replaces anything.

**Status: the tool has run only against a simulated chip, never on a
gateway: that is what this stage tests.**

## What it does and does not do

- `jn516x-tool-readonly-linux-armv7` (static armv7, 3.5 MB; source:
  [hwlab](https://github.com/faronov/hwlab) `cmd/jn516x-tool`, built with
  `-tags jn516x_readonly`) has `info`, `backup`, `verify` and `check` only.
  This build contains no erase, no flash or EEPROM write and no restore.
- To talk to the chip it resets it into its bootloader through GPIO 40 and
  41, as OpenLumi's `jnflash` does, and at the end resets it back into its
  firmware. The Zigbee network is off the air for that time (`info` a few
  seconds, `backup` about a minute by estimate, not yet timed on a gateway)
  and comes back as it was.
- The EEPROM is read through NXP's `FlashProgrammerExtension_JN5169.bin`,
  which OpenLumi's `jntools` package installs in `/usr/share/iot/`; the
  kit does not include it.

## Steps

All on the gateway's shell (SSH as root), except steps 1 and 7.

1. **Copy** the tool (from your computer; OpenWrt's Dropbear has no SFTP,
   hence `-O`):

   ```sh
   scp -O jn516x-tool-readonly-linux-armv7 root@GATEWAY:/tmp/
   ```

2. **Check** it and make it executable:

   ```sh
   echo "49665635902b0882708bb95ff1d26f26962500088da8ac3e37f662251abea524  /tmp/jn516x-tool-readonly-linux-armv7" | sha256sum -c -
   chmod +x /tmp/jn516x-tool-readonly-linux-armv7
   ```

3. **Stop whatever holds the chip's port `/dev/ttymxc1`** (those
   installed: `ls /etc/init.d`). The tool refuses to start while any
   process holds it.

   ```sh
   /etc/init.d/zigbee2mqtt stop
   /etc/init.d/zesp32 stop
   /etc/init.d/homeassistant stop   # if ZHA uses the ZiGate
   ```

4. **Info** (reads only):

   ```sh
   /tmp/jn516x-tool-readonly-linux-armv7 info
   ```

   `protection level 0 (no protection)` and `backup possible`: go on.
   `level 1`: the chip is read protected; no backup is possible. Send the
   output; stop here.

5. **Backup**, then **verify** (a third read, compared with the copy):

   ```sh
   /tmp/jn516x-tool-readonly-linux-armv7 backup /tmp/jn-backup
   /tmp/jn516x-tool-readonly-linux-armv7 verify /tmp/jn-backup
   ```

   The backup reads the flash twice and the EEPROM twice and stores them
   only when both reads agree, with a manifest and `SHA256SUMS`. Without
   the EEPROM it fails (it says why, e.g. the extension is missing in
   `/usr/share/iot/`): send that output; a flash-only copy (`--eeprom off`)
   is no way back.

6. **Restart** what you stopped in step 3 (`/etc/init.d/zigbee2mqtt
   start` and so on). The gateway works as before.

7. **Copy the backup off the gateway** (`/tmp` is RAM and is gone at the
   next reboot) and check the copy on your computer:

   ```sh
   scp -O -r root@GATEWAY:/tmp/jn-backup ./jn-backup-GATEWAY
   cd jn-backup-GATEWAY && sha256sum -c SHA256SUMS     # macOS: shasum -a 256 -c SHA256SUMS
   ```

   Keep it safe. It holds your network key, link keys and frame
   counters: **never share it**, not in a report either.

## What to send back

The text output of steps 4 and 5 (not the backup files), the result of
`sha256sum -c` in step 7, and:

```sh
cat /tmp/sysinfo/board_name /etc/openwrt_release
opkg list-installed jntools 2>/dev/null || apk list -I jntools
ls -l /usr/share/iot/
```

## When something fails

| Message, exit status | Meaning |
|---|---|
| `… is held by PID (name)` | That process still has the port: stop it, run again |
| `cannot check which processes hold …` | Not run as root: run as root |
| `no answer from the JN516x bootloader` | The chip did not start its bootloader: send the output |
| exit status 3, `read protected` | No backup is possible on this chip: send the output |
| `the EEPROM (the network) is not reachable` | NXP's extension is missing: send `ls -l /usr/share/iot/` |
| `the two … reads disagree` | The serial link is unreliable at 1 MBd: run again with `--baud 38400` |
| `the chip may still be in its bootloader` | Run `info` once more, or reboot the gateway; send the output |
