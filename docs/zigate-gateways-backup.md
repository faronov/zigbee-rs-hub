**English** | [Русский](zigate-gateways-backup.ru.md)

# Stage 1: back up the radio of a JN5169 gateway (read only)

For testers with a Xiaomi Gateway EU **DGNWG05LM** or an Aqara Hub
**ZHWG11LM** running [OpenLumi](https://openlumi.github.io/). This stage
changes nothing on the chip: a small tool reads the gateway's Zigbee chip
(JN5169) and stores a full copy of it: its firmware (flash) and its network
(EEPROM). It finds out whether these gateways can be backed up at all, and
the copy is your way back before stage 2 (the zigbee-rs hub and its radio
firmware) replaces anything.

**Status: the tool and the script have run only against a simulated chip
and stub services, never on a gateway: that is what this stage tests.**

## What is in the kit

- `gateway/jn516x-tool-readonly-linux-armv7`: static armv7, 3.5 MB; source
  [hwlab](https://github.com/faronov/hwlab) `cmd/jn516x-tool`, built with
  `-tags jn516x_readonly`: `info`, `backup`, `check` and `verify` only. It
  contains no erase, no flash or EEPROM write and no restore. It needs root
  for the hardware (`check` does not).
- `gateway/openlumi-backup.sh`: does the whole procedure (below).
- `gateway/SHA256SUMS`, and `SHA256SUMS` for the whole kit.

The tool resets the chip into its bootloader through GPIO 40 and 41, as
OpenLumi's `jnflash` does, and at the end back into its firmware. It reads
the EEPROM through NXP's `FlashProgrammerExtension_JN5169.bin`, which
OpenLumi's `jntools` package installs in `/usr/share/iot/` (not in the kit).
That file is code the chip runs, so the tool runs only OpenLumi's (SHA-256
`3a703b62be6ac85bd2e1113488a507715553f1fda0264997513445f785f2903e`,
the same in OpenLumi 22.03 to 25.12) and refuses any other.

## Steps

1. **On your computer**, check the kit and stop if anything fails:

   ```sh
   sha256sum -c SHA256SUMS          # macOS: shasum -a 256 -c SHA256SUMS
   ```

2. **Copy** the `gateway` directory (OpenWrt's Dropbear has no SFTP, hence
   `-O`):

   ```sh
   scp -O -r gateway root@GATEWAY:/tmp/jn-kit
   ```

3. **On the gateway** (SSH as root), run the script:

   ```sh
   sh /tmp/jn-kit/openlumi-backup.sh
   ```

   It checks the tool against `SHA256SUMS` (and stops if it does not
   match: then copy it again, do not run it), notes which services hold the
   chip's port `/dev/ttymxc1` (and `zigbee2mqtt`, `zesp32` if they run),
   stops them, runs `info`, `backup` and `check`, and **starts exactly those
   services again on every exit**: success, an error, a protected chip,
   Ctrl-C, or a dropped SSH session. A process that holds the port and is no
   service it can restart (say, something you started by hand) makes it
   refuse before anything is stopped.

   The Zigbee network is off the air while it runs. Estimated time: about a
   minute (the tool talks at 1 Mbit/s, as OpenLumi's `jnprogrammer`), up to
   about 6 minutes if the link falls back to 38,400 Bd; not yet timed on a
   gateway.

   The backup goes to a new directory `/tmp/jn-backup-DATE` (name another
   as the argument; it must not exist), the report beside it as
   `/tmp/jn-backup-DATE.report.txt`. The last lines say `RESULT: …`.

4. **Copy the backup and the report off the gateway** (`/tmp` is RAM and
   is gone at the next reboot) and check the copy on your computer:

   ```sh
   scp -O -r root@GATEWAY:/tmp/jn-backup-DATE root@GATEWAY:/tmp/jn-backup-DATE.report.txt .
   cd jn-backup-DATE && sha256sum -c SHA256SUMS     # macOS: shasum -a 256 -c SHA256SUMS
   ```

   Every line must say `OK`, and the sums must be the ones at the end of
   the report. If not, copy again. Keep the backup safe: it holds your
   network key, link keys and frame counters: **never share it**, not in a
   report either.

How the backup is proven: the tool reads the flash twice and the EEPROM
twice and stores them only when both reads agree (files written in full
before they get their names, `SHA256SUMS` last), `check` compares them with
the manifest, and `sha256sum -c` proves the copy on your computer.

`verify` (optional, not part of the procedure) reads the chip a third time
in a new bootloader session and compares. The firmware has run in between
and may have saved records (a ZiGate does at start), so a difference there
does not mean the backup is wrong.

## What to send back

The report file `jn-backup-DATE.report.txt` (it holds no keys: board,
OpenWrt release, `jntools` version, the extension's checksum, the tool's
output, which services were stopped and started) and the result of
`sha256sum -c` in step 4. Not the backup files.

## RESULT lines and messages

| Result or message | Meaning, what to do |
|---|---|
| `RESULT: backup complete and checked` | Done: step 4 |
| `RESULT: the chip is read protected` (exit 3) | No backup is possible on this gateway: send the report |
| `the EEPROM (the network) is not reachable` | The extension is missing or not OpenLumi's: send the report |
| `the two … reads disagree` | Unreliable serial link: run the script again; send the report |
| `RESULT: the chip may still be in its bootloader` (exit 5) | Run the script again (with a new directory); if it says the same, power the gateway off and on |
| `the tool does not match SHA256SUMS` (exit 10) | Copy the kit again; do not run the tool |
| `process … holds /dev/ttymxc1 and is no service …` (exit 10) | Stop that program yourself, run again, start it afterwards |
| `run as root` (exit 10) | Log in as root |
| `… exists: name a new directory` (exit 10) | Give another directory name |
| `FAILED to start again: NAME` | Start it by hand: `/etc/init.d/NAME start` |

**If the script itself is killed** (`kill -9`, a crash of the gateway) it
cannot clean up: nothing recovers automatically. The report's line
`services to stop:` lists what to start again (`/etc/init.d/NAME start`);
the chip comes back to its firmware with the next run of the script or a
full power cycle of the gateway.
