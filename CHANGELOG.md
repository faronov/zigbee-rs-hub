# Changelog

User-facing changes of the hub firmware releases (`hub-v*` tags). The
release workflow (`.github/workflows/hub-release.yml`) puts the release's
section at the top of its GitHub release notes, above the generated
install instructions and the list of merged pull requests. A pre-release
`X.Y.Z-rc.N` uses its own section if there is one, else `X.Y.Z`'s.

Changes not released yet are fragments in [changelog.d/](changelog.d/), one
file per pull request; the release pull request assembles them into its
section (`tools/changelog.py build`, [CONTRIBUTING.md](CONTRIBUTING.md#changelog)).

## 0.7.13 (2027-01-02)

### What's new

- [Network Doctor](docs/network-health.md) suggests what to check. Black Box shows recent incidents, even if the page was closed.
- Developer edition: [Device Lab](docs/device-support.md#147-zcl-console-api-13) records a device's frames in ZCL, compares reported values and saves the recording as JSON.
- Run the hub on an original Raspberry Pi Zero, Zero W or Pi 1 with the separate signed [Linux `armv6` binary](docs/linux.md).

## 0.7.12 (2027-01-02)

### What's new

- **Devices that report very often**, such as Tuya presence sensors, no longer fill the hub's memory until it restarts ([#558](https://github.com/faronov/zigbee-rs-hub/issues/558))
- **EFEKTA Air Freshener:** one *Spray* switch that follows the device ([#560](https://github.com/faronov/zigbee-rs-hub/pull/560))
- **Illuminance** in lux or as the sensor's raw reading ([#560](https://github.com/faronov/zigbee-rs-hub/pull/560))
- **Definition editor:** line numbers, a jump to the error, and catalog definitions open without changes by hand ([#560](https://github.com/faronov/zigbee-rs-hub/pull/560), [#559](https://github.com/faronov/zigbee-rs-hub/pull/559))
- **ZiGate:** the hub finds its way back after a failed reconnect and sees a network that formed late ([#456](https://github.com/faronov/zigbee-rs-hub/issues/456))

### Before you update

- Only with an EFEKTA Air Freshener: use the new switch in your automations instead of the button or the action

## 0.7.11 (2026-12-30)

A new Thread BR board or ZBBridge-PR2 no longer needs a second program for its
radio: when the radio does not answer, the hub's page installs its firmware with
one button. Buttons that report their presses in their own way can fire events,
the first is the SONOFF SNZB-01M. An update keeps the network, the devices, the
settings, the groups and the bindings. The updater stays `zrh-safeboot` 0.2.3;
the API is 1.21.

### Highlights

- **The radio's firmware with one button** (Thread BR board, SONOFF
  ZBBridge-PR2). It works for a radio that is empty, has another maker's firmware
  or no longer starts. The hub looks at the radio's memory first, takes only
  signed files that fit it, and never touches a radio that works.
- **SONOFF SNZB-01M: all four buttons with their 16 actions** instead of only
  *on* and *off*, once your hub has the button's new definition.
- **"configure partial" goes away** on devices that ignore a reporting setting.

### Before you update

- **zigbee-rs radio: update it to 0.1.17 after the hub**, if you have not yet
  (Settings › Zigbee radio firmware). Battery devices then answer again sooner
  when a message was lost.
- **Some buttons get new action names when the new catalog arrives.** That is
  within some days of this release, and the hub fetches it by itself (Catalog ›
  *Update now* gets it at once). The buttons stay paired, but automations on the
  old names no longer run. Please check them then:
  - SONOFF SNZB-01 and SNZB-01P, Develco SBTZB-110, **on every hub version**:
    `toggle` becomes `single`, `on` becomes `double`, `off` becomes `long`.
  - SONOFF SNZB-01M and twelve other buttons, on this hub: `on`, `off` and `toggle`
    are replaced by one action per kind of press.
  - The full list is in the notes of the
    [catalog's releases](https://github.com/faronov/zigbee-rs-definitions/releases).
- **Home Assistant:** the integration 0.16.2 works with this version. 0.16.3 adds
  readable names for the SNZB-01M's actions.
- **From 0.7.9 or older:** read *Before you update* under
  [0.7.10](https://github.com/faronov/zigbee-rs-hub/blob/main/CHANGELOG.md#0710-2026-12-29),
  too.

### Upgrading from 0.7.x or 0.6.x

- **ESP hubs with an updater**: Settings › Firmware › Check for update, then
  Install, or Home Assistant's update entity. The Dongle Max updates itself,
  the Linux hub by its package, image or add-on.
- **The updater** is unchanged since 0.7.3 (0.2.3); this release works with
  every older one.
- **The way back to 0.7.10** keeps the network, the devices and the settings.

### New

- **A radio without firmware: the hub's own page installs it** (Thread BR board, ZBBridge-PR2). When the ESP32-H2 does not answer, Settings › Zigbee radio firmware says so in plain words and offers one button that installs the newest signed zigbee-rs radio firmware: application, bootloader and partition table, for the size and layout of the H2's flash, which the hub now reads itself. Right before it writes, the hub checks that the radio still does not answer and that the files are signed and fit it; otherwise it says why and writes nothing. If the hub has records of a network, the card says what the install means for it and links to the last backup ([docs/updating.md](https://github.com/faronov/zigbee-rs-hub/blob/main/docs/updating.md#a-radio-that-does-not-answer)). API 1.21: `ncp/update/probe`, `method: "recover"` in `ncp/update/start`, and `silent` in `ncp/update/status`.
- **Buttons that report their presses as an attribute can fire events** ([#459](https://github.com/faronov/zigbee-rs-hub/issues/459)). The first is the SONOFF SNZB-01M four-way button: with its new definition from the catalog it gives its 16 actions (`single_button_1` … `triple_button_4`) instead of `on` and `off`. You do not need to pair it again. Older hubs skip such a definition and treat the button as before. For authors of definitions: `attr` triggers ([docs/device-support.md](https://github.com/faronov/zigbee-rs-hub/blob/main/docs/device-support.md#67-events-and-buttons)).

### Fixes

- The radio firmware card shows why a flash was refused. Before, *Flash…* on a radio that did not answer said "Flashing…" and then nothing. It now says that the hub cannot back the radio up, asks for confirmation, and goes on.
- *Check for update* no longer says that a radio is up to date when the radio does not answer.
- Thread BR board, ZBBridge-PR2: the hub resets a radio that has never answered only twice after its start. Before, it went on, and a reset could interrupt the web flasher on the radio's own USB port.
- **"configure partial" no longer stays for ever after a reporting setting the device never confirmed** ([#491](https://github.com/faronov/zigbee-rs-hub/issues/491)). Some devices ignore reporting settings. When you set such a setting back to Default, the hub kept telling the device to go back to its own reporting, up to once an hour, with no end and no way to stop it. Now Default drops a setting that was never confirmed and sends nothing. If a return to the device's own reporting is already waiting, the hub gives it up after an hour in which the device is heard but does not answer, or at once when you set Default again. A device that is switched off still gets it when it is back ([docs/device-support.md](https://github.com/faronov/zigbee-rs-hub/blob/main/docs/device-support.md#52-reporting-defaults)).

### Known limitations

- **The one-button install was tested on a ZBBridge-PR2**, whose radio has 2 MB of
  memory, not on a Thread BR board. A power cut in the middle was not tested; a
  restart of the hub in the middle was, and the button worked again after it.
- **Its files come through your browser**, so the browser needs the internet and
  the page must stay open until the radio runs.
- **The known limitations of
  [0.7.10](https://github.com/faronov/zigbee-rs-hub/blob/main/CHANGELOG.md#0710-2026-12-29)
  still apply.**

## 0.7.10 (2026-12-29)

A Toggle no longer runs twice when its answer is lost, and after a move to
another network the hub leaves the devices of the former one alone. An update
keeps the network, the devices, the settings, the groups and the bindings. The
updater stays `zrh-safeboot` 0.2.3; the API is 1.20.

### Highlights

- **A Toggle is sent once.** When the radio lost the acknowledgement or the
  answer, the hub sent it again, and a light that had already gone on went off.
  Now the command ends with an error instead: look at the light and press again.
  Steps of brightness, colour and temperature and the manufacturers' own commands
  are sent once, too. On and Off are repeated as before: they do no harm twice.
- **Another network, no messages to old addresses.** After a restore, an import
  or a reset, the devices of the former network stay in the hub with their names
  and settings, but without an address. The hub sends them nothing until it
  hears from them.

### Before you update

- **Update the hub before the radio.** A coming version of the zigbee-rs radio
  firmware (NCP 0.1.17) repeats a message to a sleeping device more patiently.
  With an older hub a Toggle could then run twice more often.
- **An automation that toggles** can now see an error where the hub repeated the
  command before. Where it matters, use On and Off.
- **Home Assistant:** the integration 0.16.2 works with this version; nothing to
  do.
- **From 0.7.8 or older:** read *Before you update* under
  [0.7.9](https://github.com/faronov/zigbee-rs-hub/blob/main/CHANGELOG.md#079-2026-12-28),
  too.

### Upgrading from 0.7.x or 0.6.x

- **ESP hubs with an updater**: Settings › Firmware › Check for update, then
  Install, or Home Assistant's update entity. The Dongle Max updates itself,
  the Linux hub by its package, image or add-on.
- **The updater** is unchanged since 0.7.3 (0.2.3); this release works with
  every older one.
- **The way back to 0.7.9** keeps the network, the devices and the settings.

### Fixes

- After another network replaced the hub's network (a restore, a reset or an import), the hub still sent to the addresses its devices had in the former one, and listed them in the backups of the new one ([#535](https://github.com/faronov/zigbee-rs-hub/issues/535)). They now stay in the hub with their names and settings, but without an address: the hub sends them nothing until it hears from them, and a backup lists them only if the radio itself still has a key for them. When you restore a backup of the former network, the devices it names have their addresses back.
- A Toggle could run twice, on any device, when its acknowledgement or answer was lost: the hub sent it again although the device had already switched. The hub now sends it once, and the command ends with an error when nothing comes back. The same goes for relative steps of brightness, colour and temperature and for manufacturer-specific commands. On and Off were never affected.
- A restore, an import or a network reset on a hub whose store takes no more writes no longer advises `skip_backup`, which cannot help there. It says what is wrong with the store instead.
- Z-Stack: a restore also writes the network's PAN ID into the radio's configuration. The PAN ID of a temporary network stayed there. No effect on the running network is known.

### Known limitations

- **Devices of a former network from a move made with 0.7.9 or older** keep their
  old addresses until the next move or until you remove them.
- **The known limitations of
  [0.7.9](https://github.com/faronov/zigbee-rs-hub/blob/main/CHANGELOG.md#079-2026-12-28)
  still apply**, except the one about the devices of a former network.

## 0.7.9 (2026-12-28)

Moving a network to a radio of another maker is safer: the hub counts the lost
keys right, asks where it said nothing, and refuses a Zigbee2MQTT file it would
read wrongly. Requests that are too long for the radio say so, and a store that
takes no more writes no longer hides it. An update keeps the network, the
devices, the settings, the groups and the bindings. The updater stays
`zrh-safeboot` 0.2.3; the API is 1.20.

### Highlights

- **From an EmberZNet radio to a Z-Stack radio, the hub asks first.** Such a
  radio cannot make the keys that EmberZNet makes from its root key. Until now
  the hub moved the network without a word about it.
- **From a zigbee-rs radio to an EmberZNet radio, no wrong warning.** Keys the
  new radio makes itself no longer count as lost, nor take places in its table.
- **Zigbee2MQTT files of EmberZNet radios are refused**, with the reason.
  Before, the hub would have started a network the devices do not know.
- **A request that is too long is refused at once**, with its length and the
  radio's limit.

### Before you update

- **zigbee-rs radio: update it to NCP 0.1.16, too** (Settings › Zigbee radio
  firmware). It cures a fault of ESP32-H2 radios: after an update they could
  hardly hear weak devices. Nothing has to be unplugged. The order of the two
  updates does not matter.
- **If you chose the channel by the hub's advice** with such a radio, look at the
  advice once more after the radio's update. If the network works well, leave the
  channel as it is.
- **A store that is full since a version before 0.5.0** now shows an error on the
  web page. The hub works, but keeps no change over a restart. The message names
  the way out: download a backup, install the hub again with its flash erased,
  restore the backup.
- **Home Assistant:** the integration 0.16.1 works with this version; nothing to
  do.
- **From 0.7.7 or older:** read *Before you update* under
  [0.7.8](https://github.com/faronov/zigbee-rs-hub/blob/main/CHANGELOG.md#078-2026-12-27),
  too.

### Upgrading from 0.7.x or 0.6.x

- **ESP hubs with an updater**: Settings › Firmware › Check for update, then
  Install, or Home Assistant's update entity. The Dongle Max updates itself,
  the Linux hub by its package, image or add-on.
- **The updater** is unchanged since 0.7.3 (0.2.3); this release works with
  every older one.
- **The way back to 0.7.8** keeps the network, the devices and the settings.

### New

- `hub/info` tells the hub's firmware version in a field of its own, `version` (API 1.20). Before, clients had to read it from the hub's name, which does not hold it when a Linux hub is started with a name of its own.

### Fixes

- The question about lost link keys when a network moves to another kind of radio is right in more cases ([#529](https://github.com/faronov/zigbee-rs-hub/issues/529)):
  - From a zigbee-rs radio to an EmberZNet radio (for example a Dongle Max back on SONOFF's firmware): keys the new radio makes itself from the root key in the backup are no longer counted as lost, and no longer take places in its key table. Keys of install codes get the places first.
  - From an EmberZNet radio to a Z-Stack radio: the hub now asks before the restore, because a Z-Stack radio cannot make these keys. Before, it said nothing. The hub also keeps its last backup from the EmberZNet radio, the only one with the root key, until the devices have new keys.
- A backup or import from Zigbee2MQTT with an EmberZNet radio (`ember` or `ezsp` adapter) is refused with an explanation, and nothing is changed ([#533](https://github.com/faronov/zigbee-rs-hub/issues/533)). Zigbee2MQTT writes the addresses of these radios in another byte order, so the hub would have started a network that the devices do not know. Files from Z-Stack radios and from ZHA are not affected.
- A hub updated from a version before 0.5.0 whose store was completely full after an interrupted compaction could read a lower frame counter limit at its second start than at its first, and stored nothing any more without saying so. The limit is now never read lower: it is stored where there is room, else raised again at every start. A store that takes no more writes says so on the web page and in `hub/system`, with the way out: download a backup, install the hub again with its flash erased, restore the backup ([#525](https://github.com/faronov/zigbee-rs-hub/issues/525)).
- A request that is too long for one radio message (for example a read of many attributes at once in the ZCL console) says so, with its length, the radio's limit and what to do. Before, it failed after two attempts with "queue full or network down". It is no longer sent at all. When the radio refuses a request for another reason, the error names that reason ([#521](https://github.com/faronov/zigbee-rs-hub/issues/521)).

### Known limitations

- **The move between radios of different makers was tested on real radios, but
  with made-up devices**: which keys arrive, the questions, the refusals and the
  way back. No real device was moved from an EmberZNet to a Z-Stack radio with
  this version. Keep the old radio as it is until your devices answer on the new
  one, and never run both at the same time.
- **After a restore onto another network the device list still shows the devices
  of the former one**, and the next backup names them, without keys. Remove them
  by hand ([#535](https://github.com/faronov/zigbee-rs-hub/issues/535)).
- **A store that is full since a version before 0.5.0 is not repaired**, only
  reported. This was tested with stores made full on purpose, on a Linux hub with
  simulated radios and on an ESP32 board without a radio.
- **The known limitations of
  [0.7.8](https://github.com/faronov/zigbee-rs-hub/blob/main/CHANGELOG.md#078-2026-12-27)
  still apply.**

## 0.7.8 (2026-12-27)

Moving a network is safer: a restore says beforehand when devices would lose
their keys, and a device that was reset pairs again at the first attempt.
"Last seen" is right after a restart, requests to devices no longer get lost,
and groups no longer use up the memory of hubs without PSRAM. An update keeps
the network, the devices, the settings, the groups and the bindings. The updater
stays `zrh-safeboot` 0.2.3; the API is 1.19.

### Highlights

- **Restore, import and a change of the radio ask before link keys are lost.**
  A radio keeps the keys of a limited number of devices. The hub now says
  before it changes anything how many devices are affected, and goes on only
  when you accept it.
- **After a restore a device pairs again at the first attempt**, with a backup
  made by this version.
- **"Last seen" is the time a device was heard last**, also after a restart of
  the hub. A dead battery device no longer looks fresh after each restart.
- **Requests, groups and bindings arrive.** A request that met a busy radio is
  sent again, and an older one no longer undoes a newer one.
- **Hubs without PSRAM: many groups, scenes and bindings no longer use up the
  memory** ([#448](https://github.com/faronov/zigbee-rs-hub/issues/448)).
- **More free memory on the AVATTO GW90-TI**, as the ZB-GW03 and the HMG-01
  Plus got with 0.7.7.
- **A zigbee-rs radio that is in trouble says so**: the network card warns when
  its Zigbee stack keeps failing, and counts its restarts.

### Before you update

- **zigbee-rs radio: update it to NCP 0.1.15, too** (Settings › Zigbee radio
  firmware). Its release notes name a security fix. With more than 64 devices do
  it before you restore a backup or change the radio: up to 0.1.13 the radio
  keeps only 64 link keys.
- **Make a new backup after the update.** Only a backup made by this version
  says which link keys were negotiated; that is what lets a device pair again
  at the first attempt after a restore.
- **A battery device can become unavailable about a minute after a start** when
  it had been silent for longer than its limit (at least 25 h) and 6 h before.
  That is meant: until now the start hid it. Its next frame brings it back.
- **The AVATTO GW90-TI's hub now uses one of the ESP32's two cores**, for the
  additional memory. It can answer somewhat slower, as the ZB-GW03 does.
- **Home Assistant:** the integration 0.16.0 has the option to go on with a
  restore or an import without every link key, and a repair issue for a radio
  that keeps restarting. With 0.15.0 such a restore stops with the hub's
  message; go on from the hub's own page.
  An integration older than 0.12.1 does not offer this version at all, its
  update check fails: update the integration first.
- **From 0.7.6 or older:** read *Before you update* under
  [0.7.7](https://github.com/faronov/zigbee-rs-hub/blob/main/CHANGELOG.md#077-2026-12-25),
  too.

### Upgrading from 0.7.x or 0.6.x

- **ESP hubs with an updater**: Settings › Firmware › Check for update, then
  Install, or Home Assistant's update entity. The Dongle Max updates itself,
  the Linux hub by its package, image or add-on.
- **The updater** is unchanged since 0.7.3 (0.2.3); this release works with
  every older one.
- **The way back to 0.7.7** keeps the network, the devices and the settings.

### New

- When the Zigbee stack of a zigbee-rs radio keeps failing, the network card
  warns: for how long, and when the radio restarts itself. The network stays.
  The card and the diagnostics count these restarts since the hub's start and
  show the last one. For radios with NCP 0.1.15 or newer. API 1.19: `stack` in
  `network/info`.
- The diagnostics name one more counter of the radio, `mac_rx_dropped`: received
  frames it dropped because its queue was full.
- A restore, an import or a move to another radio says beforehand when the
  radio cannot keep the link keys of all devices, and goes on only when you
  accept it. It also asks when it cannot find out how many the radio keeps (a
  Z-Stack stick that never had a network). A zigbee-rs radio up to NCP 0.1.13
  keeps 64 keys: **update the radio to 0.1.15 before you restore a larger
  network.** The answer names the devices without a key: they keep working, but
  may have to be paired again when they lose the network.
- The last backup with all link keys stays on the hub beside the newer ones
  as long as these lack keys. *Last automatic backup* offers it too.
- After an update of the radio's firmware the hub puts the network back by
  itself only when no link key is lost. Else the radio's page says how many
  fit, and *Restore network* goes on after you confirm it.
- `hubctl import` has `--confirm-fewer-keys`. API 1.19.

### Changes

- **Smaller images for the ESP32-S3 Thread BR board, the ZBBridge-PR2 and the
  Dongle Max**: 19 to 22 KB less than in 0.7.7, although this release does more.
  The other images are about as large as before. The Thread BR images for 4 MB
  flash leave out crypto that only TLS uses; WPA2 and WPA3 networks, updates and
  the device catalog work as before.
- **More free memory on the AVATTO GW90-TI** (`zrh-gw90`): as on `zrh-gw03`
  and the lite edition, devices, entities and definitions are kept in the
  ESP32's IRAM as far as they fit. In a test 33 devices of different models
  left 91 KB of the ordinary memory free at the lowest point, 45 KB
  without. The hub uses one core for it. The device limit stays 33. See
  [iram-heap.md](https://github.com/faronov/zigbee-rs-hub/blob/main/docs/iram-heap.md).

### Fixes

- With an EmberZNet or Z-Stack radio, a Green Power switch that lists more than
  16 commands can be paired.
- A backup from a zigbee-rs radio with NCP 0.1.15 or newer no longer fails when
  a device joins or leaves while it is read: the hub reads it again, up to three
  times.
- The link to a zigbee-rs radio: when the message that lets the radio send more
  is lost, the hub now sends it again while other traffic runs too. Before, the
  radio could hold its events back until the line was quiet.
- When the link to a zigbee-rs radio is reset while it writes a restored
  network, the hub finds out that the restore was done instead of reporting
  a failure. When the radio does not show it, the hub says that the result is
  not known, never that nothing was changed, and keeps the restore as not
  finished (`restore_pending`).
- After a change of the radio a restore that did not finish no longer counts as
  done only because the radio has the same network.
- A restore sent in parts belongs to the connection that sends it and is
  dropped when that closes or after 10 minutes, as an import.
- A restore onto a Z-Stack radio counted link keys as restored whose device
  or entry had no place in the radio's tables.
- A backup that lists a device twice is refused.
- After a restart of the hub "last seen" is the time a device was heard last
  again, not the time of the start, also before the hub knows the time (#497).
  A battery device that had been silent for more than a day before the
  restart (the limit of the device and 6 h) becomes unavailable about a minute
  after it, instead of 25 h later or, on a hub that restarts daily, never. Its
  next frame brings it back. After a restore, an import or an adoption of
  records it counts from there, as before.
- After the update from an older version a device that has not been heard yet
  may still show the time of an earlier start: the older version has stored
  that. It only becomes unavailable later for it, never too early.
- Hubs without PSRAM: a group with many members, or many groups at once, no
  longer uses up the memory while it is made. At most 8 requests about groups
  and bindings are on their way at a time, and at most 4 for each sleeping
  device; the others follow as these are answered, removals first. A member
  stays `pending` until its turn comes. A group with many scenes takes less
  memory in the lists.
- A hub with many groups answers sooner after a start: it no longer makes a
  message for each group every second only to see whether it changed.
- **"Check for update" on the hub's page finds a new hub release at once**, on
  hubs with an updater. Until now it read only the list of the web flasher's
  site, which got 0.7.7 42 minutes after its release. If GitHub does not
  answer, the page uses that list as before.
- Groups take less memory while they change. The report of a lamp takes
  0.5 KB instead of 1.5 KB for each group it is in until it is told. A client
  that is behind gets `group_updated` and `bindings_updated` once for each
  group and device that changed, as they are then, like the states of
  entities. On hubs without PSRAM a lamp in many groups could use up the
  memory.
- A request that got no answer is sent again also when the coordinator was
  busy at that moment; before, it was given up without an error, and a group,
  scene or binding stayed "pending" until the next restart.
- A request that waited for a sleeping device could take the place of a
  newer one to another device, whose answer was then lost. With no free
  sequence number a request is now refused instead of replacing another.
- A frame of a device that only happens to have the number of a request (its
  own command, the answer to another request) no longer ends that request.
- Groups and bindings: an older request no longer undoes a newer one. A lamp
  removed from a group could be put back into it, and a binding deleted
  before a sleeping remote woke was still made on the remote, also after a
  restart of the hub. A sleeping device no longer joins a group that a
  restored backup does not have.
- A command, console or reporting request to a device that is removed before
  it answers ends with the error `not_found`; before, the client got no
  result.
- MQTT: a command that arrives while the bridge takes over all devices from
  the hub again (after an import, or when it fell behind) is no longer lost.
- **A device paired again while its removal is still waiting stays paired.** The
  removal of a sleepy device waits up to 24 hours for it to wake up. If the
  device was reset and paired again in that time, it got the old request to leave
  and was removed at once. Pairing it again now cancels the removal.
- **A device pairs again at the first attempt after a network restore**
  (#494). After a restore onto a zigbee-rs radio, a device that was reset to
  factory settings and paired again without being removed first failed its first
  attempt. The backup now says which keys were negotiated; only the others, such
  as an install code's, keep binding the device to its old key. This needs a
  backup made by this version. The first attempt can still fail with an older
  backup, with one from Zigbee2MQTT or ZHA, and for the devices of a radio that
  an older version restored. Then wait half a minute and try again, or remove
  the device first
  ([docs/install-codes.md](https://github.com/faronov/zigbee-rs-hub/blob/main/docs/install-codes.md#how-it-works)).

### Known limitations

- **`zrh-gw90` with the additional memory has not run on a GW90-TI itself.** Its
  code ran on a test board with the same radio chip; the board's own radio
  connection, Ethernet and the full device catalog are not tested with it. If
  the hub misbehaves after the update, go back to 0.7.7 (Settings › Firmware ›
  Upload firmware file) and report it.
- **The additional memory of `zrh-gw03`, `zrh-lite` and `zrh-lite-znp`** was
  tested on a development board. A ZB-GW03 ran an earlier test build of it over
  Wi-Fi for 12 hours with two devices. Ethernet under load is not tested on any
  board without PSRAM.
- **The 4 MB Thread BR image on a network that takes only WPA3** was tested with
  the same configuration on another ESP32-S3 board, not on the 4 MB Thread BR
  itself.
- **The hub now checks more strictly which frame answers a command.** That was
  tested with simulated devices and two smart plugs of other makers. If a
  device does what it is told but the command ends with `timeout`, please
  report it with its diagnostics.
- **More than 64 devices and a zigbee-rs radio up to NCP 0.1.13:** a restore of
  the network that the radio already runs can end with "restore again", also
  when the radio took the 64 keys it has room for. Update the radio first, then
  restore.
- **Z-Stack radios do not keep where a link key came from.** After a later move
  to a zigbee-rs radio a device that was reset may have to be removed from the
  hub before it pairs again
  ([#516](https://github.com/faronov/zigbee-rs-hub/issues/516)).
- **After a power cut** the entities' `last_changed` and `last_reported` are
  lost ([#509](https://github.com/faronov/zigbee-rs-hub/issues/509)).
- **Green Power:** the pairings are in no backup
  ([#477](https://github.com/faronov/zigbee-rs-hub/issues/477)), a change to or
  from a zigbee-rs radio needs a new pairing
  ([#478](https://github.com/faronov/zigbee-rs-hub/issues/478)), and a light
  cannot run a binding without the hub
  ([#479](https://github.com/faronov/zigbee-rs-hub/issues/479)).
- **MQTT:** after a rename while the broker does not read, an old name's
  availability topic can stay on the broker
  ([#498](https://github.com/faronov/zigbee-rs-hub/issues/498)). The images
  without PSRAM have no MQTT bridge; one of your own can run out of memory with
  many devices ([#484](https://github.com/faronov/zigbee-rs-hub/issues/484)). A
  command that arrives while the bridge cannot keep up is dropped without a word
  ([#524](https://github.com/faronov/zigbee-rs-hub/issues/524)).
- **An image with the same version name over itself** is reported as "no new
  image installed", although it was installed
  ([#511](https://github.com/faronov/zigbee-rs-hub/issues/511)).
- **A zigbee-rs radio on an ESP32-H2 heard almost nothing for about two
  minutes, once**, while it still sent. The cause is not known
  ([zigbee-rs #156](https://github.com/faronov/zigbee-rs/issues/156)).

## 0.7.7 (2026-12-25)

More room for hubs without PSRAM, and no more memory lost over the days:
**install it on every hub without PSRAM** (eWeLink ZB-GW03, AVATTO GW90-TI,
HamGeek HMG-01 Plus and gateways of the same design). And batteryless Green
Power switches now work with EmberZNet and Z-Stack radios, too. An update
keeps the network, the devices, the settings, the groups and the bindings. The
updater stays `zrh-safeboot` 0.2.3; the API is 1.18.

### Highlights

- **Hubs without PSRAM no longer lose memory while they run.** Every finished
  background job (a backup, a diagnostics page, the hourly health sample)
  left about 190 bytes behind, about 4.5 KB a day.
- **Much more free memory on the ZB-GW03 and the HMG-01 Plus** (`zrh-gw03`,
  `zrh-lite`, `zrh-lite-znp`): the devices and their definitions now live in
  a part of the ESP32's memory that was not used before. With 24 devices of
  different models, 78 to 95 KB stay free at the lowest point on a test board,
  where 0.7.5 was down to a few KB or did not start.
- **Green Power with EmberZNet and Z-Stack radios:** batteryless switches and
  sensors can be paired, used and bound to lights, not only with a zigbee-rs
  radio.
- **IKEA STYRBAR: holding an arrow no longer fires `on`.**

### Before you update

- **ZB-GW03 and HMG-01 Plus answer somewhat slower:** the hub uses one of the
  ESP32's two cores for the additional memory. On the ZB-GW03's image a
  request takes 1.05 to 1.4 times as long. The GW90-TI does not have the
  additional memory yet; it keeps both cores.
- **IKEA STYRBAR needs the device catalog 2026.12.25** (or newer). With that
  catalog the remote has no `recall_scene` event any more: use
  `arrow_left_hold` or `arrow_right_hold` in such an automation.
- **Green Power with EmberZNet or Z-Stack radios:**
  - a Z-Stack radio does not hear these devices itself: a router with a Green
    Power proxy has to be near them; the pairing dialog says so;
  - their pairings are in no backup, and they have to be paired again after a
    change between a zigbee-rs radio and one of these. The hub names them;
  - 0.7.6 and older do not know these pairings. After a way back the devices
    are listed as unreadable and do nothing, and work again after the next
    update.
- **From 0.7.4 or older:** Green Power bindings have to be created again; read
  *Before you update* under
  [0.7.5](https://github.com/faronov/zigbee-rs-hub/blob/main/CHANGELOG.md#075-2026-12-24).
- **From 0.7.5 or older, Linux hub in Docker or on OpenWrt:** give it 75 s to
  stop; read *Before you update* under
  [0.7.6](https://github.com/faronov/zigbee-rs-hub/blob/main/CHANGELOG.md#076-2026-12-25).

### Upgrading from 0.7.x or 0.6.x

- **ESP hubs with an updater**: Settings › Firmware › Check for update, then
  Install, or Home Assistant's update entity. The Dongle Max updates itself,
  the Linux hub by its package, image or add-on.
- **The updater** is unchanged since 0.7.3 (0.2.3); this release works with
  every older one.
- **Home Assistant's integration** 0.15.0 and older ones work as before.

### New

- **Green Power with EmberZNet and Z-Stack radios**: batteryless switches
  and sensors can be paired, used and bound to lights with these radios as
  well, not only with a zigbee-rs one. The Zigbee stack that handles them
  runs on the hub. A Z-Stack radio does not hear Green Power devices itself:
  a router with a Green Power proxy has to be near them, and the pairing
  dialog says so. After a change from a zigbee-rs radio to one of these, or
  back, Green Power devices have to be paired again; the hub marks them
  ([docs/device-support.md](docs/device-support.md#131-division-of-work-with-the-ncp)).
- **Backups say what they leave out.** The pairings of Green Power devices are
  in no network backup. The backup now names these devices, and the web page
  tells you before a restore that they have to be paired again on another hub
  or radio.

### Changes

- **More free memory on the lite edition** (`zrh-lite`, `zrh-lite-znp`:
  HamGeek HMG-01 Plus): as on `zrh-gw03`, devices, entities and
  definitions are kept in the ESP32's IRAM as far as they fit. With 24
  devices of different models `zrh-lite` 0.7.5 did not start on a test
  board; now 78 KB stay free at the lowest point. The hub uses one core for
  it. The device limits stay 25 and 33. See
  [iram-heap.md](https://github.com/faronov/zigbee-rs-hub/blob/main/docs/iram-heap.md).
- **More free memory on the eWeLink ZB-GW03**: `zrh-gw03` keeps its
  devices, entities and definitions in the ESP32's IRAM as far as they fit,
  which leaves the ordinary memory for the network and the clients. At the
  lowest point about 80 to 100 KB more stay free: 24 devices of different
  models leave 95 KB where 0.7.5 was down to 4, and 33 of them, with which
  0.7.5 does not start, run. The hub uses one core for it, and answers take
  1.05 to 1.4 times as long. The device limit stays 33. `hub/system` and
  Settings › Hub show the second heap apart (`heap.iram`). See
  [iram-heap.md](https://github.com/faronov/zigbee-rs-hub/blob/main/docs/iram-heap.md).

### Fixes

- **ESP32 images no longer lose memory with each finished job** (#490).
  Every thread that ended left about 190 bytes of internal RAM behind. On
  the images without PSRAM (`zrh-lite`, `zrh-lite-znp`, `zrh-gw03`,
  `zrh-gw90`) each backup, each diagnostics request and the hourly health
  sample runs on a thread of its own, so a hub lost about 4.5 KB a day, and
  one whose backup was requested in a loop ran out of memory within
  minutes.
- **Diagnostics: no "NCP uptime 0 min" on radios that do not tell it.**
  EmberZNet, Z-Stack and ZiGate radios have no uptime to report, and the page
  showed 0. It now leaves the row out, and `network/diagnostics` gives
  `uptime_s: null`. "Free APS slots" is left out on Z-Stack and ZiGate as well:
  the number was the hub's own limit, not the radio's. The "NCP watchdog" row
  no longer says "0 min ago" when the time of the last reset is not known.
- **IKEA STYRBAR: holding an arrow no longer fires `on`** (#415). The remote
  sends an `on` that no button press caused at the start of every arrow hold,
  and automations on `on` ran with it. The hub now drops it; a real press of On
  is not delayed. This needs the STYRBAR's new definition from the catalog. That
  definition also has no `recall_scene` event any more: the remote sent it only
  in the middle of an arrow hold. An automation on it no longer runs; use
  `arrow_left_hold` or `arrow_right_hold`. Older hubs that take the new
  definition still fire the `on`. For authors of definitions: `x-mute`
  ([docs/device-support.md](docs/device-support.md#67-events-and-buttons)).
- **Hubs without PSRAM no longer need one large block of memory for the MQTT
  bridge**: when the bridge started, or fell behind and took over all devices
  again, it had the whole list made as one text (83 KB for 24 devices) and
  built a second copy of its own next to the old one. It now takes the list in
  pieces, as the web page and Home Assistant do, and one record at a time.
- Green Power settings you change (`gp/config`) are kept over a restart and
  written to the radio in every session, again until it confirms them. Before, a
  restart of the radio brought its defaults back while the hub showed yours.
- With the sink on the hub, removing a Green Power device deletes its bindings,
  then its record, before the removal is confirmed. If the store refuses, the
  removal fails and can be repeated.
- The Green Power window opens only when joining would: not with too little
  memory, and with an unavailable store only after you confirm it. It closes
  when memory runs low.
- The frame history and the frame subscription show of raw Green Power
  commands only which command it was and its length: they can carry a key.
- **IKEA E1524/E1810: the hub answers the remote's version read** (#416). The
  remote reads the Basic ApplicationVersion of the hub, which said it has
  none. The hub now answers 99, as Zigbee2MQTT does: according to its code the
  remote may otherwise send repeated arrow clicks instead of arrow hold and
  release. Only this model gets the answer. Not verified on a real remote
  ([docs/device-support.md](docs/device-support.md)).

### Known limitations

- **Tested on a development board, not on the gateways themselves:** the
  additional memory of `zrh-gw03`, `zrh-lite` and `zrh-lite-znp`. A ZB-GW03 ran
  an earlier test build of it over Wi-Fi for 12 hours with two devices.
  Ethernet under load is not tested on any board without PSRAM.
- **The GW90-TI** (`zrh-gw90`) has the limits of 0.7.5: with every device
  another model, count on about 20 devices.
- **Many groups, scenes and bindings can use up the memory of a hub without
  PSRAM** and restart it: on a ZB-GW03 image with 24 devices about 160 group
  members, or six rooms of six lamps with two scenes each, were too many
  before this release. The ZB-GW03 and the HMG-01 Plus have much more room
  now; the GW90-TI and the SLZB-06 are as in 0.7.6
  ([#448](https://github.com/faronov/zigbee-rs-hub/issues/448)).
- **Green Power:** the pairings are in no backup
  ([#477](https://github.com/faronov/zigbee-rs-hub/issues/477)), a change to or
  from a zigbee-rs radio needs a new pairing
  ([#478](https://github.com/faronov/zigbee-rs-hub/issues/478)), and a light
  cannot run a binding without the hub
  ([#479](https://github.com/faronov/zigbee-rs-hub/issues/479)).
- **No MQTT bridge in the images without PSRAM.** An image of your own that has
  it can run out of memory with many devices
  ([#484](https://github.com/faronov/zigbee-rs-hub/issues/484)).
- **After a network restore, a device that was reset to its factory settings
  can fail its first attempt to pair again** on a zigbee-rs radio
  ([#494](https://github.com/faronov/zigbee-rs-hub/issues/494)), and a second
  attempt about 15 seconds later can be told to leave
  ([zigbee-rs #160](https://github.com/faronov/zigbee-rs/issues/160)). If a
  device does not join at the first attempt, remove it from the hub or wait
  half a minute, then try again.
- **A zigbee-rs radio on an ESP32-H2 heard almost nothing for about two
  minutes, once**, while it still sent. The cause is not known
  ([zigbee-rs #156](https://github.com/faronov/zigbee-rs/issues/156)).

## 0.7.6 (2026-12-25)

A maintenance release: Green Power switches bound to lights keep working on
a hub that runs for weeks, the Linux hub always saves its data when it is
stopped, and a failed update always ends by itself. An update keeps the
network, the devices, the settings and the Green Power bindings made with
0.7.5. The updater stays `zrh-safeboot` 0.2.3 and the API 1.17.

### Highlights

- **Green Power switches bound to lights no longer stop after about 25 days**
  (0.7.5 with a zigbee-rs radio), and a full hub no longer restarts when a
  switch it has no room for is pressed.
- **The Linux hub saves its data at every stop**, also on a slow SD card: it
  no longer misses the stop signal, and waits up to 60 s for the disk. **With
  Docker or OpenWrt this needs a setting**, see *Before you update*.
- **A failed update goes back to the last good release by itself**, also when
  the new one has too little memory to notice that something is wrong.
- **The radio is told before it is restarted for its own update**, so that no
  Green Power press is ignored afterwards. This works when the radio firmware
  that is replaced is 0.1.12 or later.

### Before you update

- **Linux hub in Docker or on OpenWrt: give it more time to stop.** The hub
  may need up to 60 s to save its data, but Docker kills a container after
  10 s and OpenWrt a service after 5 s. Without the setting it works as
  before, and on a slow disk the last changes can be lost
  ([docs/linux.md](docs/linux.md)):
  - `docker run`: `--stop-timeout 75`;
  - Docker Compose: `stop_grace_period: 75s`;
  - OpenWrt: `procd_set_param term_timeout 75` in the init script.

  systemd needs nothing (90 s), and the Home Assistant add-on 0.7.6 brings its
  own setting.
- **From 0.7.4 or older:** Green Power bindings have to be created again; read
  *Before you update* under
  [0.7.5](https://github.com/faronov/zigbee-rs-hub/blob/main/CHANGELOG.md#075-2026-12-24).
- **zigbee-rs radios: update them to NCP 0.1.12** (Settings › Zigbee radio
  firmware). With older ones, presses of a Green Power switch that only a
  router hears do not arrive. A switch that was used a lot may miss up to 63
  presses once after the update from 0.1.11 or older.

### Upgrading from 0.7.x or 0.6.x

- **ESP hubs with an updater**: Settings › Firmware › Check for update, then
  Install, or Home Assistant's update entity. The Dongle Max updates itself,
  the Linux hub by its package, image or add-on.
- **The updater** is unchanged since 0.7.3 (0.2.3); this release works with
  every older one.
- **If this update itself fails** and the updater puts 0.7.5 or older back,
  the crash report of 0.7.6 is lost: the release that is put back has to be
  0.7.6 or later to show it.
- **Home Assistant's integration** 0.15.0 and older ones work as before.

### Fixes

- **Green Power switches bound to lights keep working on a hub that runs for
  weeks.** With a zigbee-rs radio, the hub refused every press for a bound
  light or group once the link to the radio had been up for about 25 days,
  until the radio or the hub was restarted. Present since 0.7.5.
- **A hub at its device limit no longer crashes on a Green Power press.** When
  a hub without PSRAM was full, a switch that the radio had paired made it
  restart at each press. The hub now refuses the new pairing, takes it off the
  radio again, and shows the failure in the Green Power tab. Present since
  0.5.0.
- **Closing the network closes the Green Power window too.** The API command
  `network/permit_join` with a duration of 0 and `include_gp` opened that
  window instead; so did `gp/commissioning/open` with a duration of 0. Older
  releases do so, too.
- **The Linux hub saves its data before it stops, also on a slow disk**: it
  waited 5 s and then ended in the middle of saving. It waits up to 60 s now,
  and the log says so when that is not enough. Docker and OpenWrt kill a
  service earlier than that unless told otherwise: `docs/linux.md` has the
  settings.
- **The Linux hub no longer misses a stop**: with a radio on a serial port,
  the thread that reads the port could take a SIGTERM, SIGINT or SIGHUP and
  drop it. The hub then went on until its service manager killed it (systemd
  after 90 s, Docker after 10 s), without saving what it had not written yet.
- **Gateways that keep their maker's bootloader** (SONOFF Dongle Max): the
  hub now clears the radio's UART completely before it uses it. SONOFF's
  bootloader writes its log there; had a few characters been left, all the
  hub sent would have reached the radio that many bytes late. Not seen in a
  release: found with a test image on one processor core.
- **An update on trial always ends** (images with the updater): an image
  that had too little memory to start the thread that confirms it, or whose
  confirmation failed, ran on unconfirmed for ever instead of going back to
  the last good release. It now restarts at once, or after 10 minutes at the
  latest ([updater](docs/safeboot.md)).
- **The crash report of a failed update is kept:** when a new firmware
  crashed during its trial and the updater put the last good release back,
  its crash report was lost; that release now shows it, if it is 0.7.6 or
  later ([crash reports](docs/crash-reports.md)).
- **An update of the radio firmware no longer costs Green Power presses.**
  The hub now tells a zigbee-rs radio before it restarts it for an update
  (ESP32-H2, and the EFR32MG24 of the Dongle Max). Before, up to 63 presses
  of a switch could do nothing afterwards, if it had been used a lot within
  the last minute. This needs the radio firmware 0.1.12 or later as the one
  being replaced. A radio that does not answer is still restarted the hard
  way.
- **Green Power tab:** the hub showed "mode 2: group" as the radio's default,
  but the radio starts in mode 1 (groupcast). Changing only the security
  level no longer changes the mode, too.
- **ZiGate (experimental, Linux):** the hub turns the radio's passthrough mode
  off when it stops or changes to another radio. A ZiGate host started after
  it without a reset of the radio, such as ZHA, did not understand the radio
  and stalled. Tested with the simulator only, not on a real module.

## 0.7.5 (2026-12-24)

Hubs on an ESP32 without PSRAM hold out with many devices now: the eWeLink
ZB-GW03 (`zrh-gw03`), the AVATTO GW90-TI (`zrh-gw90`), the HamGeek HMG-01
Plus (`zrh-lite`, `zrh-lite-znp`) and gateways of the same design. For every
hub: a device that leaves the network is removed, and resetting or restoring
a network is safer. An update keeps the network, the devices and the
settings, but **not the Green Power bindings**: read *Before you update* if
you made any. The updater stays `zrh-safeboot` 0.2.3; the API is 1.17.

### Highlights

- **Hubs without PSRAM no longer restart** with many devices, when Home
  Assistant and a browser connect at the same moment, when a long list
  (groups, bindings, the catalog search) is opened, or with a dozen
  automation rules. Importing a network and taking over or deleting all
  stored devices works on them, too (tried with 24 devices). What is left is
  under *Known limitations*.
- **A device that leaves the network by itself is removed** from the hub and
  from Home Assistant. Paired again, it gets its name and options back, but
  not its groups and bindings. EmberZNet radios cannot tell whether a device
  comes back: there it stays as "left the network", with *Force remove*.
- **Safer network reset and restore**: a reset erases only the network you
  were shown, and a restore that was interrupted, for example by a power
  cut, can be repeated.
- **Green Power bindings survive a restart** and are part of the backups.
- **ZiGate radios (NXP JN5169) on the Linux hub**, experimental: with the
  Hub NCP firmware of
  [zigate-jn5169-firmware](https://github.com/faronov/zigate-jn5169-firmware),
  not with the stock one. Tested on one JN5169 module, not on a gateway
  ([docs/zigate-backend.md](docs/zigate-backend.md)).
- **Device catalog 2026.12.24**: about 4,800 definitions, 3,270 of them
  complete, with corrected units for 58 devices. It is released on its own;
  hubs from 0.4.0 on can use it.

### Before you update

- **Green Power bindings have to be created again.** This concerns only
  battery-free Green Power switches bound to a light or a group in the hub,
  which needs a zigbee-rs radio. Hubs up to 0.7.4 kept these bindings in
  memory only and lost them at every restart, so also at the restart for this
  update. Write them down first and create them again on 0.7.5; from then on
  they stay. If a light still runs such a switch itself, the hub takes that
  off first, and the binding shows as `pending` until the light confirms it.
  The switches themselves stay paired. After a downgrade to 0.7.4 or older
  the bindings are to be created again as well.
- **Not with this update, but with the next one of a zigbee-rs radio**
  (NCP 0.1.12, not released yet): a Green Power switch that was used a lot may
  miss presses once after that update. This hub release does not change the
  radio's firmware.
- **API clients:** `network/reset` needs the `token` from `network/info`
  now. Home Assistant's integration does not use it.

### Upgrading from 0.7.x or 0.6.x

- **ESP hubs with an updater**: Settings › Firmware › Check for update, then
  Install, or Home Assistant's update entity. Updating straight from 0.6.0 or 0.7.0 to 0.7.5 is fine.
- **The updater** is unchanged since 0.7.3 (0.2.3), and 0.7.5 works with
  every older one. To replace an older updater, install
  `zrh-safeboot-0.2.3-<board>.bin` from the hub once it runs 0.7.5
  ([docs/safeboot.md](docs/safeboot.md#updating-the-updater)). Updaters 0.1.x
  (from 0.5.0 or 0.6.0) install releases without checking the signature.
- **From 0.5.0:** the notes of 0.6.0, and for the HMG-01 Plus those of
  0.7.2, name the one USB install some boards need first.
- **The Dongle Max** updates itself (two app slots), the **Linux hub** by its
  package, image or add-on, as before.
- **A hub that does not start any more** on 0.7.2 or 0.7.3 and stays in its
  updater: the steps under [0.7.4](https://github.com/faronov/zigbee-rs-hub/blob/main/CHANGELOG.md#074-2026-12-22) install this release.
- **Home Assistant's integration** 0.15.0 removes a device that left at
  once; older ones still work.

### New

- **Green Power: take forgotten bindings off a light** with the API request
  `gp/targets/cleanup` (API 1.17). Hubs up to 0.7.4 forgot their bindings
  at every restart, while a light that ran one itself kept it
  ([docs/device-support.md](docs/device-support.md#138-gp-bindings-d23)).

### Experimental

- **ZiGate backend (Linux)**: `backend = "zigate"` runs the Linux daemon on
  a ZiGate (NXP JN5169) flashed with the Hub NCP ABI image of
  zigate-jn5169-firmware, on a serial port or behind a TCP bridge
  (`docs/zigate-backend.md`). The radio keeps the network, as with
  EmberZNet and Z-Stack: forming, the network reset, permit join, groups,
  APS data with delivery outcomes, ZDO, energy scan, the coordinator's
  tables, diagnostics and the backup export with keys. No restore, install
  codes, channel change or TX power yet. The stock ZiGate firmware (3.1e,
  3.21, 3.23) is refused with its version: it answers ZCL itself. `auto`
  never asks a ZiGate; `--probe --backend zigate` names the image.
  Host-tested against a simulated image (the coordinator contract suite)
  and partly on one JN5169 module (`docs/zigate-backend.md`, Hardware
  run); a guide for the OpenLumi gateways DGNWG05LM and ZHWG11LM
  (`docs/zigate-gateways.md`). Not in the ESP images nor the MIPS builds.

### Changes

- **A device that leaves the network by itself is removed** (API 1.17), as
  with **Remove**, when it said itself that it does not come back. The event
  `device_removed` then has `reason` `left`. If it joins the same hub again
  (many devices leave when their button pairs them again), it
  is interviewed anew and has its name, options and entity names back; its
  groups and bindings are gone. Radios with Zigbee EmberZNet firmware (EZSP)
  do not tell whether a device comes back, nor does a report from a distant
  router: the device stays, shown as "left the network", with **Force remove**
  ([docs/device-support.md](docs/device-support.md#46-availability)).
- **`network/reset` erases only the network the client was shown** (API 1.17):
  `network/info` has a `token` for the network and the radio's session. A
  reset that erases a network needs it (`token_required` without it) and is
  refused (`network_changed`, nothing changed) when the network came up, went
  down or changed since, or the radio or the hub restarted. A stored network
  that is not up cannot be backed up first: that needs `skip_backup` as well,
  and the web page asks to type ERASE.
- **`network/reset`, `form` and `adopt` need a radio that is ready**: while
  the hub still connects to it they answer `invalid_state` and change
  nothing. Before, a reset queued then could erase the network without a
  backup once the radio came up.
- **ESP hubs: a client that reads slowly is told how things are, not each
  step.** While it catches up, for example behind its own snapshot, it gets
  one `entity_state` for each entity that changed and one `device_updated`
  for each device. Before, every report was queued for it, and it was
  disconnected when they were too many. Button presses and other events are
  still sent each.
- **Automation rules see the state of groups**: for a condition a group's
  state was always unknown, and a group's state trigger could fire after a
  restart although nothing had changed.
- **Green Power bindings are run by the hub.** Making the light run one
  itself (`executor: "device"`) is no longer offered, because a restart in
  between could leave both running it. If a light still has the switch, the
  hub takes it off first; until the light confirms that, the binding is
  `pending` and shows why
  ([docs/device-support.md](docs/device-support.md#138-gp-bindings-d23)).
- **A Green Power press runs its binding only while it is fresh**: received in
  the present session with the radio and at most 3 seconds old. After a
  stall or a lost link the lights no longer react to an old press.
- **Firmware for EmberZNet and Z-Stack radios only no longer contains the
  Green Power code**, which could not work there: `gp/*` API requests answer
  `unsupported` and say why. Stored bindings are kept and stay in backups.
  The image is some 65 KB smaller.
- **ESP images 22 to 34 KB smaller**: the small maps left in the engine, the
  catalog and the EZSP backend are kept as sorted vectors, as the hub's other
  maps are. What the hub stores, sends and lists is the same, in the same
  order ([docs/coordinator-profiles.md](docs/coordinator-profiles.md)).
- **S3-MG21 images**: mbedTLS's unused ARIA and outgoing IP fragmentation are
  left out as well ([docs/egony-s3-mg21.md](docs/egony-s3-mg21.md#size)).
- **ESP32 and ESP32-S3 images about 16 KB smaller**: ESP-IDF linked the C library's
  floating-point printf and scanf into every image, and nothing used them.
  This puts the S3-MG21 images back under their size limit
  ([docs/architecture.md](docs/architecture.md)).
- **Thread stacks sized to their checked deepest paths**: more free
  internal RAM on every image. The application thread takes 28 KiB without
  PSRAM (was 32) and 32 KiB with it (was 40, the Thread BR board and the
  ZBBridge-PR2 included), the ZNP worker 11 KiB (was 12) and the EZSP
  worker 12 KiB (was 13 on the ZB-GW03, 16 elsewhere): 4–5 KiB more on the
  lite edition, 8 KiB on the SLZB-06, 12 KiB on the Dongle Max with EZSP.
  The device limits stay
  ([docs/no-psram.md](docs/no-psram.md#the-application-threads-28-kib),
  [docs/lite-edition.md](docs/lite-edition.md#stacks-after-074)).
- **Less heap to find a device's definition**: the hub compares the
  definitions that match a device by their match clauses, priority and
  revision, read one at a time, and decodes only the one it chooses,
  without a second copy of it. The peak of a device's resolution is
  37–41 % lower for a TS011F plug and a TS0601 radiator valve. The
  definition chosen is the same
  ([docs/device-support.md](docs/device-support.md#91-bank-format)).

### Fixes

- **Hubs use far less memory for the messages waiting for a client's
  confirmation.** Each message took two network buffers of 1.5 KB however
  short it was, one for its header alone. Header and content go together now,
  and several short messages waiting for one client share a buffer. Hubs
  without PSRAM with two dozen busy devices had only a few KB left at such
  moments.
- **Hubs without PSRAM no longer restart when the catalog is searched on the
  web page**: every stored definition was decoded to list their names.
- **Hubs without PSRAM no longer run out of memory over a few large groups.**
  When a device woke up, a copy of every group it was still to join was made
  at once, whether anyone was connected or not. The hub now makes one at a
  time, and saves groups and bindings one at a time.
- **Hubs without PSRAM need far less memory for the groups, the bindings, a
  device's details, the reporting defaults and the network log**, which were
  made as one piece of 5 to 15 times the reply's size (16 groups of 24
  members: 219 KB). They are sent piece by piece now. The replies are the
  same.
- **Hubs without PSRAM no longer run out of memory when Home Assistant and a
  browser connect at the same moment** to a hub with two dozen busy devices.
  One gets its snapshot after the other, up to 8 s later, nothing is queued
  behind what a client has not taken while memory is short, and `hub/system`,
  which both ask for again and again, needs a third of the memory.
- **Hubs without PSRAM no longer restart when Home Assistant connects and
  they have a few automations**: the reply with all automations took 9 KB of
  memory for each ordinary one while it was made. With 12 of them the hub ran
  out of memory, with devices from about 8 on, each time Home Assistant asked
  for them. The automations and their traces are now sent one by one, and need
  a few KB however many there are.
- **Hubs without PSRAM close a client that falls behind while memory is low**
  instead of running out of memory, and tell what was loaded only with memory
  to spare: a stalled Wi-Fi connection could hold more than such a hub has
  left with many devices.
- **Adopting a registry or importing many devices no longer uses up the
  memory**: the events of every loaded device were queued, and all the
  clients' messages made, before the first one was sent. Clients are now told
  a few events at a time, once everything is loaded, and as fast as they
  read: before, clearing or importing two dozen devices disconnected them.
  The hub goes on meanwhile; a client that is much too slow is disconnected.
  Adopted groups send `group_updated` and kept last values `entity_state`,
  which they did not.
- **Importing many devices on hubs without PSRAM takes less than a third of
  the memory** (43 KB instead of 190 KB for 14 devices, 52 KB instead of
  283 KB for 24): from 14 devices on, a zrh-gw03 restarted at every try, with
  the imported network on its radio and no devices. Each device is stored as
  it goes in. `network/registry/clear` needs less, too.
- **A radio gap of 1.5 to 4 s no longer disconnects the hub's clients**: lost
  data is sent again after 1.5 s and after 4.5 s, but a client that took
  nothing for 4 s was closed before the second time, so Home Assistant and the
  web page both had to connect and load everything again. The limit is 6 s
  now.
- **ESP hubs: a client that reads slowly no longer holds up the others**:
  every message and web request waited while the hub sent it one. When it
  stopped reading for 2 s, a message could also be cut short and the next one
  end up inside it.
- **A hub installed from the updater after a crash loop starts at once.** The
  crashes counted as quick resets, so the first start of the new image was
  the sixth and went back to the updater, which then had to be told to start
  the hub. Recorded crashes and software restarts no longer count.
- **Restore: large backups go to the hub in smaller pieces.** With many
  groups the web page could send more at once than an ESP hub takes. A
  damaged list is refused before anything is changed.
- **An interrupted restore or import can be repeated** (API 1.17): the hub
  notes that it is changing the radio until the restored network is checked,
  stored and running. Until then `network/info` and `hub/system` report
  `restore_pending`: the radio's network may lack its counters, children or
  link keys. Another try restores the radio again instead of taking it for
  finished, with frame counters above those the interrupted tries may have
  used, so that the devices accept the hub.
- **A restore or an import runs only on the radio and the network it was
  checked on**: after a restart, a reconnect or a change of the network it is
  refused before anything changes. The stored devices are taken over only
  while the radio runs the restored network, else the answer is `in_doubt`
  with the previous backup.
- **A radio or link that restarts in between gets no old command**: the
  leave, the formation and the adoption are bound to the radio session they
  were checked in, on every kind of radio. One the radio had received before
  the connection broke is reported as "outcome unknown" (`in_doubt`), with
  the previous backup, not as "nothing was sent"; one that timed out unsent
  never goes out later.
- **An import the hub cannot hold is refused before the radio's network is
  touched**: for memory (`busy`, by the devices' entities and definitions),
  the device limit (`device_limit`) or the store (`store_full`).
- **`remove_missing` no longer empties the registry** when the imported
  devices were refused at the device limit or by a full store: devices are
  removed only once every device of the document is in and stored.
- **A device whose stored record could not be read is stored again** when it
  is imported after `network/registry/clear`; `stored: true` now means that
  every imported device was written.
- **`network/restore` answers once the backup's groups are stored**, and
  fails if they cannot be; groups of records that were hidden until then no
  longer come back beside them. An adopted group that replaces another with
  its ID sends `group_updated`.
- A device removed and paired again at once is no longer dropped from the
  radio by its own removal, and no group or binding request to it stays
  blocked until the hub restarts.
- A late report of a device that is gone is no longer taken for one of the
  device that has its network address now.
- On zigbee-rs radios the network log no longer says `rejoin: false` for a
  leave only a parent router reported: nobody heard whether the device
  rejoins.
- **Green Power bindings survive a restart of the hub** and are part of
  network backups. They were kept in memory only and were gone after every
  restart or update. Bindings made with 0.7.4 or older are not known after
  the update: create them again. After a downgrade to 0.7.4 or older and a
  new update they have to be created again as well
  ([docs/device-support.md](docs/device-support.md#138-gp-bindings-d23)).
- **Security: the hub keeps, sends and shows no Green Power key.** It stored a
  switch's key in its own device record when the radio reported it, returned
  it in `gp/devices/list` to anyone with an API session (on a radio whose key
  export is unlocked), and programmed it into lights, or zeros when it did not
  know the key. It does none of that now; old records are written again
  without the key.
- **Green Power: removing a binding from a light keeps the switch working
  elsewhere.** The removal told the routers to stop forwarding the switch's
  frames, also for the hub and for other lights.
- **Green Power: a button event names only bindings that are in effect.**
- **Green Power: a failed commissioning shows its real reason.** Most reason
  names did not match the radio's codes, for example "Unsupported" for a
  missing key.
- **Green Power: a light added to a group is checked first.** If it runs the
  switch itself, the group's binding waits until the hub has taken that off,
  so a toggle never runs twice.
- **MQTT**: a device removed or renamed while the broker is away no longer
  leaves its old retained topics behind: the hub clears its discovery
  configs, state and availability once the broker is back. Before, a removed
  device stayed in Home Assistant until somebody deleted the topics.
- **No `device_updated` with `device: null`** for a device that is gone
  again; `device_removed` alone follows.
- **A device no longer stays "interviewing" in the web UI** when an import or
  an adoption ends its interview.
- **Settings › Hub** no longer shows "undefined resumes, undefined
  restarts" after the radio's firmware on EmberZNet and Z-Stack radios.
  Only a zigbee-rs radio counts them, and only there they are shown.

### Known limitations

- **A hub without PSRAM still has a limit.** It depends on how many
  different models its devices are: devices of one model share its
  definition. **With every device another model, count on about 20.** On the
  ZB-GW03's image, on Wi-Fi with a browser page and a second client but
  without a radio, 20 left 17 KB of memory at the lowest point in 12 minutes
  and 24 left 4 KB (0.7.4: 20 were on the edge, 24 restarted). With 28 the
  hub does not start, as before. With devices of a few models, as in most homes, the hub
  reaches its own limit first: 25 devices on `zrh-lite`, 33 on `zrh-gw03`,
  `zrh-gw90` and `zrh-lite-znp`. Joining closes by itself while too little
  memory is free, so pairing devices one by one stops in time.
- **Very many group memberships** use up the memory of such a hub, too: with
  24 devices about 190. Six groups of four are far from that
  ([#448](https://github.com/faronov/zigbee-rs-hub/issues/448)).
- **The way out of a hub with too many devices** is the one under
  [0.7.4](https://github.com/faronov/zigbee-rs-hub/blob/main/CHANGELOG.md#074-2026-12-22), *Known limitations*.
- **Green Power switches that only a router hears, not the hub's own radio**:
  with a zigbee-rs radio on NCP 0.1.11 or older they can be paired, but
  their presses do not arrive. NCP 0.1.12 will fix that.
- **Tested in the simulator only:** the Green Power bindings of this release.
- **Not tested on hardware:** Ethernet on a board without PSRAM, and this
  release on an HMG-01 Plus, a GW90-TI, a ZB-GW03 or an S3-MG21. A ZB-GW03
  ran a close test build for 12 hours with two devices.

## 0.7.4 (2026-12-22)

A hotfix for hubs on an ESP32 without PSRAM: with about 12 devices or more
on Wi-Fi (16 on Ethernet) they ran out of memory at every start on 0.7.2
and 0.7.3 and stayed in their updater. This concerns the eWeLink ZB-GW03
(`zrh-gw03`, where it was reproduced), the AVATTO GW90-TI (`zrh-gw90`),
the HamGeek HMG-01 Plus (`zrh-lite`, `zrh-lite-znp`) and gateways of the
same design. Hubs with PSRAM and the Linux hub did not have this problem.
How many devices such a hub takes now is under *Known limitations*. The
images are those of 0.7.3, all at 0.7.4; the updater stays `zrh-safeboot`
0.2.3 and the API 1.16. An update keeps all data.

### Highlights

- **Hubs without PSRAM start again with many devices.** Restoring the
  devices at the start no longer queues a message for each of their
  entities. The devices, the network and the settings of a hub that did
  not start are still there: install 0.7.4 from its updater (next
  section).
- **Losing the radio no longer uses up their memory**: devices become
  unavailable one after another instead of all in one second.
- **After a start the hub reads the devices' states one device a second**,
  not all at once: the last known values show first and are read again
  within about a minute, those of a sleepy device when it next sends
  something.
- **On demand:** a definition file fetched for one device is fetched again
  at once when another device needs it, instead of up to an hour later.

### Getting 0.7.4 onto a hub that no longer starts

Such a hub restarts a few times, then stays in its **updater**: a small
page titled "zigbee-rs hub: updater" at the hub's address. Home Assistant
shows the hub as unavailable. Nothing has to be erased and no cable is
needed. (Only a hub with more devices than one without PSRAM takes does not
stay up on 0.7.4 either: *Known limitations*.)

1. Open `http://<the hub's IP address>/` in a browser. Use the IP address
   the hub had (your router lists it): the `.local` name does not answer
   in the updater. If neither Ethernet nor the saved Wi-Fi works, join the
   open Wi-Fi network `zrh-safeboot-XXXX` after about a minute and open
   `http://192.168.4.1/`.
2. Enter the hub's API token in the field **API token** (next to *Start
   the hub*): the token you logged in to the hub's web page with. A
   browser that logged in at this same address still has it, and the
   field can stay empty.
3. Under **Install from GitHub** leave the tag empty and press
   **Install**. The updater downloads the newest release, checks its
   signature and writes it (about two minutes).
4. **The updater's page usually comes back once more**, now with
   "Hub firmware: … 0.7.4": it counts the crashes before the update as
   reset button presses. Press **Start the hub**. The hub's own page opens
   after about 20 seconds, with all devices.

Without Internet access, download your board's app file from this release,
choose it under **Upload an image** and press **Upload** instead of step 3:
`zrh-gw03-0.7.4-app.bin` (ZB-GW03), `zrh-gw90-0.7.4-app.bin` (GW90-TI),
`zrh-lite-0.7.4-app.bin` or `zrh-lite-znp-0.7.4-app.bin` (HMG-01 Plus: the
one it ran).

Keep the page open meanwhile: without a visitor the updater starts the
installed version again after 10 minutes or more. If the page is not
there, wait a minute and reload it. Without a browser:
`curl -X POST -H "Authorization: Bearer $TOKEN" http://<ip>/install`, then
the same with `/boot`. A hub whose updater put the previous release back by
itself after a failed update runs: update it as usual.

### Upgrading from 0.7.x or 0.6.x

- **Data:** an update keeps the network, the devices and the settings.
- **The hub:** Settings › Firmware › Check for update, then Install, or
  Home Assistant's update entity (integration 0.13.0 or later). The Dongle Max
  and the Linux hub update as before.
- **The updater** is unchanged since 0.7.3 (0.2.3). A hub with an older one
  can install `zrh-safeboot-0.2.3-<board>.bin` once it runs 0.7.4
  ([docs/safeboot.md](docs/safeboot.md#updating-the-updater)); 0.7.4 does
  not need it.

### Changes

- **S3-MG21 and S3-MG21-USJ apps about 2.9 KB smaller**: omit mbedTLS's
  unused SHA-512 and GCM without changing Wi-Fi, signature verification
  or the HTTPS updater ([docs/egony-s3-mg21.md](docs/egony-s3-mg21.md#size)).
- **zrh-gw03 about 5.8 KB smaller**: no unused ARIA cipher and a smaller
  SHA-256 software fallback when the ESP32's hardware is busy. The updater
  keeps its own TLS configuration
  ([docs/zb-gw03.md](docs/zb-gw03.md#size-and-memory)).

### Fixes

- **Less memory after a restart with many devices**: once the radio was up,
  the hub asked every restored device for all its unknown states at once,
  and a Tuya device once per entity. On a gateway without PSRAM the waiting
  requests could use up the memory and restart the hub. It now asks one
  device a second, reads each attribute once and sends a Tuya device one
  query; a sleepy device is asked when it next sends something. After a
  radio reset it asks again for what is still unknown.
- **A device imported again right after an import removed it is stored**: the
  second import wrote its record and then ran the deletion the first had left
  for later. The hub said `stored: true`, but the device was gone if the power
  failed in the next seconds.
- **On demand, a shard fetched for one device is fetched again at once for
  another**: a device paired within the hour whose definition is in a shard
  the hub had just fetched for another model (or for the device's previous
  identity) waited up to an hour for it and was configured generically
  first. Only a shard whose download failed waits for its hourly retry,
  and a shard a run had not downloaded yet when it rechecked the mirror's
  manifest is no longer held back with it. A device whose definition the
  hub already keeps resolves from it without a fetch
  ([docs/device-support.md](docs/device-support.md#93-on-demand-fetch)).
- **On demand, a definition the hub has no room for is retried**: a newer
  release's renewal, a better match than the one that fit, or the second
  of two that do not fit together. The shard stays `stale` (in
  `catalog/status` too) and the hub fetches it again at most hourly; a
  record stored from the shard is no longer evicted by the next one, so a
  full area settles.
- **A reporting retry parked for a sleepy IAS zone keeps its tries and its
  place** when the zone's enrollment goes again (a coordinator change)
  before the failed configure's backoff ends: it goes right after the
  enrollment instead of being dropped and retried later from the start.
- **Hubs without PSRAM boot again with many devices**: restoring the devices
  at the start queued a message for each of their entities, only to drop them
  all. 0.7.2 and 0.7.3 on a zrh-gw03 ran out of memory at every start with 12
  devices of 6 models on Wi-Fi (10 started with 1.2 KB to spare) or 16
  without Wi-Fi, and stayed in the updater.
- **Losing the radio no longer uses up the memory**: devices that become
  unavailable together do so one a second (up to 64 devices within about a
  minute, more of them a few a second) instead of all at once.
- **A job started right after another one's result is no longer refused
  for low memory.** The job thread was marked free only after it had sent
  its result. On a hub with a fragmented heap, a client that started the
  next scan or diagnostics as soon as the result came could get `busy`
  ("low memory … try again when the running job ended") although no job
  was running.
- **Restored devices' states are read after a restore**: when a network
  restore (e.g. after switching the radio to the zigbee-rs NCP) or
  `network/registry/adopt` loads the stored devices after the start, the
  hub now reads their unknown or restored states, as after a restart; a
  sleepy device gets the reads when it next sends something. Before, the one-time read
  had already run (with no devices) and their values stayed stale until
  the devices reported.
- **Alarm panel: `alarm/set` no longer arms out of an alarm or its entry
  delay.** While the panel is `pending` or `triggered`, an armed state is
  refused with `invalid_state` (not ready), as a keypad's Arm is (0x05);
  before, it cancelled the entry delay or the alarm without the code.
  Disarming ends them
  ([device-support 5.4](docs/device-support.md#54-client-clusters--events-remotes)).

### Known limitations

- **How many devices a hub without PSRAM takes** depends on how many
  different models they are: devices of one model share its definition.
  Measured on Wi-Fi with a browser page and a second client open:
  - 33 devices of 6 models started and ran on the ZB-GW03's image (5.6 KB
    of memory left at the lowest point, while the radio was missing);
  - **with every device another model, count on about 12.** 16 ran on the
    ZB-GW03's image but ran out of memory within a minute on the HMG-01
    Plus's with a zigbee-rs radio; 20 were on the edge, and with 24 the
    hub restarted again and again.

  Joining closes by itself below 48 KB of free memory, so pairing devices
  one by one stops in time. The devices a hub has from before, or those an
  import brings at once, can exceed the limit.
- **A hub with too many devices restarts until it stays in its updater,
  and the updater cannot remove devices.** Plug in an Ethernet cable and
  start the hub from the updater's page: it leaves Wi-Fi off then, which
  frees about 25 KB (in the lab 24 different models started without Wi-Fi,
  28 did not; not tried with a cable on such a board). Open the hub's page
  and remove devices with *Force remove*. If it does not stay up on
  Ethernet either, a serial adapter is needed:
  `esptool erase-region 0x3C0000 0x40000` (ZB-GW03, HMG-01 Plus) or
  `esptool erase-region 0x800000 0x800000` (GW90-TI) deletes the hub's
  devices and its other data; the Wi-Fi settings and the API token stay,
  and the devices are paired again.
- **Importing a Zigbee2MQTT or ZHA network into a hub without PSRAM** works
  with few devices only. On the ZB-GW03's image 6 devices were imported
  (the page lost its connection: reload it), and 10 with one restart of
  the hub. With 14 and 24 the hub restarted at every try, with no other
  page open too, and came back by itself with the network but without the
  devices. A hub that already has devices refuses such an import ("low
  memory") and keeps them. For a larger network use a hub with PSRAM or
  the Linux hub until a later release.
- **Taking over stored devices** (`network/registry/adopt`, 14 and 24
  tried) or deleting them all (`network/registry/clear`, 24 tried)
  restarts such a hub once. It comes back by itself with the change done;
  taking over loses no device.

## 0.7.3 (2026-12-22)

A device on demand gets its catalog definition before it is configured,
sleepy devices stay on the network across a radio firmware switch (the
known issue of 0.7.2), keypads get answers from the hub's alarm panel, and
a rare Wi-Fi driver assert no longer restarts a hub. Images in this
release: `tbr-hub` (Thread BR board, 4 MB and 8 MB), `zrh-pr2`,
`zrh-pr2-matter`, `zrh-donglem`, `zrh-lite`, `zrh-lite-znp`, `zrh-zbbp`,
`zrh-gw90`, `zrh-gw03`, `zrh-s3-mg21`, the new `zrh-s3-mg21-usj` (Egony
S3-MG21 on a V5LAN rev1.1S, field-reported) and `zrh-mp10` (SONOFF
Dongle-MP10, untested on hardware), and the Linux hub (`zigbee-rs-hub`),
all at 0.7.3; the updater is `zrh-safeboot` 0.2.3. API 1.16 (1.15 in
0.7.2): every addition is optional, so older clients keep working. An
update keeps all data.

### Highlights

- **On demand: definition first, then configure.** A device fetches its
  catalog definition from its configure on, and the configure waits for
  it (up to 60 s; a sleepy device while it is awake), so a sleepy sensor
  such as EFEKTA's is configured by its definition instead of staying on
  generic support; an interview no longer hangs in its configure.
  Definitions can name the generic configure they want (`x-configure`,
  catalogs from catalog-2026.12.21.1 on; older hubs ignore it).
- **Radio swaps keep sleepy devices** (#376): a backup moved between
  EmberZNet and the zigbee-rs NCP carries sleepy end devices over as the
  coordinator's children, so the next radio serves their polls.
- **A device that lost its configuration is configured again** (#343):
  after a rejoin without a leave, a reset while the hub was down or a
  restore onto another coordinator, the hub checks the IAS enrollment and
  reporting and redoes only what is gone.
- **Alarm panel for keypads** (#344, API 1.16): IAS ACE keypads get their
  Arm Response and panel status from the hub's panel (`alarm/*`, off until
  a code is set); not in zrh-gw03.
- **Tuya EF00** frames get the Default Response they ask for (#347).
- **Wi-Fi:** the driver's timer assert seen once after 23 h up is guarded
  in every ESP image and its updater (`hub/system` `wifi.timer_skips`).
- **Smaller images:** 40 to 47 KB less in every image (JSON built out
  of line), 83 KB less in zrh-gw03 (also mbedTLS and sdkconfig trims,
  shallow Debug).
- **New boards:** `zrh-s3-mg21-usj` (Egony S3-MG21 on a V5LAN rev1.1S,
  console on the Super Mini's USB-C) and `zrh-mp10` (SONOFF Dongle-MP10,
  untested; the radio update writes its CC2674P10).

### Upgrading from 0.7.x or 0.6.x

- **Data:** an update keeps the network, the devices and the settings.
- **The hub:** Settings › Firmware › Check online and Install, or Home
  Assistant's update entity (integration 0.13.0 or later). The Dongle Max
  and the Linux hub update as before.
- **The updater (0.2.2 or older → 0.2.3), optional:** 0.2.3 adds the Wi-Fi
  timer guard and the new boards. Once the hub runs 0.7.3 and has
  confirmed it, Settings › Firmware › Upload firmware file with this
  release's `zrh-safeboot-0.2.3-<board>.bin`, as for 0.2.2; avoid cutting
  the power while it is written
  ([docs/safeboot.md](docs/safeboot.md#updating-the-updater)).
- **Catalogs:** catalog-2026.12.21.1 and later carry `x-configure`; hubs
  before 0.7.3 load them and configure as before.

### New

- **Keypads get answers: the hub's alarm panel** (#344, API 1.16). The
  hub only turned a keypad's IAS ACE commands into events; a keypad
  waiting for its Arm Response or panel status got a Default Response.
  The hub now has one alarm panel, off until a code is set and it is
  enabled (`alarm/config`): keypads get their Arm Response, Get Panel
  Status, Get Zone ID Map, Zone Information and Zone Status responses
  with the request's TSN and no Default Response besides, and a Panel
  Status Changed when the state changes; disarming needs the code. Its
  state (`disarmed`, `armed_home`, `armed_night`, `armed_away`, `arming`
  with the exit delay, `pending` with the entry delay, `triggered`) is set
  and read with `alarm/set` and `alarm/get` and announced as the event
  `alarm_panel`. While it is off a keypad's requests are refused
  (UNSUP_COMMAND) instead of acknowledged. The events stay. Not in
  zrh-gw03 (short of flash)
  ([docs/device-support.md](docs/device-support.md#54-client-clusters--events-remotes)).

### Experimental

- **New image: `zrh-s3-mg21-usj` for the Egony S3-MG21 coordinator on a
  V5LAN rev1.1S carrier**, field-reported: this revision has no CH340C
  (the carrier's USB-C is power only, nothing reaches UART0), so the
  image is `zrh-s3-mg21` with its console, logs and USB install on the
  ESP32-S3 Super Mini's own USB-C (the S3's USB-Serial-JTAG), with its own
  bootloader and updater (board id `s3-mg21-usj`). kirovilya ran an
  equivalent build on his rev1.1S (zigbee-rs-hub#351): the hub works and
  its console takes commands on the Super Mini's USB-C. Installed over that
  port with an erase after a backup
  ([docs/egony-s3-mg21.md](docs/egony-s3-mg21.md#v5lan-rev11s-without-the-ch340c)).
- **New image: `zrh-mp10` for the SONOFF Dongle Max CC2674P10
  (Dongle-MP10)**, untested on hardware: the gateway firmware with the ZNP
  backend for its ESP32-S3R8 (16 MB flash, 8 MB octal PSRAM) and its
  CC2674P10 with SONOFF's Z-Stack coordinator, the WCH CH390 SPI Ethernet
  (PoE) next to Wi-Fi, MQTT, the advanced console, the full catalog and the
  Zigbee OTA image store, on the S3's 16 MB safeboot table with its own
  bootloader and updater (the CH390 too). Installed over the dongle's USB
  (the S3's USB-Serial-JTAG) with an erase after a backup; SONOFF's factory
  image is the way back. The pins come from SONOFF's ESPHome guide and its
  stock images; the hardware checklist for a first tester is in
  [docs/sonoff-dongle-mp10.md](docs/sonoff-dongle-mp10.md).
- **The radio update writes CC13x4/CC26x4 radios (the CC2674P10)**: their
  Intel HEX files with the CCFG in its own sector at 0x50000000, checked
  before anything is erased (the bootloader and the board's backdoor kept),
  the main bank erased and written while the file uploads, the CCFG last
  ([docs/sonoff-dongle-mp10.md](docs/sonoff-dongle-mp10.md#the-radios-firmware)).
  `ncp/update/status` says the radio's image `family` (`cc26x2` or
  `cc26x4`); CC2652 radios are written as before.

### Changes

- **Definitions can say which generic configure they ask for**: the
  top-level extension `x-configure: ['0402/0000', …]` (key 68) lists the
  ZCL attributes (`cluster/attribute`) or clusters whose reporting and
  binds a definition asks for, as zigbee-herdsman-converters configures
  only what a definition's extends and `configure` ask for. A user's
  reporting setting still goes out. Without it (and on hubs before it) the
  whole generic layer is configured as before.
- **zrh-gw03: about 16 KB more room in its app slot.** It is built with
  derived Debug shallow (`-Zfmt-debug=shallow`, about 15 KB) and std's
  `optimize_for_size` (about 1 KB). Its logs, console output and error
  messages name an error's kind without its fields; what the hub stores or
  sends as data is the same in every image (also `Bool(Some(true))` in a
  configure write's key, a definition scaffold's values and an unknown
  attribute's diagnostics, where std's `Option` would print `Some` alone)
  ([docs/crash-reports.md](docs/crash-reports.md#decoding-a-report),
  [docs/zb-gw03.md](docs/zb-gw03.md#size-and-memory)).
- **Lite edition images about 7 KB smaller**: ESP-IDF's mbedTLS without
  SHA-512 and GCM, which nothing in them uses (no TLS; Wi-Fi WPA2-Personal
  and its PMF use SHA-1, SHA-256 and AES-CMAC)
  ([docs/lite-edition.md](docs/lite-edition.md#size)).
- **zrh-gw03 about 2.5 KB smaller still**: its sdkconfig leaves out outgoing
  IP fragmentation, static DHCP leases on the setup access point, `.local`
  names through DNS, Wi-Fi power saving while disconnected and the SPI
  flash vendor drivers, none of which it uses
  ([docs/zb-gw03.md](docs/zb-gw03.md#size-and-memory)).
- **Smaller images.** The firmware builds its JSON (API replies, events,
  records) with the hub's own `json!`: the same values, each object
  member one call instead of serde_json's inlined code. About 68 KB less
  in `zrh-gw03` (eWeLink ZB-GW03), which had only 2 KB left above its
  128 KiB reserve after 0.7.2, and less in every other image
  ([docs/coordinator-profiles.md](docs/coordinator-profiles.md#4-architecture-builds-and-budgets)).

### Fixes

- **On demand, a device gets its catalog definition before it is
  configured, and an interview no longer hangs in its configure**: a
  device was a catalog fetch target only once its interview was done, so
  a sleepy device whose configure never finished (some EFEKTA devices
  ignore reporting configuration) stayed on generic support in on-demand
  mode while the full catalog resolved it. Now a device is a fetch target
  from its configure on, and the configure waits up to 60 s for the
  definition while shards holding its keys are unchecked
  (`catalog/status` `missing`, `definition_needed`; a sleepy device only
  while it is awake): the device is configured by its definition, not
  first by everything generic support found. A configure op that fails is
  not resent during the interview; the interview ends 15 min after its
  configure started at the latest; failed ops are retried when their
  backoff is due (60 s, doubling to 1 h), for a sleepy device too instead
  of at every wake. An interview that reached its configure survives a
  restart as done. The device works meanwhile; the web UI shows
  "configure partial" for a device whose interview is done with
  `configure_failed`. Full mode is unchanged
  ([docs/device-support.md 5.3](docs/device-support.md#53-configure-binds-reporting-enrollment-sleepy-devices)).
- **A changed configure plan no longer leaves stale work behind**: ops the
  new plan does not have are dropped from the queue, a request parked for
  a sleepy device is not sent at its wake, one already sent is retired
  (not sent again at its timeout), and their failures (and
  `configure_failed`) are forgotten; an op queued, parked, sent already or
  in a group membership the NCP is doing is not queued twice. A failed IAS
  enrollment goes again once at once, then when its retry is due (a
  coordinator that refuses everything no longer loops), ahead of the binds
  and reporting parked for a sleepy zone's wake (right after it, their
  tries kept, encoded anew); ops the interview left
  failed are retried after their backoff once it is done. Clearing a
  reporting setting for an attribute `x-configure` leaves out sends the
  device's own default back.
- **A rare Wi-Fi driver assert no longer restarts the hub.** A hub on
  Wi-Fi restarted once after 23 h up: the closed Wi-Fi driver, handling a
  management frame from the access point, armed a timer that was not set
  up, and ESP-IDF's assert (`ets_timer_arm`, `timer_initialized`) stopped
  it; ESP-IDF names no fix for it yet. Every ESP image and its updater
  now arm the driver's timers through a guard that leaves such a timer
  unarmed, logs a warning, and counts it in `hub/system`
  `wifi.timer_skips`; a connected station then reconnects, as the
  restart did
  ([docs/crash-reports.md](docs/crash-reports.md#the-wi-fi-drivers-timer-assert)).
- **A radio swap keeps a sleepy device that the old radio didn't list as
  its child** (#376). An EmberZNet NCP's child table can lack a sleepy
  device that still polls it. The backup then had the device without a
  short address and not as a child, so the zigbee-rs NCP that took the
  network over served none of its polls. Backups now take a missing short
  address from the hub's device list. Where the coordinator is the only
  parent a device can have (no router, and no device of unknown type, in
  the hub's list or the radio's), the hub's sleepy end devices are written
  as the coordinator's children, and the next radio serves their polls at
  once. End devices whose receiver stays on (or not known to sleep) are
  written as before: a backup's child is restored as a sleepy one.
- **A device that lost its configuration without a leave is configured
  again** (#343). A zone or sensor reset and rejoined at once, reset while
  the hub was down, or restored onto an NCP with another IEEE address kept
  its configure results as done: its IAS enrollment, binds and reporting
  were not sent again. When a configured device joins again without a
  leave the hub saw, or announces itself, the hub now reads its IAS
  ZoneState and CIE address and one reporting configuration (only the zone
  read on its first frame after a restart) and redoes only what the device
  lost, enrollment first; a device that kept everything gets nothing more.
  A coordinator with another IEEE address re-sends every device's binds to
  the hub and IAS enrollment. Not in zrh-gw03 (short of flash)
  ([docs/device-support.md](docs/device-support.md#53-configure-binds-reporting-enrollment-sleepy-devices)).
- **Tuya EF00 devices get the Default Response they ask for** (#347). The
  hub answered no frame of cluster 0xEF00, so a TS0601 that asks for a
  reply to its datapoint frames could repeat them. EF00 frames now follow
  ZCL's rule as every other cluster's do (and as zigbee-herdsman answers
  them): a Default Response to a unicast that asks for one, none where the
  hub sends the command's own answer (time, gateway status), and one per
  frame (a copy within 2 s gets none). A model that must not be answered
  says so in its definition: `x-no-default-response` (EF00 only, one
  command, or every frame of the device as zigbee-herdsman-converters'
  `skipDefaultResponse()`;
  [docs/device-support.md](docs/device-support.md#102-hub-behaviour)).

## 0.7.2 (2026-12-19)

The updater now updates over the air, the Dongle Max runs SONOFF's
EmberZNet 9.1 at any of its line rates, the lite edition keeps about half
the RAM per device it did, and the hub takes on more of a coordinator's
duties towards devices. Images in this release: `tbr-hub` (Thread BR
board, 4 MB and 8 MB), `zrh-pr2`, `zrh-pr2-matter`, `zrh-donglem`,
`zrh-lite`, `zrh-lite-znp`, `zrh-zbbp`, `zrh-gw90`, `zrh-gw03`, the new
`zrh-s3-mg21` (Egony S3-MG21, untested on hardware) and the Linux hub
(`zigbee-rs-hub`), all at 0.7.2; the updater is `zrh-safeboot` 0.2.2.
API 1.15 (1.12 in 0.7.1): every addition is optional, so older clients
keep working. An update keeps all data.

### Highlights

- **The updater updates over the air.** Settings › Firmware › Upload
  firmware file with the release's `zrh-safeboot-0.2.2-<board>.bin`: the
  running hub checks the release's signature, verifies the whole file,
  then writes it power-cut safe (an install record in `sb/j0`/`sb/j1`; the
  whole updater image verified at every boot). No USB needed to leave the
  keyless 0.1.x or the 0.2.0 updaters (details below).
- **Thread BR board:** H2 radios with 2 MB of flash get the matching
  zigbee-rs NCP image (`thread-br-h2-ncp-2mb`, NCP 0.1.11); a radio
  firmware built for more flash than the radio has is reported as such.
  *Permit join* on a hub without a network says why and what to do (no
  more "ZRHP status 0x05"), and a fresh hub offers **Create network**.
- **SONOFF Dongle Max:** EZSP 19 (EmberZNet 9.1); SONOFF's EmberZNet
  9.1.0 offered online; the NCP's UART rate is found (115 200 to
  921 600 Bd); the `files` claim takes SONOFF's staged MG24 update
  (spill blocks in `ota_store`); the zigbee-rs NCP installed online and
  the way back to EmberZNet (NV clear first, #373).
- **IAS zones:** zones that wait to be enrolled (OSRAM SMART+ Motion
  Sensor and other CentraLite designs) are enrolled first, unasked, and
  stay on the network; zone IDs are stable and unique per hub.
- **Coordinator duties:** Poll Control check-ins answered before queued
  work; Tuya gateway and time requests answered once; reads of the hub's
  Basic and Time attributes answered; no Default Response to broadcasts.
- **Aqara/Xiaomi:** the vibration sensors (DJT11LM, DJT12LM) and the
  cubes (MFKZQ01LM, CTP-R01) run their definitions; the Mi motion sensor
  RTCGQ01LM shows motion without one; no more fake `jammed` lock.
- **Memory:** the lite edition keeps about half the RAM per device it did
  (5.7 → 2.9 KB on the ESP32 in the lite benchmark's mix: one copy of a
  model's definitions, 8-byte entity values, smaller index keys); no-PSRAM hubs (HMG-01 Plus / UZG-01 design, GW90-TI, ZBBridge
  Pro) no longer run out of heap on a ZNP backup, a long device list or a
  network map. The constrained images have 52 to 70 KB more flash
  headroom (no panic locations, no ESP-IDF error names).
- **Devices:** **Force remove** while a removal waits for a sleepy device,
  and `api <json>` on every board's console; a model ID in another case
  finds its definition (as in Zigbee2MQTT); support coverage says which
  devices generic support covers completely; battery scene switches are
  buttons.
- **Home Assistant** discovers the ESP hubs on the LAN
  (`_zigbee-rs-hub._tcp`; not the ZB-GW03); use integration 0.13.0.
- **Report a problem** from the web UI: a prefilled, sanitized GitHub
  issue (bug report or device support).
- **Linux hub:** the Matter bridge (experimental, on by default); on a
  small flash (OpenWrt) switches for every automatic download, a
  free-space check before each write, and an optional signed self-update.
- **LilyGO T-ETH series:** board files and CI-built `zrh-teth` and
  `zrh-tipoe` images (untested, not released).
- **Fixes:** the radio card on the Thread BR board and the ZBBridge-PR2
  (#379); the way back from the zigbee-rs NCP on the Dongle Max (#373,
  #375); the first visit of Catalog and Settings (#374, #377); a refused
  network formation no longer leaves a "restore needed" network; a
  replaced network's imported devices go with it; TX power *Apply* with an
  empty field; battery entities for sleepy devices that declare a DC
  source; and more below.

### Known issues

- **Switching the radio firmware can drop sleepy end devices** (#376):
  moving a radio between EmberZNet and the zigbee-rs NCP (the Dongle
  Max's online switch, or a backup restored onto the other firmware) may
  carry a sleepy end device over without its child entry; it is then no
  longer heard and has to be paired again. Routers and mains-powered
  devices are not affected. To be fixed in 0.7.3; until then, keep the
  radio firmware you run if you have sleepy devices.

### Upgrading from 0.7.x or 0.6.x

- **Data:** an update keeps the network, the devices and the settings.
- **The hub:** Settings › Firmware › Check online and Install, or Home
  Assistant's update entity (integration 0.13.0 or later recommended).
  The Dongle Max and the Linux hub update as before.
- **The updater (0.2.1 or older → 0.2.2), optional but recommended:**
  once the hub runs 0.7.2 and has confirmed it, Settings › Firmware ›
  Upload firmware file with this release's
  `zrh-safeboot-0.2.2-<board>.bin` for your board. It keeps settings,
  network and devices; avoid cutting the power while it is written (a cut
  leaves the updater `broken`: the hub keeps running and asks to install
  it again). Updaters 0.1.x stay
  keyless (`unchecked`) until replaced this way
  ([docs/safeboot.md](docs/safeboot.md#updating-the-updater)).
- **A HMG-01 Plus still on 0.5.0** (its interim table, no updater): one
  USB install of this release without an erase, as for 0.7.1
  ([docs/hmg01-plus.md](docs/hmg01-plus.md#from-050s-interim-table)).
- **zigbee-rs NCP:** 0.1.11 is recommended (the Thread BR board's 2 MB H2
  needs it).
- **Catalogs:** mixed-case model IDs (IKEA's `TRADFRI …`) are matched with
  a catalog built by this release's `zdefc`; installed catalogs keep
  working.

### Changes

- **Updater 0.2.2** (`zrh-safeboot-0.2.2-<board>.bin`): the updater of
  this release, with its own version so a hub and Settings › Firmware can
  tell it from 0.2.1: the Egony S3-MG21's build (its console on UART0),
  the LilyGO T-ETH boards' builds (CI only), and an app slot's version
  read with the shared bounded reader. It installs over the air through a
  hub of this release (below), or with USB as before.
- **Dongle Max: the way back from the zigbee-rs NCP starts with the NV
  clear again** (#373). The radio card told the zigbee-rs NCP by its
  firmware string, which on the ZRHP backend is the bare version, so
  "Back to EmberZNet…" never showed and EmberZNet was offered over the
  zigbee-rs NCP's NV; it now goes by the backend (or product). With the
  zigbee-rs NCP running, the NV clear comes first and EmberZNet only once
  the kept network waits for it. "Up to date" names the EmberZNet version
  only (not the pinned build's UART rate), and a network restore clears
  the "restore needed" NCP error at once instead of at the next restart.
- **A definition's expressions keep only its constants**: an entity
  definition with an expression kept the whole decoded definition alive
  (its match clauses and white labels: hundreds for some Tuya plugs) for as
  long as a device used it. 2.4 KB less per model on the ESP32 in the lite
  benchmark (5.6 → 3.2 KB), more for definitions with long white-label
  lists.
- **An entity's own value takes 8 bytes in RAM instead of 16**: a float,
  an integer of up to 48 bits, a boolean or nothing is packed into the
  entity's state; text, bytes and larger integers are kept apart as
  before, unchanged in the API and the stored last values. 8 B less per
  entity (~70 B per device on the ESP32).
- **The host store's index keeps a device's record keys as its IEEE**
  (`dev/zb:…`, `st/zb:…`: two allocations of 22–23 bytes each before),
  in RAM only: the journal and the keys its users see are unchanged.
  ~30 B and two heap blocks less per device on the ESP32.
- **EZSP 19** (EmberZNet 9.1, Simplicity SDK 2026.6: SONOFF's Dongle Max
  MG24 image 9.1.0) is a supported version: the host asks for 19 first,
  and the simulator runs it through the session, the requests, backup and
  restore. Its frames were compared against bellows' and
  zigbee-herdsman's EZSP 19 support (`docs/ezsp-backend.md`, "Versions"),
  and the hub ran on SONOFF's 9.1.0 on a Dongle Max.
- **Dongle Max: SONOFF's EmberZNet 9.1.0 online.** Settings › Zigbee
  radio firmware offers SONOFF's current MG24 NCP (9.1.0, EZSP 19,
  115 200 Bd), downloaded by the browser from SONOFF's OTA server and taken
  only with its pinned length and SHA-256; SONOFF's 460 800 and 921 600 Bd
  builds are named when uploaded (`docs/dongle-max.md`, "Online install of
  SONOFF's EmberZNet").
- **EZSP: the NCP's UART rate is found.** An EmberZNet NCP that gives no
  RSTACK at the rate the session starts at is tried at the rate kept last,
  the board's, 115 200, 230 400, 460 800 and 921 600 Bd (one short reset
  each, ~5 s); the rate that answers is kept (gateways: NVS
  `zrh/ezsp_baud`) and shown as "NCP link". The Dongle Max's boot
  detection probes EZSP the same way, so SONOFF's 460 800 / 921 600 Bd
  MG24 builds run (`docs/ezsp-backend.md`, "Line rate"). Nothing changes
  while the NCP answers at its rate.
- **Dongle Max: the `files` claim takes SONOFF's staged MG24 update.**
  SONOFF's ESP32 firmware 2.x keeps the MG24 image it installed
  (`/mg24_ota_file`, ~60 blocks), so the first boot's claim was refused
  ("SONOFF's file system has 65 blocks in use, the copy holds 29") and the
  hub ran with its data in RAM. Blocks beyond `stock_copy`'s 29 now go into
  up to 128 free blocks at the end of `ota_store` (the Zigbee OTA image
  store is that much smaller while claimed); the return to stock writes
  them back as well (`docs/dongle-max.md`, "The claim"). A unit whose
  first boot refused for this reason claims at its next boot.
- **Matter bridge on Linux** (experimental, test attestation): the Linux
  hub (`zigbee-rs-hub`: the binaries, the container image, the Home
  Assistant add-on) has the Matter bridge of the `zrh-pr2-matter` image,
  on by default and with every radio (ZRHP, EZSP, ZNP): the hub's Zigbee
  devices as bridged devices in Home Assistant's Matter integration, Apple
  Home or Google Home, commissioned on the network with the pairing code
  or QR code of Settings › Matter. It runs on the host's LAN interface
  (UDP 5540, `matter_port`; `matter_interface`; on OpenWrt `br-lan`,
  never an interface named as a WAN unless configured) with its own mDNS
  responder beside the host's on 5353, keeps its fabrics in `matter/` of
  the data directory, and needs the host's network in a container
  (`--network host`; the add-on's `host_network`). `matter = false` leaves
  it out. Settings › Matter has "Turn off"/"Turn on" (the hub restarts),
  on the ESP image too ([docs/linux.md](docs/linux.md#matter-bridge)).
  The add-on's discovery names the hub by the host name the Supervisor
  gives the add-on (its DNS has it), also on the host's network, and the
  daemon also listens on the ingress port the Supervisor assigns. The web
  UI's Matter card is only in the builds with the bridge (hub-web feature
  `matter`): the other images' web UI is about 0.5 KB smaller.
- **Xiaomi Mi motion sensor (RTCGQ01LM) shows motion without a
  definition**: Xiaomi descriptors leave out measurement clusters the
  devices report, so its Occupancy Sensing reports reached nothing and it
  showed only an empty `action`. For a Xiaomi device a reported cluster
  0x0400–0x0406 now counts as a server cluster (the first report makes the
  entity and is its first value); its `occupancy` comes from the reports
  only and goes off 90 s after the last one, as in Zigbee2MQTT; a Xiaomi
  sensor gets no remote `action` from the client clusters its descriptor
  lists. An RTCGQ01LM that answers no interview request completes from
  zhaquirks' layout.
- **Devices of one model keep their entity definitions once, also with
  expressions** (LUMI devices' `action`, `battery`, Tuya datapoints with a
  `from:`): a definition fetched on demand is decoded again for each
  device, and its expressions now compare equal when they are the same
  code of the same definition (its content hash), so the engine keeps one
  copy per model instead of one per device. The lite benchmark's 30
  devices of six models take ~2.3 KB less each on the ESP32 (5.7 → 3.4 KB
  per device, docs/lite-edition.md "Retained RAM per device").
- **Dongle Max: the zigbee-rs NCP online.** Settings › Firmware › Check
  for update offers the newest zigbee-rs ZRHP NCP for the MG24 from the
  release mirror (signed statement checked by the hub), to replace
  EmberZNet with the network carried over, or to update it; while it runs,
  "Back to EmberZNet…" flashes its NV clear, after which the pinned
  EmberZNet is offered again (`docs/dongle-max.md`).
- **The Linux hub on a small flash** (OpenWrt): switches for what it
  downloads and writes on its own, in the configuration or Settings ›
  Updates and downloads (`updates/get`, `updates/set`): automatic catalog
  updates (`catalog_updates`), the device OTA image store (`ota_images`:
  `store`, `stream` with no image file, `off`), the radio's firmware
  (`ncp_updates`: `online`, `manual`, `off`); `updates_preset =
  "small-flash"` turns every automatic download off. Before a download or
  an upload is written (a catalog bank, an OTA image, the hub's binary) the
  file system must have room for it and a reserve (1 MiB or 5 %, the
  larger, at most 64 MiB; `space_reserve_kib`, `space_reserve_percent`),
  else it is refused with the new error `insufficient_space` (needed and
  available); the previous catalog bank's slot is erased once a new one is
  active, `ota.bin` deleted when no store is configured. `hub/system` has
  the data directory's file system (`disk`) and the settings (`updates`).
  With `self_update = true` a standalone install updates itself
  (`firmware/check`, `firmware/update`, or an upload with its release
  statement): the signed manifest and the binary's statement checked with
  the release keys, no downgrade by default, the binary replaced
  atomically (the old one kept as `.bak` when there is room), staged in a
  private directory under `/tmp` when the flash has no room for two, the
  open file checked again (owner, mode, SHA-256) before it is installed or
  run, then the hub restarts. Never in
  a container, the Home Assistant add-on or for a packaged binary
  ([docs/linux.md](docs/linux.md#updates-and-downloads)).
- **Report a problem from the web UI**: Settings › Diagnostics › Report a
  problem and a device page's Report device support open GitHub's bug
  report or device support form filled in with what the hub knows (version,
  board, radio firmware, connection, free heap, uptime, reset reason,
  crashes; for a device its manufacturer, model, support and gaps,
  endpoints and clusters). The browser replaces IP and MAC addresses, IEEE
  and NWK addresses, PAN IDs, the channel, keys, tokens, users and
  passwords (also in URLs), Wi-Fi, broker and host names with
  placeholders first and shows the text to check; a report too
  long for a link is copied to paste into the form. The repository has
  issue forms for bug reports, device support and hardware reports. The
  web UI grows by about 2.8 KB compressed (a module loaded on click), so
  the 4 MB images (the lite edition, the 4 MB S3s) leave the buttons out
  and keep the web UI's 73 KiB budget; only the images with the buttons
  get 77 KiB.
- **LilyGO T-ETH series (untested):** board files for the whole series
  (T-ETH-Lite ESP32 and ESP32-S3, T-ETH-ELite, T-Internet-POE, T-POE-Pro,
  T-Internet-COM), each with the hub's recommended wiring for an external
  CC2652 module (Z-Stack ZNP) on its header, clear of Ethernet, PSRAM, the
  TF card, LEDs, buttons and strapping pins
  ([docs/lilygo-t-eth.md](docs/lilygo-t-eth.md)); `zrh-teth` (T-ETH-Lite
  ESP32: the lite edition's ZNP image with PSRAM support on the 16 MB
  safeboot table) and `zrh-tipoe` (T-Internet-POE: `zrh-lite-znp` on its
  profile), built in CI and not released yet. The board registry takes the
  **RTL8201** PHY (driven by `zrh-teth` and its updater only), an RMII
  clock out of **GPIO0** and a W5500 without a reset line. The gateway
  images no longer link every board's profile (the console's `board set`
  checks against the image's own), and a PHY power line on the ESP32's
  MTDI strap keeps its pull-down across resets.
- **Home Assistant finds the hub on the LAN** (zeroconf): the ESP hubs
  offer their WebSocket API by mDNS as the DNS-SD service
  `<host>._zigbee-rs-hub._tcp.local` (port 80, next to the web UI's
  `_http._tcp`) once the coordinator is known, with a small TXT record:
  `id` (the coordinator's IEEE address, the integration's unique ID),
  `api`, `fw`, `board` and `path`
  ([docs/device-support.md 15](docs/device-support.md#15-boundary-to-a-home-assistant-integration)).
  An integration with zeroconf support offers to add a discovered hub
  (with its link button or the token) and follows a hub that moved to
  another address. The responder no longer repeats the answers a query
  says it knows (RFC 6762 7.1). Not on the eWeLink ZB-GW03 (`zrh-gw03`:
  no flash to spare; add it by address); a standalone Linux hub can be
  advertised by Avahi ([docs/linux.md](docs/linux.md#home-assistant-discovery-avahi)).
  No API change.
- **A model ID in another case finds its definition, as in Zigbee2MQTT**:
  a device that reports `TRADFRI Signal Repeater` gets the definition of
  `TRADFRI signal repeater`, `Button` that of `button`, `ts011f` the
  `TS011F` one. Like zigbee-herdsman-converters, only a definition's plain
  model names (`zigbeeModel`) compare case-insensitively; fingerprints
  (Tuya `_TZE200_…` names and the like) and manufacturer names stay exact
  ([docs/device-support.md 6.2](docs/device-support.md#62-match-clauses)).
  Names entirely in lowercase or uppercase are found with the catalogs
  already installed; mixed-case ones (IKEA's `TRADFRI …` and the like)
  need a catalog built with this release's `zdefc`, which adds their
  lowercase index keys (about 6 KB more in the bank); such catalogs still
  work on older hubs. A device without a definition may ask the on-demand
  catalog for up to two more shards (its model's lowercase and uppercase
  keys).
- **Aqara vibration sensors and cubes run their definitions**
  ([docs/device-support.md 17.4](docs/device-support.md#174-vendor-templates-c-tier)):
  the `lumi` template implements Zigbee2MQTT's vibration and cube helpers,
  so the DJT11LM (vibration, tilt and drop actions, `vibration` cleared
  90 s after the last one, strength, the three axes and their angles,
  sensitivity 1–21 written when the sleepy sensor next wakes), the T1
  DJT12LM (shake, triple strike, movement, battery), the cube MFKZQ01LM
  and the Cube T1 Pro CTP-R01 (shake, throw, tap, slide, flips with their
  sides, rotations with the angle, the side up as a sensor; the T1 Pro's
  operation mode) resolve to their definitions instead of the generic
  tier. Older hubs refuse these definitions and keep the devices generic,
  as before; so does the ZB-GW03 image (`zrh-gw03`), which leaves these
  helpers out for lack of flash.
- **No more `jammed` lock on Xiaomi sensors**: the generic tier makes a
  lock from Door Lock only if the device's lock state is not refused, and
  for a Xiaomi device only if it answered it; otherwise the cluster is
  listed under `support_gaps` (the DJT11LM reports its vibrations on Door
  Lock).
- **Catalog banks can hold the Lumi and Tuya definitions the hub runs**
  ([docs/device-support.md 17.4](docs/device-support.md#174-vendor-templates-c-tier),
  "Catalog banks and older hubs"): `hub-devices` gets the example
  `template_check`, which the definitions catalog build runs to put a
  vendor-template definition into its banks only if this firmware runs it
  (helpers, their arguments and exposes), and the test `bank_compat`, which
  loads every definition of a published bank and resolves each template
  definition. No format change: hubs before 0.4.3 skip these definitions
  by `requires` and keep generic support, as before; 0.4.3 to 0.7.1 run
  them from the bank without fetching shards.
- **Tuya gateway and clock replies**: the hub echoes the gateway query's
  sequence so devices can stop retrying. A time request gets one reply on
  its own endpoint once the hub knows UTC, never the hub's uptime.
- **Force remove while a removal waits**: a sleepy device that does not
  wake up (or keeps leaving) no longer leaves its device page stuck at
  "Removing… waiting for the device" with only Cancel: **Force remove**
  now sits beside Cancel, as it did only after a failed removal, and on a
  sleepy device's page beside Remove. It forgets the device at once (after
  a confirmation); the leave request still goes out for
  its next poll, the coordinator removes it, and the hub does not import it
  again from the NCP's tables. `devices/remove` with `force` already did
  this; tests now cover it on ZRHP and EZSP.
- **`api <json>` on every board's console**: the gateways' and lite
  images' consoles and the S3 hub's send one request of the WebSocket API
  and print its result (a list piece by piece, never whole in RAM), as the
  ESP32-S31's console already did. For what the web UI cannot do at the
  moment, e.g. a stuck device:
  `api {"type":"devices/remove","device":"zb:<ieee>","force":true}`;
  `help` lists it.
- **Definitions can use the units `g/m³`, `L/h`, `mm/s` and `rpm`**
  (absolute humidity, water flow rate, slide speed and motor speed in
  Zigbee2MQTT's converters): the zdef unit table gains them at the end, so
  catalogs that use them still load on older hubs, which show those
  entities without a unit.
- **Sleepy devices** can discover the hub's Poll Control client. The hub
  answers Check-in before sending waiting requests and no longer stops
  fast polling while the device is still answering them.
- **Three boards are field-tested**: a tester's units run hub 0.7.x on
  the SONOFF Zigbee Bridge Pro gen 1 (ZBBridge-P, `zrh-zbbp`), the AVATTO
  GW90-TI (`zrh-gw90`, installed with 0.7.0 and updated online through
  its updater) and the eWeLink ZB-GW03 (`zrh-gw03`, its radio reflashed
  over SWD with an open Gecko bootloader 3.2.1 and EmberZNet 9.0.2,
  EZSP 18). There is no full checklist yet, so their images stay
  experimental, but their release manifest entries now say
  `"hardware_tested": true`: the web flasher no longer asks to confirm an
  untested board for them. Their board names lose the " (untested)"
  suffix, and the console no longer prints the untested-profile warning.
  [docs/compatibility.md](docs/compatibility.md) lists them as 🟡
  field-reported (0.7.x).
- **Devices reading the hub** get Basic and Time attributes or an explicit
  unsupported status instead of a timeout. The Time server no longer claims
  to be both master and follower or reports local time before UTC is known.
- **Hardware reports**: a GitHub issue form,
  [Hardware report](https://github.com/faronov/zigbee-rs-hub/issues/new?template=hardware-report.yml),
  asks for the board, the hub and radio firmware versions, how it was
  installed and what works; the README links it under "Report a
  problem".
- **Broadcast reports and commands** no longer elicit a ZCL Default
  Response from the hub. Unicast behavior is unchanged.
- **The radio firmware update picks the image for the radio's flash.**
  `ncp/update/status` `release_board` is the zigbee-rs NCP release board
  whose image fits the flash the NCP reports: on a Thread BR board whose
  H2 has 2 MB, `thread-br-h2-ncp-2mb` (built from zigbee-rs NCP 0.1.11
  on; null with `release_board_why` when no image is known for the
  flash). The hub's own download and *Install from GitHub* use it; an
  image whose header names more flash than the radio has, or a partition
  table ending beyond it, is refused before anything is written. When the
  running image does not fit (layout mismatch), *Install from GitHub*
  flashes the whole set with the partition table through the ROM loader
  (where the release mirror has the app, bootloader and partition table;
  the hub writes a blank otadata, which the mirror does not publish), else points to the web
  flasher or a `…-merged.bin` upload. On the hub's side a layout change
  (the radio's firmware does not fit its flash) is refused over `FW_*`
  and as an app alone through the ROM loader: `ncp/update/start` and
  `ncp/update/online` answer `ncp_layout_mismatch` unless the bootloader
  and the partition table are staged with the app; an image or table for
  more flash than the radio reports is refused, and a staged table must
  match the app's layout. The radio reports its chip's flash, so the
  4 MB release image on an 8 or 16 MB H2 or C6 still updates over `FW_*`
  ([docs/ncp-update.md](docs/ncp-update.md)).

- **Permit join says why it cannot open, and what to do** (API 1.15). A
  hub whose network is not up no longer answers *Permit join* with the
  radio's raw status ("network/permit_join: ZRHP status 0x05"): the error
  is `network_not_up` with a `reason` (`no_network`, `lost`, `mismatch`,
  `held`, `starting`, `not_up`) and a `hint` (create a network, restore,
  adopt, wait), and nothing is sent to the radio. Errors may carry
  `reason` and `hint` from now on; the radio's statuses in messages are in
  words with their number ("the radio refused: the network is not up
  (ZRHP status 0x05)"). The web UI shows the hint with every error.
  Shorter texts on the TX power and radio firmware cards keep the page
  within its budget.
- **A fresh hub offers to create its network.** The Network card (Devices
  page) shows "No Zigbee network yet" with **Create network** (on the
  channel the last energy scan recommends, else the quietest).
- **A radio that cannot run Zigbee is reported as such** (API 1.15
  `network/info` `fault`). A zigbee-rs NCP image built for a larger flash
  than the radio has (the 4 MB `thread-br-h2-ncp` image on a Thread BR
  board whose H2 has 2 MB) keeps its Zigbee stack off. The hub showed only
  "NCP error: NCP fatal kind 1 … layout mismatch" on the Hub card, said
  `no_network` and "up to date" for the radio firmware. Now the Network
  card says "the radio's firmware is built for a 4 MB chip but this radio
  has 2 MB of flash: its Zigbee stack does not start" with what to
  install, the radio firmware card never says "up to date" then, and
  *Permit join*, `network/form`, `network/reset`, `network/adopt`,
  `network/restore` and `network/import` answer `ncp_layout_mismatch` with
  that hint without changing anything
  ([docs/thread-br-board.md](docs/thread-br-board.md#troubleshooting)).
- **The Thread BR board's H2 comes with 2 MB or 4 MB of flash**: the board
  registry lists both (`[[ncp.flash_variants]]`, a new optional field of
  the board schema) with the zigbee-rs NCP release built for each, and the
  docs say how to see yours and which image it needs
  ([docs/thread-br-board.md](docs/thread-br-board.md#the-h2s-flash-2-mb-or-4-mb)).

- **A device without a definition says whether generic support covers
  it** (API 1.13): the device record's `support` is `definition`,
  `generic_complete` (a standard ZCL device whose clusters the generic
  rules all expose, such as a temperature/humidity/battery sensor) or
  `generic_partial`, with `support_gaps` naming what is not exposed (a
  manufacturer cluster or attribute, Tuya EF00, a cluster no generic rule
  maps, refused reporting, an incomplete interview;
  [docs/device-support.md 5.6](docs/device-support.md#56-support-coverage)).
  The web UI's device badge reads "generic, complete" or "generic:
  missing …"; the Home Assistant integration can list only the devices
  that lack something instead of every device without a definition.
- **New image: `zrh-s3-mg21` for the Egony S3-MG21 coordinator**
  (experimental, **untested on hardware**;
  [docs/egony-s3-mg21.md](docs/egony-s3-mg21.md)): Egony's V5LAN carrier
  with an ESP32-S3FH4R2 Super Mini (4 MB flash, 2 MB quad PSRAM, Wi-Fi)
  and its Ebyte E104 EFR32MG21 with an EmberZNet NCP (EZSP 8 to 18,
  RTS/CTS at 115 200 Bd). The gateway firmware with the EZSP backend
  alone, MQTT (its own client), the Zigbee OTA server for streamed images
  and the radio's firmware written through its Gecko bootloader (plain
  EFR32MG21 images, only to an open bootloader), on the S3's 4 MB
  safeboot table with its own bootloader and updater
  (`zrh-safeboot-<version>-s3mg21.bin`: `zrh-s3-mg21-` images only, its
  console on UART0). Release id and update channel `s3-mg21`; the release
  assets `zrh-s3-mg21-<version>-app.bin`, `-full.bin` and the parts. The
  web flasher installs it over the carrier's CH340C with an erase (hold
  BOOT and press RESET for the ROM loader) after asking to confirm the
  untested board.
- **The Linux container image's base is pinned**: Alpine 3.22.8 by digest
  (the base of the current images; from Docker's official mirror on Amazon
  ECR Public), and its builds no longer pull from Docker Hub, whose
  anonymous rate limits failed them. The image's content is unchanged.
- **The updater is updated over the air** (the safeboot layouts: the
  lite edition's boards, the SONOFF Zigbee Bridge Pro, the AVATTO GW90-TI,
  the eWeLink ZB-GW03, the HMG-01 Plus, the Egony S3-MG21, the Thread BR
  board, the ZBBridge-PR2): Settings › Firmware › Upload firmware file
  with the release's updater file (`zrh-safeboot-…`) has the running,
  confirmed hub rewrite its updater (`factory`), without USB; the
  updater's line there says what its trust or state asks for
  (`firmware/status` `trust.note`). The 0.5.0 interim table's note on how
  one USB install moves the board to the updater layout now comes from
  the hub (`hub/system` `firmware.note`), not from the page. So boards
  with an old updater (0.1.x without release keys, 0.2.0 that holds the
  whole manifest in RAM) move to the current one. Only the updater file of
  a signed release for this board is taken: its release statement must
  verify with the hub's own release keys, the new updater must trust the
  key that signed it (no keyless updater, no downgrade), and the whole
  file is checked in a first pass before anything is erased; the second
  pass writes it, the first sector last, and reads it back. The bootloader,
  the partition table and `otadata` are never written, so the hub keeps
  booting through a power cut; an install cut short leaves the updater
  `broken` (`firmware/status` `updater`), and until it is installed again
  the hub refuses app updates and nothing starts the updater
  ([docs/safeboot.md](docs/safeboot.md#updating-the-updater)); the S3's
  crash loop then waits ever longer (10 minutes to 4 hours, the S3's USB
  on USB-Serial-JTAG for esptool) between starts of the hub, whose API can
  install the updater, instead of the USB-only safe mode. API 1.14:
  `firmware/updater/begin|chunk|end|abort` (one install at a time, named by
  the id `begin` answers), `firmware/status` `updater`, `trust.updater`
  `unknown` while the updater is being installed or broken, the error
  `updater_broken` of `firmware/safeboot`.
- **eWeLink ZB-GW03 (`zrh-gw03`) and Egony S3 + MG21 (`zrh-s3-mg21`):
  crash reports without the panic's file and line.** These two images are
  built without panic locations (`-Zlocation-detail=none`, about 53 and
  56 KB; as the other constrained images, below) to keep their app slots'
  reserve (128 and 64 KiB) free with the updater's own install; the backtrace and the release's ELF archive
  still locate a panic ([docs/zb-gw03.md](docs/zb-gw03.md),
  [docs/egony-s3-mg21.md](docs/egony-s3-mg21.md#size)).
- **The WebSocket API has a machine-readable schema**
  (`api/schema/zrh-api-1.schema.json`, JSON Schema; [docs/api.md](docs/api.md)):
  every frame, all 180 request types with their parameters, the results
  clients read, the events and topics, for clients to validate against.
  CI checks it against the hub's code (request types, parameters, the
  enums' values), its recorded session and the web UI's requests, and
  flags breaking changes (narrowed parameters, widened results) against
  the last release's schema; nothing of it is in the firmware. No change to the API (still
  1.12).
- **More free internal RAM on the lite edition's images without PSRAM**
  (zrh-lite, zrh-lite-znp, zrh-gw03, zrh-gw90; about 5 KB with every
  device heard): `hub/logs` keeps 1 KiB of recent lines (was 2 KiB), the
  diagnostics frames 1 KiB for all devices (was 2 KiB), the network
  health 3 hours of link history (was 6: the weak-link reasons are judged
  over these 3 hours), and Ethernet has 3 + 3 DMA buffers (was 4 + 4;
  zrh-zbbp too).
- **More room in the classic ESP32 images without PSRAM** (zrh-lite,
  zrh-lite-znp, zrh-gw03, zrh-gw90, zrh-slzb06): the built-in example
  definitions, which those images never load, are no longer built into
  them (about 5.7 KB of flash each). The images with PSRAM keep them and
  now decode them only when no catalog bank is active (about 90 KB of
  PSRAM no longer taken at the start next to a bank).
- **ESP32-S31 in-process NCP: the radio no longer polls** (zigbee-rs
  #111): esp-idf-radio's receive, TX and energy-detect waits park until
  the radio's callback wakes them, instead of polling every 200 µs. With
  an idle network the S31's NCP thread went from 85.8 % to 76.2 % of core 1
  and `esp_timer` from 5.3 % to 0.7 % of core 0; on the single-core
  ESP32-C5 spike (same NCP code) the two together went from 84 % to 78 %.
  The rest is the stack's per-pass work with 2 ms receive slices (see
  docs/esp32-s31.md). The console's `radio` shows the radio's wake-ups. No
  change to the API.
- **More flash headroom in the constrained images: no panic locations, no
  ESP-IDF error names.** `zrh-lite`, `zrh-lite-znp`, `zrh-zbbp`,
  `zrh-gw90` and every `tbr-hub` image (4 MB, 8 MB, `zrh-pr2`) are built
  without Rust panic locations (`-Zlocation-detail=none`, as `zrh-gw03` and
  `zrh-s3-mg21`), about 52 to 63 KB less per image. A crash report's
  `panic` then reads `panicked at <redacted>:0:0` with its message: the
  message, the backtrace and the release's ELF archive still locate it
  ([docs/crash-reports.md](docs/crash-reports.md)). The 4 MB images
  (`zrh-lite`, `zrh-lite-znp`, `zrh-zbbp`, `zrh-gw03`, `zrh-s3-mg21`, the
  4 MB `tbr-hub` images) also leave out ESP-IDF's table of error names
  (about 7 KB): ESP-IDF errors show as hex codes in logs and error texts
  (`0x105` instead of `ESP_ERR_NOT_FOUND`, `-0x1` for `ESP_FAIL`), not as
  `UNKNOWN ERROR`. The 8 MB and 16 MB images keep the names. No change to
  the API.

### Fixes

- **The radio card works again on ZRHP hubs with a radio update** (the
  Thread BR board, the ZBBridge-PR2; #379, since 0.7.0):
  `ncp/update/status` sends `online` there as a flag, which the page took
  for the list of online images. The card's details and its "Restore
  network" button never showed, and the progress didn't refresh during a
  flash.
- **First visit of Catalog and Settings** (#374, since 0.6.0): the tab
  named a function of its module before the module was loaded, so the
  first visit threw "dfTab is not defined" (and `mfLoad`, `rdLoad`) and
  the Catalog's device selector stayed empty until the next visit; the
  install code dialog and the crash reports' button had the same flaw on
  their first click. They now wait for the module.
- **A battery scene switch is buttons, not switches.** A Tuya TS0044
  (and its kin) announces On/Off as an input cluster on each button's
  endpoint and sends command 0xFD from it: generic support showed four
  `switch` entities that could not control anything, while the device
  was being interviewed and also under its catalog definition. A battery
  (or sleepy) device's controller endpoint (On/Off Switch, Remote
  Control, light switches, the ZLL controllers) with an On/Off server now
  gets no switch; its commands are `action` events, and Tuya's 0xFD
  press is `single`, `double` or `hold` with the button's `endpoint`
  (`1_single`, `2_double`, … under the catalog definition). Its battery no
  longer shows "0 %, low" before the device reports one: a 0 read at the
  interview (Tuya remotes answer 0 until they have measured) stays
  unknown until a report.

- **ZNP hubs (HMG-01 Plus, GW90-TI, ZBBridge Pro): a network backup no
  longer takes the heap's last 20 KB.** The backup (Home Assistant takes
  one 2 minutes after devices joined) read the Z-Stack address manager,
  TCLK and APS key tables whole into RAM: 285 + 200 + 200 entries on
  Koenkk's builds, about 20 KB on the ESP32 next to the job's 12 KiB
  stack, while the devices were still being interviewed (a lite hub with
  five devices pairing reported 3 KiB free at its lowest). The import of the NCP's devices at every session start read the
  address manager whole too. Both now read an entry at a time and keep
  only the devices' entries (31 → 8 KB for the backup, measured on the
  host; `docs/lite-edition.md`, "Peaks of the ZNP image").
- **Web UI: a sleepy device's card keeps its title readable while it is
  interviewed.** A model id without spaces (`lumi.vibration.aq1`,
  `TS0044`) next to the "interviewing" badge and its wake-up hint was
  squeezed to one character per line. The title now keeps its width, the
  badges move below it when they do not fit beside it, and "Press a button
  on the device to wake it" is a line of its own under the title.
- **TX power: *Apply* with an empty field no longer sets 0 dBm.** With
  no network the field is empty; *Apply* sent 0 dBm, which the hub then
  kept and re-applied after every restart and used when forming. It now
  asks for a value.

- **A network the radio refused to form is no longer stored.** The hub
  stores a new network (and tags its records with it) just before it asks
  a zigbee-rs NCP to form it. When the NCP refused (`network/form`,
  `network/reset` or the console's `hub form`; for example an H2 whose
  NCP image is built for a larger flash, which keeps its Zigbee stack off),
  the record stayed: from the next session on the hub reported `ownership`
  `lost` ("the NCP has no network but the store has one: restore needed")
  for a network that never existed. A refusal now puts the store and the
  ownership tag back as they were. A hub that already stored such a
  network (never confirmed by an NCP, its channel still 0) drops it at the
  next NCP session when the NCP has no network and nothing used it (no
  device, frame counter or network record): `ownership` becomes
  `no_network` again and a network can be formed, no restore needed
  ([Troubleshooting](docs/thread-br-board.md#troubleshooting)). A stored
  network the NCP reports up later (a formation whose confirmation came
  late) gets its channel and becomes the hub's, as a formed one; one that
  may have run is never dropped.
- **IAS zones that wait to be enrolled stay on the network** (an OSRAM
  SMART+ Motion Sensor, a CentraLite design, never finished its interview:
  it left and joined again every few minutes). Such a zone sends no Zone
  Enroll Request: it waits for an unsolicited Zone Enroll Response and
  leaves the network when none comes soon after it joined. The hub now
  enrolls IAS zones first in their configure, before binds and reporting:
  the IAS_CIE_Address write, then, once that succeeded, a Zone Enroll
  Response (success, the zone's ID), as zigbee-herdsman does (a Zone
  Enroll Request is still answered too). The enrollment stays first when
  the write is retried (a sleeping zone missed it) and when a zone that
  left the network joins again: it is enrolled again at once, a request
  still waiting for its previous address dropped (its binds and reporting
  stay). The
  zone's lookup for its CIE (Match_Desc_req for an IAS Zone client) was
  already answered on every backend by the radio's stack from the hub
  endpoint, which lists IAS Zone as a client cluster; the simulated
  Z-Stack, EmberZNet and zigbee-rs NCPs now answer it too, and a suite run
  on every backend covers the lookup, the enrollment and the zone's
  alarm.
- **IAS zone IDs are stable and unique** (#345). A zone's ID came from the
  device's position among all devices: pairing or removing any device
  could move it, and the endpoints of a device with two zones had the
  same one. Each zone endpoint now gets the lowest ID no other zone of the
  hub has, kept in the device's record (also readable by earlier builds)
  and used for every Zone Enroll Response; a removed device frees its
  IDs. Zones paired before get theirs when the records are loaded and are
  enrolled with it at their next configure (the auto-enroll above). With
  all 255 IDs taken a zone is answered Too Many Zones.
- **A definition's IAS zone alarm is not shown twice.** Under a definition
  that maps an IAS zone's ZoneStatus (the OSRAM SMART+ Motion Sensor's
  `occupancy`, a door sensor's `contact`), the generic entity the zone
  type names on that endpoint (`motion` …) is no longer added beside it;
  the generic `tamper` and `battery_low` stay.

- **ESP32-S31 hub (development only): a removed device no longer stays a
  child of the in-process NCP.** `devices/remove` asks the NCP to remove
  the device (`NWK_REMOVE_DEVICE`), which the in-process zigbee-rs NCP now
  does for its own children (zigbee-rs #113, with zigbee-rs master
  4039a638): the child is asked to leave and dropped from the NCP's
  durable child table, so a restart no longer restores it and the hub no
  longer imports it again (#303).

- **`network/reset` replaces the network of a radio that is not the
  store's.** After switching a zigbee-rs NCP hub to another radio holding
  a network of its own (`ownership` `mismatch`, e.g. the ESP32-S31's
  in-process NCP after a USB NCP), `network/reset` failed with "form: the
  network is not in a state for this" because the radio's network was
  never left; `network/info` showed `state` `none`. The hub now reports
  what that radio stores (`formed_down`, `up`) and the reset leaves it
  before forming (#294).

- **No-PSRAM hubs: every API reply takes one block of its exact size.**
  0.7.1 wrote the app's own results that way; the engine's replies
  (device and entity lists, `devices/get`, groups, definitions, events)
  still grew their text by doubling, asking for the next power of two
  while holding the last (a 90 KB `entities/list` asked for 128 KiB).
  They are now measured first and written into one buffer taken with
  fallible allocation; a result without a block for it is answered
  `no_space` instead of aborting the firmware.
- **Battery entities for sleepy devices that declare a DC source.** A
  sleepy end device with Power Configuration gets `battery` and
  `battery_voltage` (and their reporting) whatever its Basic PowerSource
  says, once a read or report of them succeeds as for battery devices; before, one declaring a DC source (0x04, such as zigbee-rs's
  sensor examples) counted as mains and got none. Its `power` is still
  what it declares; existing entities are unchanged (#256).
- **No-PSRAM hubs: a network map is no longer in RAM twice.** The map's
  text is sized first and written into one block of its size, and on a
  hub that keeps no map (no PSRAM), it becomes the requester's
  `job_result` frame in that block instead of being copied (33 devices,
  measured on the host: 60 KB peak → 40 KB). Links and routes are capped at
  16 per known device, and 256 more; `notes` says how many were left out.

- **A replaced network's imported devices go with it.** Devices the hub
  imported from the NCP's tables without storing them (for example while
  its records were another backend's, after switching radios) stayed after
  `network/reset`, `network/form`, `network/restore`, `network/adopt` or
  `network/import` over another network,
  and the hub interviewed them at their old addresses on the new network.
  They are now dropped with the replaced network (the new network's
  import or a join adds them again); stored devices stay as before (#303).

- **No-PSRAM hubs: device, entity and state lists no longer need the
  whole list in RAM.** `devices/list`, `entities/list` and
  `entities/states` built every record as a JSON tree before writing the
  reply (about 700 KB of heap for 25 devices' 250 entities, measured on
  the host); they now go as the fragments of one WebSocket message, like
  the subscription snapshot, one record at a time. No fragment of a list
  or a snapshot is longer than the profile's piece (3 KiB on the lite
  edition; before, a device's records or a group list made a piece grow
  past 14 KB). The text clients receive is unchanged.

- **WebSocket budgets count what frames really hold.** A frame queued to
  a client is charged its block, not just its text (a piece's buffer was
  counted by its length). A message to a client with nothing queued may
  still be longer than the client's budget, but now only one such message
  at a time on the whole hub (ESP hubs and the Linux daemon); before,
  every idle client could take one past the total budget. While it is on
  its way it is counted apart: a network map sent to the web page no
  longer makes Home Assistant (or the page's own next event) look behind
  and get closed.

- **ESP32-S31 hub (development only): no connect error right after a
  Wi-Fi join.** `wifi set` / `hub/wifi/set` logged `ESP_ERR_WIFI_CONN`
  because the 30-second retry fired in the same turn as the join's own
  connect; the retry is now due 30 s after the join (#296).

## 0.7.1 (2026-12-15)

A fix release for the classic ESP32 boards' online update, with the radio
update over the zigbee-rs NCP's own link and the join workarounds from
main. 0.7.0's signed release manifest (84 KB) was more than the updaters of
the AVATTO GW90-TI, eWeLink ZB-GW03, SONOFF Zigbee Bridge Pro and HMG-01
Plus can hold: their online update to 0.7.0 restarted the updater and left
the hub on its version. 0.7.1's signed manifest is about 12 KB, so those
updaters, as installed, update online to 0.7.1. The updater itself is now
zrh-safeboot 0.2.1, which reads any manifest as it streams; it reaches a
unit only with a USB write (below). API 1.12, unchanged: what is new is
additive (new requests and fields; `manufacturer_code` is a maintenance
feature). An update keeps all data.

### Fixes

- **The classic ESP32 boards update online again** (AVATTO GW90-TI,
  eWeLink ZB-GW03, SONOFF Zigbee Bridge Pro, HMG-01 Plus): their updaters
  (zrh-safeboot 0.1.2 and 0.2.0) hold the whole signed release manifest
  in RAM, and 0.7.0's (84 KB) did not fit: the updater restarted and the
  hub came back on its old version ("the updater did not install
  hub-v0.7.0"). The signed `release-manifest.json` now names the release,
  each board's app file and the full manifest
  (`release-manifest-full.json`, everything else: install steps, notes,
  every file) by its SHA-256, so it is about 12 KB, and a release fails if
  it grows past 32 KiB. 0.7.0 itself still installs there as an upload of
  the board's `…-0.7.0-app.bin` in Settings › Firmware
  ([docs/safeboot.md](docs/safeboot.md#hub-070-and-the-classic-esp32s-updaters)).

- **No-PSRAM hubs (GW90-TI, `zrh-lite`): a request result no longer aborts
  the firmware when the heap has no block for it.** A GW90-TI restarted
  after 143 hours: its heap was low and fragmented (the OTA streams had
  paused), and the text of a `hub/system` result, growing from 2 KB to
  4 KB, found no 4 KB block. Results of API requests are now written into
  one buffer of their exact size taken with fallible allocation (no
  doubling growth: 2.4 KB instead of 2 + 4 KB at once); when even that is
  not there, the request is answered `no_space` and the hub keeps running.

- **ZB-GW03 radio updates for an SM-011 reflashed with an open Gecko
  bootloader** (#271): the hub's flasher takes a plain (unsealed) GBL for
  the EFR32MG21 when the bootloader's menu version is an open 2.0 or
  later, and still only sealed images on CoolKit's keyed 1.x; the check
  refuses before anything is sent
  ([docs/zb-gw03.md](docs/zb-gw03.md)).
- **Settings › Zigbee radio firmware › Install** on a hub without TLS
  starts the update after the browser's upload (#274).

### New

- **zigbee-rs radios update over their own link** ([docs/ncp-update.md](docs/ncp-update.md)):
  - A radio running a zigbee-rs NCP with `NCP_FW_UPDATE` (the Thread BR
    board's and the ZBBridge-PR2's H2, an ESP32-H2 or ESP32-C6 DevKit on
    the Linux hub) takes a signed release (`…-fw-signed.bin`) over ZRHP
    `FW_*` into its other slot while it keeps running the network.
  - It restarts on it as a trial, and the hub confirms it only when the
    network it owns is back and the radio's NWK frame counter has not gone
    back. Otherwise the radio returns to its previous image by itself.
  - Before anything is sent, the hub checks the file against the release
    keys (its own download: the signed manifest; an upload: its signed
    statement), checks that it is an NCP for this board and chip, and
    refuses an older version unless asked (`allow_downgrade`) and the
    running one unless asked (`reinstall`).
  - The network is backed up and kept first, and the hub does not
    restart.
  - Settings › Zigbee radio firmware installs the offered release this
    way, and takes such a file as an upload. The hubs with TLS download it
    themselves (`ncp/update/online`). On a hub without TLS, Install (the
    browser downloads the file) now starts the update when no image was
    staged before; it stopped after the upload.
  - `ncp/update/status` `zrhp` reports the job's progress, its result and
    how long the radio verified.
  - The ROM-loader path stays as the recovery path (`method`: `auto`,
    `zrhp`, `rom`).
  - The Linux hub and `hubctl serve` have the same `ncp/update/*` for a
    zigbee-rs radio.
- The hub confirms a trial NCP image only if its NWK frame counter is not
  below the one before the activation, and only with the network it owns
  back (or with no network of its own). A trial image that comes back
  without the hub's network, with another network, or with one the hub
  only observes is not confirmed: the update reports why, and the hub
  resets the radio once so that it rolls back at once instead of keeping
  the network down for its 10-minute trial window.
- `method` `auto` takes the ROM loader only for a lasting reason (no
  `FW_*`, another product, board or chip, no answer for 30 seconds). A
  link that is resynchronising is waited for. The web UI asks for `zrhp`
  when the radio takes `FW_*`. The in-band update file is held to the
  same version rule on the ROM-loader path.

- **Join workarounds (Xiaomi/Aqara and others):** some devices read the
  coordinator's manufacturer code while they join and leave again (or
  never report) unless it names their vendor (Aqara/Xiaomi: `0x115F`).
  The hub now sets the code by rules mapping the joiner's IEEE prefix to
  a code: built-in (zigbee-herdsman's `54:EF:44` and `04:CF:8C`, plus
  `18:C2:3C`), the catalog's (record `hub/join-workarounds`, extension
  `x-join-workarounds`: new vendors with a catalog update) and yours (up
  to 16, Settings › Join workarounds); a definition may declare a code for
  its device's rejoins (`x-join-mfr-code`). As zigbee-herdsman: each join
  while joining is open sets the joiner's code or the normal one; after
  joining closed a device still interviewed keeps its code; the normal
  code again after an NCP reset or a hub restart. On EZSP
  (`setManufacturerCode`) and on ZRHP with a zigbee-rs NCP that has
  `NWK_SET_MANUFACTURER_CODE` (faronov/zigbee-rs#106); Z-Stack cannot set
  it (Koenkk's coordinator firmware answers Aqara devices itself). New
  `network/manufacturer_code` and `network/manufacturer_code/set`,
  `hub/system` `app.manufacturer_code`, maintenance feature
  `manufacturer_code`
  ([docs/coordinator-boundary.md §2.8](docs/coordinator-boundary.md#28-coordinator-manufacturer-code-while-lumi-devices-join)).
  Floats are now written without core's formatter (12.7 KB less on the
  lite EZSP image), so the feature leaves its flash headroom as it was.

### Updater

- **Updater 0.2.1 reads the release manifest as it streams** (the
  classic ESP32 boards' and the S3's): it keeps the board's entry only and
  checks the Ed25519 signature as the bytes arrive, so a manifest of any
  size takes a few KiB (0.2.0 held all of it: 0.7.0's 84 KB restarted it
  on the classic ESP32). It logs the free heap and its largest block
  around each download. The hub's own download of a zigbee-rs NCP release
  (`ncp/update/online`) streams the same way. CI fails a classic ESP32
  updater whose static RAM grows past its budget
  (`tools/check-safeboot-ram.sh`). An updater is replaced only by a USB
  reflash of a release that has it ([docs/safeboot.md](docs/safeboot.md)).

### Upgrading from 0.7.0 or 0.6.0

- **Data:** an update keeps the network, the devices and the settings.
- **AVATTO GW90-TI, eWeLink ZB-GW03, SONOFF Zigbee Bridge Pro, HMG-01
  Plus** (classic ESP32 with an updater): Settings › Firmware › Check
  online and Install, or Home Assistant's update entity (integration
  0.12.1 or later: 0.12.0's update check failed since 0.7.0). The installed
  updater (0.1.2 or 0.2.0) takes 0.7.1 online. If an update to 0.7.0
  failed with "the updater did not install hub-v0.7.0", nothing was lost;
  install 0.7.1 the same way.
- **A HMG-01 Plus still on 0.5.0** (its interim table, no updater) has no
  online update and no Firmware section: one USB install of this release
  without an erase moves it to the updater layout and keeps its settings
  and data ([docs/hmg01-plus.md](docs/hmg01-plus.md#from-050s-interim-table)).
- **Updater 0.2.1** (`zrh-safeboot-0.2.1-<board>.bin`, in this release)
  is optional: an online update never replaces the updater. A USB write
  of it at the `factory` partition's offset keeps settings, network and devices;
  updaters 0.1.x stay keyless (`unchecked`) until replaced
  ([docs/release-signing.md](docs/release-signing.md#hubs-installed-before-signing-keyless-updaters)).
- **Release files:** `release-manifest.json` (signed) now names
  `release-manifest-full.json`, which describes every file
  ([docs/release-signing.md](docs/release-signing.md#what-is-signed)). The
  web flasher reads both (zigbee-rs #109).
- **zigbee-rs NCP:** 0.1.9 stays recommended; the update over the radio's
  own link needs an NCP with `NCP_FW_UPDATE`.

## 0.7.0 (2026-12-13)

The first signed release: every image and updater checks the release key
from here on. New boards: the SONOFF ZBBridge-PR2 (experimental, with an
opt-in Matter bridge image), the AVATTO GW90-TI and the eWeLink ZB-GW03
(both untested on hardware). The EZSP backend takes EmberZNet 6.7 – 8.2
(EZSP 8–18), never brings up a network it does not own, delivers queued
commands to sleepy devices at their poll, and installs a radio firmware
from a pinned list. Setup gets a captive portal and the API token with the
hub's button. `zrh-lite` holds 25 devices (18 in 0.6.0). Board facts now
come from one registry (`boards/`). API 1.12. zigbee-rs NCP 0.1.9 is
recommended. An update keeps all data; units installed before 0.7.0 keep
a keyless updater until one USB reflash (see Upgrading from 0.6.0).

### Highlights

- **Signed releases** (#189, [docs/release-signing.md](docs/release-signing.md)):
  the manifest, every image and the Linux binaries are signed; the hub,
  its updaters and the web UI check the signature against keys compiled
  into the image.
- **SONOFF ZBBridge-PR2** (#202, #206, experimental): `zrh-pr2` on the
  PR2's ESP32-S3, its H2 moved to the zigbee-rs NCP from the hub, RTS/CTS
  at 2 Mbaud. **`zrh-pr2-matter`** (#204, #216): the same image with a
  Matter bridge, on its own update channel.
- **AVATTO GW90-TI** (#197) and **eWeLink ZB-GW03** (#225, #227) images,
  both untested on hardware.
- **EZSP backend:** EmberZNet 6.7 and newer (#254), stored networks the
  hub does not own held down with `network/adopt` and `network/reset`
  (#250, #258), sleepy devices' queued commands sent at their poll (#260,
  #262), online radio firmware install from a pinned list (#252), clear
  Gecko bootloader key errors (#255).
- **Setup:** a captive portal, the hub's address and `.local` name on the
  setup page, and the API token with the hub's button (#200).
- **Less RAM on the ZRHP images** (#207, #209, #210, #213, #215, #217,
  #218, #220): `zrh-lite` 25 devices; 31 KiB more internal RAM on the
  PSRAM images.
- **App stack overflow on the images without PSRAM fixed** (#203; seen
  on the GW90-TI).
- **Xtensa Rust 1.97 and ESP-IDF v5.5.6** (#205, #208): every ESP image
  90–133 KB smaller with the new compiler, 10–17 KB of it back for
  ESP-IDF's fixes.

### New

- **Signed releases, checked by keys the hub already has**
  ([docs/release-signing.md](docs/release-signing.md)). A production tag
  fails without the release key; signing runs in a protected environment
  with a required reviewer. Only a `-dev.N` tag publishes an unsigned
  development build, which nothing offers as an update. The public keys
  (current and next) are in [keys/](keys/README.md).
  - **Uploads say where they came from:** `firmware/begin` and
    `ncp/update/begin` take the file's signed release statement and check
    it before anything is written. Answers say `authenticity`:
    `verified`, `unchecked` (no key in the image) or `unauthenticated` (a
    local upload, still accepted).
  - **The updater names its keys:** `zrh-safeboot` 0.2.0 carries a trust
    marker; `firmware/status` `trust` says `keyed` or `keyless`, and the
    web UI and the updater's page show it.
  - **No rollback through "newest":** the updater refuses a newest
    release older than the one asking, the last good or the installed
    one. A release asked for by its tag may still be older.
  - **The container image is pushed only after the signing.**
- **SONOFF ZBBridge-PR2** (experimental,
  [docs/sonoff-zbbridge-pr2.md](docs/sonoff-zbbridge-pr2.md)): `zrh-pr2`,
  the hub on the PR2's ESP32-S3 (16 MB flash, 8 MB octal PSRAM, Wi-Fi) with
  the 8 MB images' features (MQTT, the advanced console, the catalog's own
  download, the Zigbee OTA image store), on a 16 MB safeboot table with
  its own updater. The hub replaces SONOFF's RCP firmware on the H2 with
  the zigbee-rs NCP built for the PR2's 2 MB H2. Link: RTS/CTS on two
  spare lines and 2 Mbaud (`SYS_SET_UART`) with an NCP built for the PR2;
  an older NCP still runs at 460 800 without flow control. The pinhole
  button opens joining (short press) or confirms setup and the link
  button (held 3–10 s). Its buzzer answers **`hub/identify`** ("find my
  hub"). Back up the S3 and the H2 before the install: the backups are the
  only way back to SONOFF's firmware.
- **AVATTO GW90-TI** (untested on hardware,
  [docs/avatto-gw90.md](docs/avatto-gw90.md)): `zrh-gw90`, the lite
  edition's ZNP image on a 16 MB safeboot table (6 MiB app slot, 8 MiB of
  `hubdata` with the full catalog and a Zigbee OTA image store), its own
  updater, the radio flashed from the hub. Installed by the web flasher
  with an erase, after a full-flash backup.
- **eWeLink ZB-GW03** (EACHEN ZbBridge Pro Ethernet; untested on hardware,
  [docs/zb-gw03.md](docs/zb-gw03.md)): `zrh-gw03`, the lite edition's
  EZSP image (33 devices) on the lite safeboot table with its own updater.
  No USB bridge: installed with an adapter on the debug pads. The radio
  needs EmberZNet 6.7 or newer signed for the board's Gecko bootloader:
  Tasmota's 6.7.8 on V1.2, CoolKit's 7.4.5 on V1.4.
- **The ZB-GW03's radio flashed from the hub** (untested on hardware).
  Settings › Zigbee radio firmware checks a sealed GBL whole before it
  touches the radio, backs the network up, then streams it through the
  Gecko bootloader. It works also when the radio runs a firmware the hub
  cannot talk to.
- **EZSP radios: online firmware install from a pinned list** (ZB-GW03,
  Dongle Max; untested on hardware). Settings › Zigbee radio firmware
  offers the recommended EmberZNet (CoolKit's 7.4.5.0 for a ZB-GW03 V1.4,
  Tasmota's 6.7.8 as the V1.2's repair image, SONOFF's 7.4.5 for the
  Dongle Max). The browser downloads it from GitHub at a fixed commit; the
  hub takes it only if its size and SHA-256 match the ones compiled in.
- **EmberZNet 6.7 – 7.3 (EZSP 8–12) on the EZSP backend**
  ([docs/ezsp-backend.md](docs/ezsp-backend.md#versions)): ZB-GW03 V1.2,
  older SONOFF ZBBridges and EmberZNet 7.0–7.3 sticks run a session,
  install-code joining, backup and restore. `network/info` shows the
  version (`ncp.protocol`), and the log says when a version has not run
  on hardware yet. On EZSP 8 a restore cannot rewrite the coordinator
  IEEE or the NWK update ID. EZSP 7 and older stay refused.
- **The setup access point is a captive portal:** a phone that joins
  `zrh-<board>-XXXX` opens the setup page itself. Once the hub is on the
  Wi-Fi it was given, the page shows its new address and its
  `zrh-<board>-xxxx.local` name (multicast DNS, also the DHCP host name).
- **The API token with the hub's button** (API 1.12): the web UI's token
  prompt has *Get the token with the hub's button*; hold the hub's button
  3–10 s within a minute (`link confirm` on the console). Only a client
  on the hub's own subnet may ask, a browser only from the hub's own page;
  the console's `token` stays the fallback. The Linux hub answers `unsupported`.
- **Board registry** ([boards/README.md](boards/README.md), RFC 0001):
  every board, chip, partition layout and release image is described once
  in `boards/` and checked by `tools/boardc`. The hub's board profiles, the
  release tables and the compatibility passport are generated from it.
  Every release manifest entry now says `hardware_tested` (a unit of that
  board has run the hub); the web flasher asks before it installs an
  image no unit has run.

### Experimental

- **Matter bridge, `zrh-pr2-matter`** (opt-in,
  [docs/matter-bridge.md](docs/matter-bridge.md)): the ZBBridge-PR2's image
  that shows the hub's Zigbee devices to Matter controllers (Home
  Assistant, Apple Home, Google Home) as bridged devices over Wi-Fi:
  lights, plugs, sensors, covers, thermostats, locks, fans, valves,
  meters, air quality, smoke and CO alarms, remotes' buttons. rs-matter
  0.5.1 with **test certificates**: not certified (Home Assistant needs
  the Matter Server's test-net DCL option). Released as its own update
  channel (`sonoff-zbbridge-pr2-matter`): switch either way by uploading
  the other image's app file, then wait until it shows as last good.
- **ESP32-S31 hub, development only (no release asset)**
  ([docs/esp32-s31.md](docs/esp32-s31.md)): `zrh-s31hub` on ESP-IDF 6.1.1.
  The zigbee-rs NCP runs in process on the S31's own 802.15.4 radio (#244),
  or a Zigbee dongle on its USB-A host port is the radio (#250: CDC-ACM
  and CP210x, ZRHP or EZSP, unplug and re-plug without a restart).

### Changes

- **EZSP radios never bring up a network the hub does not own** (#250,
  #258, [docs/ezsp-backend.md](docs/ezsp-backend.md#stored-networks)).
  Every EZSP image (Linux and macOS, Dongle Max, ZB-GW03, the S31's USB
  radio) reads what the radio stores without starting it. A network that
  is not the hub's stays off the air until you choose in Settings ›
  Network: **Adopt network** (`network/adopt`), **New network**
  (`network/reset`) or a restore. Existing installs need nothing: the
  hub's own network is recognised as before.
- **ZRHP host: less RAM, same wire protocol.** The link keeps its frames
  in byte arenas (#215), the gateways' driver reads the UART itself
  (#210), the coordinator's pump runs on the lifecycle thread (#218,
  #220), and the host core's threads are sized to their checked stack
  depth (#209, #217). `zrh-lite` holds 25 devices (18 in 0.6.0); the
  PSRAM images keep about 31 KiB more internal RAM free.
- **Xtensa Rust 1.97.0.0 with esp-idf-svc 0.54.2** (#205): every ESP
  image 90–133 KB smaller, the updaters about 10 KB, every checked stack
  path shorter. **ESP-IDF v5.5.6** (#208; from v5.5.1: Wi-Fi, mbedTLS,
  lwIP and HTTP server fixes) adds 10–17 KB back. `hub/system` `heap.min_free` reads up to 32 KB
  lower on PSRAM boards for the same memory (ESP-IDF no longer counts its
  DMA reserve).
- **The setup page's confirmation step** says which button to hold, how
  long, and what the LED does meanwhile.
- **HMG-01 Plus and GW90-TI: the LAN8720 is reset again once its clock
  runs**, so the PHY never leaves reset without its clock.
- Board docs say what the LED means; the Zigbee Bridge Pro docs say to
  power the board from micro-USB, not the adapter's 3.3 V.

### Fixes

- **EZSP: commands queued for a sleepy device are delivered at its poll**
  (#259, #260, #262,
  [docs/ezsp-backend.md](docs/ezsp-backend.md#sleepy-devices)). EmberZNet
  only reports a child's polls when asked, so a sleepy device that sends
  no reports never got its queued commands. The hub now asks for poll
  reports (EZSP 8–18), releases what waits at a poll, and the radio holds
  it up to 30 s (was 7.68 s) for the next poll. Polls are tracked for as
  many children as the radio's child table holds (up to 64; was 32). A
  device that polls more rarely still gets it after its next report.
- **A radio image refused for its key no longer leaves the radio in its
  bootloader** (#255): the hub starts the old firmware again and says why
  (signed for another bootloader or board revision; on the ZB-GW03, which
  image fits its revision).
- **Settings › Zigbee radio firmware is shown while the radio is not
  running** (#253), e.g. a ZB-GW03 radio on an EmberZNet the hub refuses:
  features that need no radio are listed from the start.
- **A ZRHP NCP that reboots with the same session cookie gets its network
  back** (#213): the hub resumes in full (`NWK_INIT`, endpoints, install
  codes, join window) instead of reporting a network the NCP no longer
  runs.
- **Memory corruption on the images without PSRAM** (#203; seen on the
  GW90-TI): the application thread ran past its stack while it resolved a
  device after a catalog commit. The app is built off that stack, refused
  requests no longer nest, deep JSON is refused unparsed, and CI checks
  the thread's deepest path, recursion included. A stack overflow now
  panics at once, naming the task.
- **The setup access point's POSTs** no longer parse a body from any host
  on the LAN: only through the open access point, at most two levels
  deep.
- **Only the app installed without the board's table** (#198): the web UI
  shows a red "data in RAM only" banner (`hub/system`
  `storage.warning`), and the Catalog tab says why it is unavailable
  (`catalog/status` `unavailable`) instead of a TypeError.
- **SONOFF Zigbee Bridge Pro: PSRAM after a software reset** (#201): on a
  unit, 0.6.0 failed ESP-IDF's PSRAM test whenever the updater started it
  with a software reset. `zrh-zbbp` now resets the PSRAM at every boot, and
  the updater holds its lines in a safe state. Not yet run on a unit.
- **MQTT bridge:** the coordinator is no longer missing from
  `bridge/devices` for a minute after a start.
- **IAS zones without a definition** keep their entities across restarts.
- **TVOC and formaldehyde** are in ppb (they read 0 ppm).
- **Door lock commands** no longer fail after 30 s although the lock
  obeyed (its own response now ends the request).

### Upgrading from 0.6.0

- **Data:** an update keeps the network, the devices and the settings,
  through the updater (Thread BR board, lite edition, Zigbee Bridge Pro),
  the self-update (Dongle Max) or the package, image or add-on (Linux).
- **Updaters installed before 0.7.0 are keyless** (`zrh-safeboot` 0.1.0
  from 0.5.0, 0.1.1 from 0.6.0, and 0.1.2 builds from main): they install
  0.7.0 and later releases `unchecked` (SHA-256 only), and an online update
  never replaces them. One USB write of this release's updater
  (`zrh-safeboot` 0.2.0) at its offset keeps settings, network and devices
  and makes the unit check signatures
  ([docs/release-signing.md](docs/release-signing.md#hubs-installed-before-signing-keyless-updaters)).
  The Dongle Max and SLZB-06 need nothing.
- **A Zigbee Bridge Pro on 0.6.0:** 0.7.0's image resets the PSRAM itself
  at every boot, which should let it start after the updater's software
  reset; if it does not, follow the recovery in
  [docs/zbbridge-pro.md](docs/zbbridge-pro.md#known-issues).
- **EZSP radios:** a hub on its own network starts as before. A radio that
  holds a network the hub does not own is held down until you adopt it,
  reset it or restore a backup.
- **zigbee-rs NCP 0.1.9** (`ncp-v0.1.9`, released separately) is
  recommended on the zigbee-rs NCP: the host link's byte pool, a new
  session cookie at every boot, RTS/CTS at 2 Mbaud on the ZBBridge-PR2,
  and signed `FW_*` update files. 0.1.8 keeps working; on the PR2 it runs
  at 460 800 without flow control. Update the NCP as before (Settings ›
  Zigbee radio firmware).
- **Home Assistant:** integration 0.11.0 keeps working. A release that
  checks the hub's release signatures follows this one.
- **API clients:** API 1.12 adds `hub/link/start` (before `auth`) and
  `link` in `auth_required`; `hub/identify`; `network/adopt`,
  `network/info` `held`, `hub/system` `ncp.network_held` and
  `ncp.held_network`; the release statements (`release`, `authenticity`,
  `firmware/status` `trust`); `ncp/update/begin` `online`. What a client
  may see change: `network/form` is refused while an EZSP radio's network
  is held.

### Tested on hardware

On development builds of this release (no hardware run of the tagged
build yet):

- **SONOFF ZBBridge-PR2** (one lab unit): the H2 moved from SONOFF's RCP to
  the zigbee-rs NCP from the hub, a network formed, backup and restore,
  an update through its updater, a soak; NCP at 2 Mbaud with RTS/CTS.
  `zrh-pr2-matter`: commissioned from Home Assistant, Zigbee test devices
  through the bridge (covers, thermostats, locks, fans, plugs, alarms,
  air quality, buttons), updates and restarts while commissioned.
- **ESP32-S31 development board** (no release): the in-process NCP formed
  a network, a router joined and was interviewed, chip resets resumed,
  hundreds of in-process NCP restarts without heap drift. As USB radios:
  a zigbee-rs nRF52840 dongle (network formed, unplug and re-plug, a sleepy
  end device joined and got a queued command at its poll), and a stick on
  EmberZNet 7.1.1 (EZSP 9: the held-network guard, `network/reset`,
  backup, scans, restart and re-plug; a sleepy device's queued Identify
  delivered at its poll after #260).
- **EZSP 9 on the macOS hub:** the same stick: session, backup and
  restore onto it, restart.
- **SONOFF Dongle Max:** the ZRHP stack changes measured (31 KiB more
  internal RAM free).
- **Not run:** the ZB-GW03 (no unit; its radio flashing and the online
  install), the GW90-TI, the Zigbee Bridge Pro's PSRAM fix, `zrh-lite` on
  the HMG-01 Plus, the 8 MB images, install-code joining on EZSP.

### Known limitations

- **Untested boards:** the ZB-GW03 and the GW90-TI (no unit has run them),
  the Zigbee Bridge Pro's PSRAM fix, `zrh-lite` on the HMG-01 Plus. Their
  release entries say `hardware_tested: false`; back up the whole flash
  before installing. The SLZB-06 has no release asset.
- **EZSP versions other than 9 and 13** are supported from the SDK
  sources and the simulator; the hub logs that they are not yet verified
  on hardware (#268 marked EZSP 9 verified).
- **`zrh-pr2-matter`** uses Matter test certificates: controllers call it
  uncertified.
- The ESP32-S31 hub is not released.
- The 8 MB Thread BR images have not run on an 8 MB board, and the 4 MB
  quad image has not run with a radio.
- The Linux hub does not update itself or its radio's firmware.

## 0.6.0 (2026-12-05)

The fix for 0.5.0's boot loop of the Dongle Max on SONOFF's EmberZNet NCP,
a host store that keeps its values through flash read errors, less RAM per
device in every image (the lite edition takes 18 / 33 devices instead of
12 / 20), Zigbee device OTA on the 4 MB Thread BR board, network health,
the definitions catalog on demand or downloaded by the hub itself, install
codes and actual routes on the zigbee-rs NCP (with NCP 0.1.8), a setup
access point, and for the lite edition its updater, Improv Serial and its
TI radio flashed from the hub. A board profile for the SONOFF Zigbee Bridge
Pro, untested. API 1.11. An update keeps all data (see Upgrading from 0.5.0
for a Dongle Max in 0.5.0's boot loop and for the lite edition's first USB
install). **Unsigned release** (see Known limitations).

### Highlights

- **The Dongle Max starts on SONOFF's EmberZNet NCP again** (#193): 0.5.0
  restarted at every boot there (a stack overflow in task main). Every
  gateway image now starts the hub on a thread of its own, and CI checks
  each one's stack depth. A Dongle Max caught in the loop needs this
  release's app written over USB once (Upgrading from 0.5.0). The SLZB-06
  build (no release asset) had the same defect by analysis.
- **The host store keeps its values through flash read errors** (#185): a
  compaction checks every value before it writes anything and keeps the
  sector when a read fails, where 0.5.0 could drop a value's only copy;
  the store then reports `error`. An edit of the reporting defaults whose
  write failed is written again until the store takes it.
- **Less RAM per device** (#169, #174–#176, #182): a catalog device takes
  about 1.5 KB less in the engine (4.5 → 3.0 KB with PSRAM; 4.5 → 2.3 KB on
  the lite edition, which also reads a device's interview knowledge from
  its record when it is needed). The lite edition takes 18 devices on
  `zrh-lite` and 33 on `zrh-lite-znp` (12 and 20 in 0.5.0), the no-PSRAM
  profile 24 (16).
- **Zigbee device OTA on the 4 MB Thread BR board** (#173): the web UI or
  Home Assistant streams the image while the device downloads it.
- **Network health** (#168): a Health tab with a score and its reasons,
  each device's link over the last hours, weak links, the NCP's counters
  and energy scans.
- **The definitions catalog on demand, or downloaded by the hub** (#166):
  only the definitions of the hub's devices, or the whole catalog; the
  hubs with TLS download and update it themselves.
- **Install codes and actual routes on the zigbee-rs NCP** (#170, #167),
  with an NCP that offers them (zigbee-rs NCP 0.1.8).
- **Setup without a network** (#171): a hub without a network address
  opens a setup access point to choose a Wi-Fi network or Ethernet only,
  confirmed on the hub itself; Improv Serial on the Dongle Max's and the
  lite edition's console port.
- **The lite edition** (HamGeek HMG-01 Plus) updates through its updater
  (#165), has the fixes of its first field report (#171), and flashes its
  TI radio from the web UI (#179, untested on hardware). A board profile
  for the **SONOFF Zigbee Bridge Pro** (#180, untested).
- **Compatibility and recovery passport** (#181): each release lists per
  image its updater's trust, the radio firmware it needs, the evidence for
  every board and backend, and the ways back.

### New

- **Network health** ([docs/network-health.md](docs/network-health.md),
  API 1.11): a **Health** tab with a score from 100 down and its reasons;
  every device's link over the last hours (24 with PSRAM, 6 without:
  hourly LQI/RSSI minimum, average and maximum, as sparklines), last seen,
  rejoins and their likely cause, its route and route changes a day (from
  the passive map), the hub's requests to it that were not delivered, and
  a **weak link** flag with its reasons, in a table sorted by any column;
  the NCP's counters (TX failures, retries, lost ACKs: the zigbee-rs NCP's
  new `0x0230`, replays) sampled hourly, the coordinator's neighbour,
  child and route tables against their capacities, and the energy scans
  per channel, with an optional light scan (off by default, never during
  a device's OTA transfer or a firmware update). RAM only, nothing over
  the air. `network/health`, `devices/health`, `network/health/set` and
  the event `health` for clients. The 4 MB S3 image leaves out the
  counters, tables, energy scans, light scan and a device's hours (about
  14 KB): its tab has the devices' links and the score from them.
- **Catalog modes: the full catalog or only what the hub's devices need**
  (API 1.11, [docs/device-support.md](docs/device-support.md) 9.6).
  Catalog › Mode: `full` (the whole definitions catalog as a bank, the
  default on the 8 MB S3, the Dongle Max and the Linux hub) or `on demand`
  (only the definitions of the devices present, a few KiB: the default
  without PSRAM, and the only mode on the 4 MB S3 and the lite edition).
  Switching to on demand keeps the definitions the devices use and frees
  the bank; back to full downloads it again. The fetched definitions are a
  cache that drops the oldest unused ones first and never one a device
  uses.
- **The hub downloads the catalog itself** where the image has TLS (the
  8 MB S3, the Dongle Max, the Linux hub except MIPS): a daily check of
  the mirror, the bank in full mode (continued where it stopped, also
  after a power cut; the old bank serves until the new one is checked),
  the definitions a new device needs, and, on demand, the newer releases
  of the definitions the devices use. Only GitHub's and GitHub Pages'
  certificate roots are trusted; every file is checked against the signed
  manifest as an upload is. Without Internet the hub keeps everything it
  has. Catalog › Update now, Space, Downloads; `catalog/update`.
- Hubs without TLS (the 4 MB S3, the lite edition, the SLZB-06) ask for
  what they miss (`catalog/missing`, the event `definition_needed`); the
  Home Assistant integration fetches it in the background (its option,
  on by default) and the web UI as before.
- **Install codes on the zigbee-rs NCP (ZRHP)** (API 1.11,
  [`docs/install-codes.md`](docs/install-codes.md#zrhp-zigbee-rs-ncp)):
  with a zigbee-rs NCP image that has capability bit 27
  (`INSTALL_KEYS`; zigbee-rs NCP 0.1.8), the hubs on the zigbee-rs NCP
  (the Thread BR board, the lite edition, the Dongle Max on its zigbee-rs
  firmware) take install codes as on EmberZNet and Z-Stack radios: Network ›
  *Install code…*, `network/install_code/*`, Zigbee2MQTT's
  `bridge/request/install_code/add`, and joining open to install codes
  only. The hub gives the NCP's trust center the code's derived key
  (`SEC_SET_INSTALL_KEY`), keeps the code and gives it again (with its
  remaining time) after every NCP restart, as the NCP keeps it in RAM,
  and removes it once the device has announced itself. A removal always
  reaches the NCP, also for a code the hub no longer holds (one of an
  earlier hub run), and the hub forgets its copy only once the NCP
  confirmed, so a failed removal can be repeated. Older NCP images
  answer `unsupported` as before (`hub/info` lists no `install_codes`)
  and never get the install-codes-only flag, which they would ignore.
  Tested on the simulated NCP and in the lab (the Linux hub with an
  nRF52840 NCP image that has the command, not yet in an NCP release,
  and a zigbee-rs router built with the public example install code): an
  install-codes-only window refused the router without a code; with its
  code it joined, through a router and directly, under the install-code
  key; the code was used up on its announcement; after an NCP restart
  the hub gave the waiting code and the window's remainder again. Not yet
  tried with a commercial device's printed code. The images on the
  zigbee-rs NCP alone grow by about 20 KB (measured on a host build).
- **Actual routes from the zigbee-rs NCP.** The hub opts in to
  `EVT_ROUTE_RECORD` (`host_caps` bit5) when the NCP advertises it
  (capability bit 26, zigbee-rs NCP 0.1.8): the passive network map then
  shows every hop of a device behind routers, as on EmberZNet and
  Z-Stack, instead of its last hop only
  ([docs/network-map.md](docs/network-map.md#zrhp-the-route-record-event)).
  `network/paths` and `network/health` then no longer note that the NCP
  sends no Route Records: only while its concentrator runs (config
  `0x000D`, read with every session; off on the compact images, where the
  hub leaves it off). Older NCPs are unchanged.
- **Setup without a network.** A hub with no network address 30 s after
  boot (2 min with Wi-Fi credentials stored) opens an open setup access
  point `zrh-<board>-XXXX` with a page at `http://192.168.71.1/`: pick a
  Wi-Fi network, or **Ethernet only**. The access point is open (the
  Wi-Fi password crosses it unencrypted: set up nearby and briefly), so
  the change goes with the page's request and waits up to 2 minutes for
  a confirmation on the hub, which applies exactly it: the button held
  3–10 s (the S3's BOOT button; a short press stays permit join; only a
  change waiting when the hold began counts) or `setup confirm` on the
  USB console. Any other request meanwhile
  (another device or change, or the page's session from another device:
  address and DHCP lease's MAC) voids it for the rest of the 2 minutes,
  visibly on the page. The
  API token never crosses the access point (USB console `token`). Scans
  at most every 30 s, never while the station connects. The web UI and the
  API refuse requests through the access point. It closes a
  minute after the network is up. The lite edition opens it only while
  Ethernet is down, on its Wi-Fi fallback's driver and heap check (soft-AP
  support is back in its sdkconfig: about 44 KB of flash); the SLZB-06's
  Ethernet-only image has none. Console `setup`, `setup confirm`,
  `setup on|off`.
- **Improv Serial** on the gateways' console port (the lite edition, the
  Dongle Max): right after a USB install the web flasher offers *Connect to
  Wi-Fi*. The HMG-01 Plus's web flasher entries install (the full image at
  0x0 with an erase, after the backup the page asks for).
- **The 4 MB Thread BR images get Zigbee device OTA** (the web UI's
  Updates tab, Home Assistant's update entities), for streamed images as
  on the lite edition: the browser tab or Home Assistant holds the file
  and serves it while the device downloads; no image store (that is the
  8 MB layout's second slot). To make room (the server takes about 77 KB)
  they no longer read the JSON device records of 0.4.x (`json-migration`,
  about 60 KB); the 8 MB images, the Dongle Max, the SLZB-06 and Linux
  keep the reader. The 4 MB images grow by 16.9 KB; with the setup access
  point above the quad image is 2 994 448 B (CI; the octal one about
  1.2 KB more): about 20 / 19 KB of their 2 944 KiB slot left.
- **Whole-flash (merged) images** in the web UI's uploads: Settings ›
  Zigbee radio firmware takes a release's `…-merged.bin` apart (the H2's
  app, bootloader and partition table, each as long as its image header
  says; another layout than the H2 NCP's is refused before any upload)
  and Settings › Firmware uploads only its app (a file whose image at 0
  carries an app description is an app, whatever lies at 0x8000). The
  H2's staged set is all or nothing: a refused part, or
  `ncp/update/abort`, drops the whole set. The hub's refusal of
  one (an app larger than its slot, an image without an application
  description) says to choose the release's `…-app.bin` or Install from
  GitHub.
- **Settings › Firmware** is there on every hub: upload a firmware file and
  check for an update where the image updates itself; on the lite
  edition's 0.5.0 interim table it explains that one USB install of
  0.6.0 or later moves the board to the updater layout (after which updates
  come from the web UI or Home Assistant) and that the 896 KiB before the
  app are kept for that updater (`hub/system` `firmware` {`method`:
  `usb`}).
- **Compatibility and recovery passport**: each release attaches
  `compat-passport.json` and puts its table in the release notes, per
  image: its updater and what it trusts (the updaters released so far
  have no release key and install releases unchecked; one installed is
  never updated in the field), the radio firmware and NCP capabilities
  each backend needs, the evidence level of every board and backend
  (built, simulated, field-reported, HIL-qualified, with the release it
  was seen on), and the ways back (online, a local upload, USB). The web
  flasher shows it before an install; `docs/compatibility.md` has the
  same for this tree. With it, the release gates: whether the commit's
  ZRHP version-skew check passed (the hub's host against the previous and
  the current zigbee-rs NCP, `tools/zrhp-skew`) and whether the last
  nightly fuzz run was clean, crashed or did not run.

### Experimental

- **The lite edition updates through its updater** (HamGeek HMG-01 Plus,
  `zrh-lite`, `zrh-lite-znp`; still untested on hardware). The lite images
  install with the safeboot table (`firmware/lite/partitions-safeboot.csv`):
  the S3's updater built for the classic ESP32 in `factory` (LAN8720
  Ethernet with the board profile's pins and the Wi-Fi station), the hub in
  `ota_0`. The web UI's Settings › Hub firmware and Home Assistant's update
  entity install an uploaded app file or the release, as on the S3: the
  hub stores the request and reboots into the updater, the new image runs
  on trial and confirms itself after a minute with Ethernet or Wi-Fi up
  and its app answering, else (within 10 minutes, or after a reset) the
  updater puts the last good release back. Six quick resets or
  a fourth crash in a row boot the updater; console `safeboot`. The S3's
  side of the handoff is now shared (`zrh_espapp::safeboot`), unchanged.
- Lite release assets: per image the full flash image (now the whole 4 MB:
  bootloader with app rollback, table, otadata, the updater, the hub) and
  the app; shared `zrh-lite-<version>-bootloader.bin`, `-partitions.bin`,
  `-otadata.bin` and the updater `zrh-safeboot-<version>-lite.bin`. Install
  over USB as before (backup, erase, the full image); a unit installed with
  0.5.0's interim table moves without losing its settings and data by
  writing, over USB without an erase, the bootloader, table, otadata,
  updater **and the new app** (0.5.0's app left in `ota_0` has no
  `firmware/*` and could not be updated through the updater;
  [docs/hmg01-plus.md](docs/hmg01-plus.md)).
- **The lite edition's hub flashes its TI radio itself** (HMG-01 Plus,
  Zigbee Bridge Pro; untested on hardware): Settings › Zigbee radio
  firmware takes an Intel HEX file or a whole-flash `.bin` and writes it
  through the radio's TI ROM serial bootloader (the cc2538-bsl protocol,
  `hub_core::tibsl`). No USB or Tasmota step is needed to change the
  radio's firmware any more.
  - Before anything is written, the hub refuses an image whose CCFG would
    lock it out: the bootloader or its backdoor disabled, or another pin
    or level than the board's (HMG-01 Plus DIO_15 low, Bridge Pro DIO_8
    low), an invalid image flag, or protected sectors. It also checks the
    vector table and that the image is as large as the radio's flash.
  - The network is backed up and kept first. The CCFG's sector is erased
    first (the ROM then writes TI's default CCFG, which starts the
    bootloader at every reset) and written last. The chip's CRC32 is
    compared with the image's, and the kept network goes back onto the
    new firmware after the restart.
  - The file streams from the browser onto the radio in 4 KiB pieces: a
    classic ESP32 without PSRAM holds a piece and the last sector, never
    the image. A stream cut short (a NACK, a CRC that differs, the page
    closed, a power cut) leaves the radio in its ROM bootloader. Upload
    the image again.
  - API 1.11, additive: `ncp/update/status` `mode: "stream"` and
    `backdoor`; `ncp/update/begin` with `head`, `ccfg` and `sha256` or
    `crc32`; then `chunk` and `end`. The console's `ncp update` shows the
    last update. The web UI's code for it is a module loaded on use
    (the images with this update only: not the Dongle Max's or the
    SLZB-06's). The web UI's total budget goes from 68 to 72 KiB.
  - The hub does not ship TI firmware: get the file from its source
    (Koenkk's Z-Stack builds; Tasmota's for the Bridge Pro).
    [docs/lite-edition.md](docs/lite-edition.md#radio-firmware).
- **SONOFF Zigbee Bridge Pro (untested board profile)**: `zrh-zbbp`, the
  lite edition's ZNP image built with PSRAM support, for the ZBBridge-P.
  The board has an ESP32-D0WD-V3, 2 MB of PSRAM on GPIO18/GPIO5, 4 MB of
  flash, Wi-Fi only, and a CC2652P1F radio on GPIO19/23 (reset GPIO15,
  bootloader GPIO22 → DIO_8). The pins are those of Tasmota's template and
  radio flasher.
  - It uses the PSRAM profile (no device cap) and the lite safeboot table,
    with its own bootloader (chip revision 3) and its own Wi-Fi-only
    updater (`zrh-safeboot-<version>-zbbp.bin`).
  - The release lists it with manual steps: there is no USB bridge on the
    board, so it is installed with an adapter on header J3.
  - The radio needs a Z-Stack 3.x.0 coordinator such as Tasmota's
    `SonoffZBPro_coord_20240710.hex`, flashed from the hub's web UI (the entry
    above) or through Tasmota.
  - The ZNP backend refuses a Z-Stack that reports no build revision (none,
    or 0), naming the fix. Before, it ran with the old builds' warning.
    SONOFF's own radio firmware on the Bridge Pro reports MT 2.7.11 with
    revision 0.
  - One image for both lite boards would not work: the PSRAM's pins are
    fixed in the build and are the HMG-01 Plus's Ethernet pins. Board
    profiles now name a buzzer (held silent) and a PSRAM chip's own pins
    (reserved).
  - [docs/zbbridge-pro.md](docs/zbbridge-pro.md).
- [docs/hmg01-plus.md](docs/hmg01-plus.md): what a first unit showed under
  its stock firmware (XZG with the UZG-01 preset, Ethernet working; Koenkk's
  Z-Stack 20240710 on the radio, so `zrh-lite-znp` needs no radio flash;
  XZG's partition table; no oscillator on the LAN8720A; esptool's
  auto-reset works; VDD_SDIO from the GPIO12 strap) and the questions for
  the first run of the hub.

### Changes

- **Less RAM per device without PSRAM: a device's interview knowledge is
  read from its stored record when needed** (lite edition, SLZB-06;
  [docs/no-psram.md](docs/no-psram.md#cold-device-data)). The
  fingerprint, descriptors, Basic and other attribute values and
  configure results of all but the 2 (lite) or 4 most recently used
  devices leave RAM once their record holds them and come back with one
  flash read when the interview, configure, a re-resolution or the device
  page need them; frames, entity states, the WebSocket snapshot and the
  registry's sweep read none. 32-bit, per device: 3.7 → 2.8 KB (generic)
  and 4.5 → 3.7 KB (catalog devices) in the engine (the lite edition's
  device limits with the next entry's work: below).
  Only the images without PSRAM carry it (cargo feature `cold-data`,
  ~18 KB of code); the images with PSRAM and the Linux hub keep every
  device's knowledge in RAM without that code. A record that
  cannot be read leaves the device working; it is interviewed again
  (warning `record_unreadable`). Records and API answers are unchanged;
  `hub/system` `app.knowledge` (API 1.11).
- **Less RAM per device in every image.** Devices of a model share one
  resolution and one dispatch table; entity definitions are compact
  (208 B instead of 456 on a 32-bit hub; a value's transforms and limits
  are allocated only when it has any); an entity state takes 32 B
  instead of 48, its times inline to the millisecond however long its
  value stays the same; a device's configure state, availability check
  and sleepy queue are allocated only while it has any, and its ID is no
  longer copied as a map key or into the short-address index (the
  device's fixed part: 296 B instead of 592); interned texts are one
  pointer; the store's index entries are lighter (~110 B per device
  instead of ~145). Without PSRAM all devices' diagnostics frames share
  a budget (3 KiB, the lite edition 2 KiB): each device still keeps up
  to 8, and beyond the budget the device holding the most loses its
  oldest. 32-bit, per device in the engine: 2.8 → 1.9 KB (generic) and
  3.7 → 2.3 KB (catalog devices) on the lite edition, 3.7 → 2.7 KB and
  4.5 → 3.0 KB without `cold-data` (as the images with PSRAM, 8 frames).
  With the store index, the passive map and the link history a catalog
  device takes ~2.6 KB on the lite edition: it takes **18 devices on
  `zrh-lite` and 33 on `zrh-lite-znp`** (12 and 20 in 0.5.0; generic
  devices would fit 22 and 40), the no-PSRAM profile (SLZB-06) 24 (16). The lite
  edition's passive map and link history follow each image's limit (26,
  41). API answers, events and records are unchanged.
- **zigbee-rs self-descriptions hold less RAM.** A device's schema
  (cluster 0xFC6B) is read into one buffer of the size its header
  declares, checked first (at most 12 KiB in 256 chunks); a chunk is kept
  only if it is the next one and as long as the header says. The buffer
  is decoded in place (it was copied twice: up to 3× the schema before
  decoding) and freed, also when the read fails or times out (the device
  stays on the generic and catalog layers). A decoded schema is kept only
  while a device announces it: replaced by a firmware update or with its
  devices removed it is freed (old versions were kept until a restart);
  devices announcing the same schema, also restored at boot, share one.
- Without PSRAM a device added while joining is open with less internal
  RAM free than `join_min_free` closes joining, as opening it would have
  been refused, with the event `join_closed` (topic `network`, `reason`
  `low_memory`; API 1.11). The guard was checked only when joining
  opened. Devices restored at boot or imported are bounded by the device
  limit.
- **Clients' requests and the Linux daemon's queues are bounded in
  bytes.** A client that sends requests faster than the hub handles them
  no longer grows the hub's memory: room for a request is reserved before
  it is read (per client and for all clients, by the board's memory
  profile; docs/device-support.md 14.1 "Flow control"). The ESP hubs close
  such a client (1013 `too many requests waiting`) before its frame takes
  any memory, and a binary or fragmented message (1003) instead of reading
  it; the Linux daemon reads the next request once there is room. On
  Linux a client that stops reading is closed (1013 `too far behind`)
  once 16 MiB wait for it, and snapshots go in fragments as on the ESP
  hubs. Connections, disconnections and the radio's events never wait
  behind requests. A connection holds at most 8 subscriptions
  (`no_space`). API 1.11, additive: `hub/system` `app.inbound`.
- **Requests are routed by their parsed `type`, read once.** The hub
  picked some request families out of the frame's text (groups, scenes
  and bindings, network and hub maintenance, automations, OTA, the
  optional services): an escaped `type` (`"groups\/list"`) missed them,
  and a frame was parsed again by each. Now every request of an
  authenticated session is parsed once and goes where its top-level
  `type` says; a method name inside a value routes nothing, and errors
  keep the request's `id`. Bulk uploads keep their base64 in the frame.
  docs/device-support.md 14.1.
- **Catalog reads hold what they read.** The active bank, the installed
  manifest, the fetched definitions and the web tools are read in place
  from `hubdata` through views that keep their region from being written
  or erased until the last reader is done (a lookup across a bank update
  finishes on the bank it started with). On the Linux hub and `hubctl`,
  writes to `catalog.bin` no longer touch memory a reader holds. An
  upload into an area still being read answers `busy` (nothing is
  written).
- **Smaller 4 MB images: no full-catalog code where there are no bank
  slots.** The 4 MB S3, lite and Zigbee Bridge Pro images keep their
  catalog on demand (their 256 KiB `hubdata` has no bank slots and no
  web tools area) and no longer carry the code for banks (upload,
  download, check, activation, the switch to on demand) or for
  installing and serving the web tools. The signed manifest, the
  shards, the fetched and user definitions work as before. The images
  with bank slots (8 MB S3, Dongle Max, SLZB-06, Linux) keep the full
  catalog. The Dongle Max's web UI no longer carries the TI radio
  update module (its radio is an MG24). API 1.11: on a hub without
  bank slots, `catalog/mode/set` `full` and an upload of a bank or
  web tools answer `unsupported` (before: `invalid_value` or
  `no_space`).
- **WPA3 without SAE-PK and OWE; no core dump writer in the 4 MB S3
  images.** The station's WPA3 is SAE (with H2E) on every image that has
  WPA3 (the S3 hub, the Dongle Max, the SLZB-06): a network with SAE-PK
  passwords still joins with SAE but its access point's key is no longer
  checked, and an OWE-only (Enhanced Open) network is not joined (an OWE
  transition network through its open SSID). WPA2 and WPA2/WPA3 networks
  join as before. The 4 MB S3 images, whose table has no `coredump`
  partition, are built without the core dump writer
  (`firmware/hub/sdkconfig.4mb`): crash reports keep the reason, the
  backtrace and the log before the crash, `hub/crash` says
  `coredump_kept: false` as before. Their build marker now says
  `coredump=none` (`flash` on 8 MB), checked by the release workflow
  against the board's table. App images (CI, against the previous
  build): S3 4 MB −38 368 B (quad; 76 672 B left in its 2 944 KiB slot:
  SAE-PK and OWE took RSA, ECDSA and key parsing along), S3 8 MB and
  devtools −6.5 KB, Dongle Max −6.6 KB, SLZB-06 −6.5 KB; the lite images
  and the updaters unchanged.
- **Smaller images: ESP-IDF features nothing uses are left out** (an audit
  of every image's sdkconfig; no feature lost). Every hub image and both
  updaters: no directories, termios or `/dev/null` in the VFS (no file
  system is mounted; the consoles, Improv and the radio links use their
  drivers), log levels fixed at build time (nothing changes them per tag),
  no events posted from interrupts, no esp_netif traffic events, mbedTLS
  without GCM's software fallback for non-AES ciphers and without keeping
  the server's certificate after the handshake, the S3 TLS client without
  the Digital Signature peripheral (no client certificate). Images with
  the setup access point: no WPA3 for the soft-AP (the access point is
  open; the station keeps WPA2 and WPA3). The SLZB-06's image also drops
  Wi-Fi Enterprise (802.1X; the hub joins with a passphrase), which had
  linked a TLS server, and takes the Dongle Max's trimmed mbedTLS
  settings, now shared by the gateway images. App images (CI, against
  the previous build): S3 4 MB −13 792 B (quad; 38 304 B left in its
  2 944 KiB slot), 8 MB and devtools −19.2 KB, the updater −11 200 B (S3;
  40 336 B left) and −13 968 B (classic ESP32), Dongle Max −15.8 KB,
  SLZB-06 −33.2 KB, lite and lite-znp −10.4 KB. Static internal
  RAM in each: DRAM 270–490 B and IRAM 296–1 100 B less. tbr-bridge is
  unchanged.
- **The Zigbee OTA server writes its JSON as text** (images with OTA: the
  8 MB S3, the Dongle Max, the SLZB-06, the lite edition): the `ota/*`
  results (`ota/status`, `ota/settings/set`, `ota/stream/offer`, the image
  store's requests), the `ota` snapshot, the `ota_images` event and the
  stored settings and device states are no longer built as
  `serde_json::Value` trees. The same fields, values, nulls and key order
  (sorted, as the `Value`s had them); a result too large for the free
  heap answers `no_space` instead of stopping the hub. Two differences a
  client may see, neither in a value: successful `ota/*` results other
  than `ota/block_data`'s start `{"id":…,"type":"result",…}` as the lists'
  already did (`ota/block_data`'s, answered from the frame's text, and
  every error answer still start `{"type":"result","id":…}`), and `ota/upload/commit` returns the image
  with the keys in the order of its `ota/images/list` entry.
- **Web UI shows only what the hub has.** The MQTT card only with the MQTT
  bridge (not in the lite edition), the Green Power tab only on the
  zigbee-rs NCP (EZSP and ZNP refuse `gp/*`), the beacon scan only where the
  NCP has one (not Z-Stack's ZNP), the firmware upload only with
  `firmware/*`; new maintenance features `active_scan` and `green_power`
  (API 1.11), and a `hub_updated` with a new list gates the page again.
  **Converters** is gone: one **Catalog** tab, with the user-definition
  editor in it as **Device definitions**. Fewer other products' names in
  the page's text (kept where the feature is about them: the migration,
  the MQTT bridge's topics, the pictures' site).
- The Network card names the NCP's protocol by its backend (`network/info`
  `ncp.backend`, API 1.11): `ZRHP 2.7`, `EZSP 13`, none for Z-Stack (its MT
  version is in its firmware text), no longer "ZRHP" on every radio.
- Less memory in two places: the host store checks that a sector's end
  is erased in 256 B pieces (it read the rest of the sector at once, up
  to ~4 KiB, for each open sector at boot and each compaction), and the
  Linux hub grows a new or short catalog file from the buffer that holds
  it instead of a second one of up to 1 MiB.

### Fixes

- **The Dongle Max no longer boot-loops on SONOFF's EmberZNet NCP**
  (0.5.0, "A stack overflow in task main has been detected" right after
  `catalog: files … mapped`). Every gateway image started the hub on the
  ESP-IDF main task, whose stack is 8 KiB. On the EZSP backend the start
  of the coordinator (its worker built and boxed, the ASH/EZSP host) came
  on top of the start-up's own frames: about 9 KB, every boot on a stock
  MG24, with or without a claimed `files` region. The lab unit ran the
  zigbee-rs NCP (ZRHP), whose start fits, so 0.5.0's HIL never took that
  path; 0.4.0 had about 3 KB less on it.
  - The hub now starts on a thread of its own with a 12 KiB stack (internal
    RAM, freed once the start is done; core 0 and the main task's priority,
    as before), on every gateway image (Dongle Max, SLZB-06, lite edition,
    Zigbee Bridge Pro) and backend. The main task keeps its 8 KiB for the
    console. The boot log says how much of each stack the start-up used
    (`hub: started on its own thread, … B of its 12288 B stack used`,
    `main task: … B of its 8192 B stack used by the start-up`), with a
    warning when little is left.
  - CI checks each gateway image's worst static stack depth from the ELF
    (`tools/stack-check.py`, `tools/check-gateway-stacks.sh`): the main
    task, and the start thread with the backends' coordinator start.
  - A Dongle Max in this boot loop: write the fixed image over USB
    ([docs/dongle-max.md](docs/dongle-max.md#050-on-sonoffs-emberznet-ncp-boot-loop-stack-overflow-in-task-main)).
- **The host store no longer drops a good value after a failed read.**
  A read error while a compaction copied a value dropped the value and
  gave its sector back: its only copy was lost.
  - The compaction now reads and checks every value before it writes
    anything. A read error is read again three times; one that lasts
    stops the compaction with nothing written and the sector kept. It is
    tried again as records are written; refused writes try it again
    only now and then.
  - Meanwhile the journal keeps its reserve for that compaction: values
    that would take it are refused as `storage full`. A device refused
    then gets `not_saved`.
  - The store's state is `error`, with a `store` event and the error
    (API 1.11).
  - Frame counters, the network and deletes are still written. Each one
    that goes into the room kept for compacting tries the compaction
    again first. If a value is still unreadable and the room left, less
    that record, would no longer take the oldest sector's copies, the
    value is dropped and the compactions go on. A value that may be
    refused never counts there: it is refused, and no value is dropped
    to admit it.
  - One case still stops the compactions: a sector whose record
    *headers* cannot be read. The next open fails on it too, as before.
    On the Linux daemon this is most likely an SD card or eMMC with bad
    blocks.
  - A value whose bytes do not match its hash on two reads, or whose
    parts do not add up, is dropped as damaged.
  - A record other than a value that cannot be read is written again
    from RAM.
  - `hub/system` `store` now has `quarantined`, `compactions_deferred`,
    `compaction_error` and, as counters since the start,
    `programmed_bytes`, `copied_bytes` and `erased_sectors`, the store's
    wear (API 1.11, additive).
- **An edit of the reporting defaults is not lost when its write fails.**
  The registry marked the defaults stored before the write. A write that
  failed was never tried again, and the edit was gone after the next
  restart. The write is now tried again until the store takes it: after
  2 s, then twice as long each time up to 5 min, and at once before a
  reboot. `hub/system` `app.registry_pending` counts the registry
  records whose write or delete waits for another try (API 1.11). Last
  values whose write failed are written with the next save, not dropped.
- **Dongle Max: jobs are admitted by the RAM a thread stack can use.**
  The classic ESP32's internal RAM in all includes IRAM that only 32-bit
  accesses reach. No thread stack, FreeRTOS object or C buffer can use
  it. The gateway gave that figure to the checks that start a
  maintenance job's thread and pause Zigbee OTA streams: a job could
  start with too little byte-accessible RAM left. They now use the
  byte-accessible part (`hub/system` `heap.dram`); `heap.free` stays as
  it was, for diagnostics. A staged import is admitted by the heap its
  data come from (PSRAM included). The `busy` answer gives the free bytes
  and the largest block. API 1.11, additive: `heap.psram_fallback`
  {`count`, `bytes`}, the Rust allocations PSRAM could not take, counted
  without a log line.
- **ZRHP: a frame sent without an APS ACK ends `Sent`, as on EZSP and ZNP.**
  The ZRHP backend reported every successful confirm as delivered, also
  for unicasts without an APS ACK, broadcasts and groupcasts, which the
  NCP confirms after the transmission only. Now only a confirm with the
  APS ACK received (flags bit0) is `Delivered`; the others are `Sent`.
  `hub/system`'s `aps.delivered` counts acknowledged unicasts on every
  backend; nothing else changes for devices or Home Assistant.
- **MQTT `bridge/devices` with a real ceiling.** Over its limit (16 KB
  without PSRAM, 256 KB with) the list is built without the exposes
  rather than built with them and emptied, at most the limit or 1 KiB a
  device; larger still, it is not published and the retained list stays
  (it was published at any size, or as `[]` when memory ran out). The
  list's size is counted first and the payload written into one buffer
  of exactly that size, without a copy of each device's JSON. Host
  measurement, 40 devices: the publication's peak 67 → 26 KB for the
  23 KB list without exposes, 165 → 65 KB for the 57 KB list with them.
- `hub/system` `store.state` stays `almost_full` until the fill is below
  75 %, as the `store` events say: a client that connects sees the state
  the others were told.
- Lite edition boot log (from the first HMG-01 Plus run, `zrh-lite-znp`
  0.5.0): no pull-up asked for on input-only pads (the radio's RX on
  GPIO36), no Ethernet stop before its first start (the netif attached
  without esp-idf-svc's stop), and no OTA calls on a table without
  `otadata` (`not found otadata`).

### Upgrading from 0.5.0

- **Data:** an update keeps the network, the devices and the settings. The
  Thread BR board and the lite edition on its safeboot table update
  through their updater (Settings › Hub firmware, Home Assistant's update
  entity), the Dongle Max through its self-update (Settings › Firmware,
  Home Assistant), the Linux hub through its package, image or add-on.
- **A Dongle Max in 0.5.0's boot loop** (SONOFF's EmberZNet NCP; `A stack
  overflow in task main has been detected` at every boot) cannot be
  updated from its web UI or Home Assistant: after a backup of the whole
  flash, write this release's `zrh-donglem-0.6.0-app.bin` over USB into
  the slot that boots, without an erase
  ([docs/dongle-max.md](docs/dongle-max.md#050-on-sonoffs-emberznet-ncp-boot-loop-stack-overflow-in-task-main)).
  It then boots with its claim, its data and its API token. A Dongle Max on
  the zigbee-rs NCP was not affected and updates as usual.
- **A lite edition unit installed with 0.5.0** (its interim table, without
  the updater): one USB install without an erase moves it to the safeboot
  table and keeps its settings and data (the lite release assets under
  Experimental, [docs/hmg01-plus.md](docs/hmg01-plus.md)); later updates
  go through the updater.
- **A 4 MB S3 still on the 0.4.x partition table** (1 MiB
  `hubdata` with 2 × 256 KiB bank slots, a 0.5.x 4 MB app written over
  it): such a hub may run its devices from an installed bank. The new
  4 MB image ignores the bank (it stays in flash, unused), so those
  devices resolve generic until their definitions are fetched again.
  Before updating, run `catalog/mode/set` `on_demand` on the current
  firmware (Catalog › Mode › on demand): it copies the definitions the
  devices use from the bank into the local area, and they keep working
  after the update. Otherwise expect generic devices until the shards
  are fetched: Home Assistant fetches them on its own (`missing`); in
  the web UI use Catalog › Fetch missing definitions from a browser with
  Internet access (these images have no TLS). Boards on the 0.5.0
  safeboot table have no bank slots and are not affected.
- **Upgrading a 4 MB board from 0.4.x** is the erase install as for 0.5.0
  (back the network up, install, restore): no 0.4.x record survives it.
  **To keep a 0.4.x board's devices with `tools/flow/s3_relayout.py`,
  start 0.5.0's app first**: it stores 0.4.x's device records compact at
  its first registry sweep, 30 s after the start with the network up.
  Later 4 MB images keep a record still in JSON as it is, never
  overwritten, and list it in `hub/system` (`app.registry_unreadable_keys`,
  saying why) until the device is paired again. Only device records need
  this: last values, kept backups and every other record of 0.4.x are read
  by every image.
- **The updater** (`zrh-safeboot`) is 0.1.1: it adds the lite edition
  and ZBBridge-P boards, takes its TLS roots from the hub's shared list,
  and leaves out unused ESP-IDF features. An updater is never updated in
  the field: a board keeps the updater it was installed with (0.1.0 on a
  Thread BR board from 0.5.0), which installs 0.6.0 as before; a USB
  install writes 0.1.1.
- **zigbee-rs NCP 0.1.8** (released separately, after this hub release)
  is recommended on the zigbee-rs NCP: the hub takes its Route Records for
  the actual routes (capability bit 26, while its concentrator runs) and
  gives it install codes (bit 27) when it offers them. 0.1.7 keeps working
  without them: the map shows a device's last hop, and install codes
  answer `unsupported`. The compact CC2652P7 images leave the concentrator
  off and send no Route Records. Update the NCP as before (Settings ›
  Zigbee radio firmware).
- **Home Assistant:** integration 0.11.0
  ([faronov/ha-zigbee-rs-hub](https://github.com/faronov/ha-zigbee-rs-hub);
  released after this hub release) is recommended: the network health
  score and weak-link sensors, the catalog left to the hubs that download
  it themselves (and fetched in the background for the others, stale
  definitions too), and a repair issue when the store's compactions are
  stuck. 0.10.0 keeps working without them.
- **API clients:** API 1.11 adds fields and requests. What a client may
  see change: on a hub without bank slots `catalog/mode/set` `full` and a
  bank or web tools upload answer `unsupported` (before: `invalid_value`
  or `no_space`); the ESP hubs close a client with too many requests
  waiting (1013) or a binary or fragmented message (1003), the Linux hub
  one that stopped reading (1013), and a connection holds at most 8
  subscriptions (`no_space`); on ZRHP a frame confirmed without an APS ACK
  ends `Sent`, not `Delivered`; successful `ota/*` results other than
  `ota/block_data`'s put `id` before `type`; a request is routed by its
  parsed `type`, so an escaped `type` works.

### Tested on hardware

HIL on main 64f54698 (this release's code before the version bump, so the
images reported 0.5.0; the CI images), both radios on zigbee-rs NCP 0.1.7:

- **Thread BR board** (lab S3, 4 MB octal image, safeboot layout) **with
  the H2:**
  - updated from an earlier development build through its updater (an
    upload: 62.5 s; the hub back 8 s later, its trial confirmed after a
    minute);
  - the network and its devices kept (the same network parameters and
    key); a sleepy remote kept reporting, and frames to it were delivered
    after the update;
  - the host store `ok` (9 % used; nothing quarantined, no compaction
    deferred or failed, no registry write waiting);
  - heap minimum free about 113 KB, no PSRAM fallback;
  - a 63-minute soak: no restart, no crash record; two frames to the
    sleepy remote at the boot stayed unconfirmed (ACK timeout), as on
    0.4.4;
  - the web UI and the WebSocket API answered.
- **SONOFF Dongle Max** with the zigbee-rs NCP on its MG24:
  - updated from the 0.5.0 release by its self-update (`firmware/*`: 93 s,
    one restart);
  - the boot log says `hub: started on its own thread, 6396 B of its
    12288 B stack used` and `main task: 3020 B of its 8192 B stack used by
    the start-up`; no stack overflow, no panic;
  - the network and its device kept, the frame counter only went up; a
    sleepy sensor answered a Basic read 3.2 s after the update and again
    after the soak;
  - the host store `ok` (2 % used; nothing quarantined, no compaction
    deferred or failed, no registry write waiting);
  - byte-accessible internal RAM (`heap.dram`) after the soak: 75.6 KB
    free, minimum 50.7 KB, largest block 38 KiB; no PSRAM fallback;
  - a 77-minute soak: no restart, no new crash record, no reset by the
    NCP health watchdog, no NCP restart;
  - the web UI and the WebSocket API answered.
- **Not run:** the Dongle Max on SONOFF's EmberZNet NCP, the path #193
  fixes (the lab unit runs the zigbee-rs NCP): that fix rests on CI's
  stack check of every gateway image and on the field report of the 0.5.0
  boot loop. Home Assistant (not checked in this run), MQTT (off on both
  hubs), the Dongle Max's Ethernet, the 8 MB images, the lite edition and
  the Zigbee Bridge Pro (no unit in the lab).

### Known limitations

- **Unsigned release**, as 0.5.0: no `release-manifest.json.sig` (the
  manifest says `"signature": "unsigned"`), and the updaters have no key,
  so the boards with an updater (the Thread BR board, the lite edition,
  the Zigbee Bridge Pro) install releases `unchecked` (size, SHA-256,
  chip, firmware and the board's build are still checked). The updater is
  never updated in the field: a unit stays `unchecked` until its updater
  is reflashed over USB from a release with the key
  ([keys/README.md](keys/README.md)). Release signing follows in a later
  release.
- The fix for the Dongle Max on SONOFF's EmberZNet NCP has not run in the
  lab (see Tested on hardware).
- **The Dongle Max's largest free block of byte-accessible RAM** after the
  hub's start is about 38 KiB (about 76 KiB after 0.5.0's start): the
  start thread's 12 KiB stack, freed once the start is done, leaves a gap
  among allocations that stay. A maintenance job's thread needs a 12 KiB
  block (and 28 KiB free), so jobs still start; `hub/system` `heap.dram` shows the figures.
- **Untested boards and paths:** the SONOFF Zigbee Bridge Pro
  (`zrh-zbbp`: no unit has run it; listed with manual steps). `zrh-lite`
  on the HMG-01 Plus and the zigbee-rs CC2652P7 NCP have not run on
  hardware; `zrh-lite-znp` was field-reported on 0.5.0 (boot, the ZNP
  session, Ethernet, a paired device), but Wi-Fi, the setup access point
  and the updater have not run on a lite board, nor the TI radio flash
  from the hub. Install the lite images over USB as
  [docs/hmg01-plus.md](docs/hmg01-plus.md) describes, after a backup of
  the whole flash. The SLZB-06 is an untested board profile built in CI
  only: no release asset.
- The 8 MB images have not run on an 8 MB board, and the 4 MB quad image
  has not run with a radio.
- **On the zigbee-rs NCP, install codes and Route Records need NCP 0.1.8**
  (capability bits 27 and 26), not released with this hub release; 0.1.7
  answers `unsupported` to install codes and sends no Route Records.
  Install codes on ZRHP have not yet been tried with a commercial
  device's printed code.
- The Linux hub does not update itself or its radio's firmware (the
  package, the image or the add-on update it).

## 0.5.0 (2026-12-03)

The Thread BR board's own updater (the safeboot layout: **one erase
install** on the S3, then updates that keep everything), the hub on Linux
(static binaries, a container image, a Home Assistant add-on), the TI
Z-Stack (ZNP) backend and radios over TCP, install codes, crash reports,
the passive network map, the NCP health watchdog, compact device records
and a journal that no longer fills up. The Dongle Max updates itself and
keeps all data (its device records are converted once). The lite edition
for the HamGeek HMG-01 Plus, untested on hardware. **Unsigned release**
(see Known limitations).

### Highlights

- **The Thread BR board updates itself: the safeboot layout**
  ([docs/safeboot.md](docs/safeboot.md)). The S3's flash gets a small
  updater (`zrh-safeboot`, 815 KB) in `factory` next to the hub's one app
  slot, as Tasmota does: Settings › Hub firmware › Update (a file) or
  Check online › Install, Home Assistant's update entity, or
  `firmware/safeboot` from any client reboot the hub into the updater,
  which takes the image on the hub's address (`POST /upload` with the API
  token) or downloads the release from GitHub itself, checks it
  (chip, firmware, flash size, the board's PSRAM build, size and SHA-256;
  the release manifest's Ed25519 signature once releases are signed) and
  boots it on trial. The
  new image confirms itself after a minute with its API reachable; one
  that never does brings back the updater, which reinstalls the last good
  release. The updater never touches the network, the devices or the
  settings (it reads Wi-Fi and the token from NVS); a power cut at any
  point ends in the old hub, the updater or the new hub. Six quick resets
  in a row or a crash loop also start it; the web UI follows it and comes
  back by itself. The 4 MB board (N4R8, N4R2: the board people have) gets
  it too: its image drops what does not fit (no core dump partition: a
  crash report keeps the backtrace and the log; no TLS in the hub: the
  web UI and Home Assistant check the releases, the updater downloads
  them; the definitions catalog on demand only; MQTT without TLS,
  `mqtt-lite`; Rust logs up to Warn, `log-warn`; the journal 128 KiB,
  about 100 devices). Sizes: the 4 MB hub 2 909 008 B of its 2 944 KiB
  slot (103 KiB free), the 8 MB hub in a
  4 MiB slot. **Installing 0.5.0 on an S3 needs the web flasher's erase
  install once** (see Upgrading).
- **The hub on Linux** (`zigbee-rs-hub`, [docs/linux.md](docs/linux.md);
  its first release is hub 0.5.0): the same hub (device engine, web UI,
  the WebSocket API of the Home Assistant integration, MQTT bridge,
  automations, catalog, backups, Zigbee device OTA, crash reports) as a
  daemon, with the radio on a serial port (`/dev/serial/by-id/…`, baud,
  RTS/CTS or XON/XOFF, a DTR/RTS reset for the SONOFF ZBDongle-E/-P) or a
  remote radio over TCP (`tcp://host:6638`: SLZB-06M/-06MG24, XZG, ESPHome
  bridges; the ESP hubs' remote radio, `hub-link`, with its reconnects,
  keepalive and busy-bridge warning; a `.local` name by multicast DNS), on
  the EmberZNet (EZSP), the zigbee-rs (ZRHP) or the TI Z-Stack (ZNP,
  experimental: a SONOFF ZBDongle-P on USB, an SLZB-06/-06P7 or UZG-01 with
  Z-Stack over TCP) backend, or `auto`: the radio is asked (EmberZNet,
  zigbee-rs, then Z-Stack; nothing written, no reset); `--probe` prints
  what the radio runs as JSON (backend, firmware, Z-Stack's `SYS_VERSION`,
  IEEE) and exits, as `hubctl probe` does. A serial radio unplugged is opened
  again when it is back, and the daemon exits (status 1, for its service
  manager) when it stays lost for 60 s. A Rust panic leaves a crash record
  for the next start (`hub/crash`; no core dumps; without the API token
  and anything token-like). WebSocket sessions must authenticate within
  10 s and send messages of at most 64 KiB; the ingress proxy has
  connections of its own; a generated API token is printed on stderr, not
  kept in `hub/logs`. Static binaries for
  x86_64, aarch64 and armv7, best effort for mips and mipsel (OpenWrt),
  with a systemd unit, a container image `ghcr.io/faronov/zigbee-rs-hub`
  (amd64, arm64, arm/v7; runs as an unprivileged user with `--user`), and
  a Home Assistant add-on
  ([faronov/ha-addons](https://github.com/faronov/ha-addons)) with the
  web UI in the sidebar (ingress) and discovery (once the radio is up).
  Configured by a TOML
  file, `ZRH_*` variables or options; data in `/var/lib/zigbee-rs-hub`
  (`/data` in the image) with the ESP hubs' store semantics. Not on
  Linux: the hub's self-update (the package, image or add-on updates it),
  NCP firmware updates, setting the radio through the API, and the ESP
  boards' Wi-Fi, boot modes and PTA.
- **Web UI behind a path** (Home Assistant ingress): the page loads its
  tabs and opens the API relative to its own address, and connects
  without a stored token where the hub authenticates the session itself.

### New

- **Install codes** (API 1.10, [`docs/install-codes.md`](docs/install-codes.md)):
  devices that join only with their install code's key (Bosch,
  Schneider/Wiser, Danfoss, Legrand, Ubisys …) pair on the EmberZNet
  (EZSP) and Z-Stack (ZNP) backends. Network › *Install code…* takes the
  code or the text of its QR code (CSA `Z:…$I:…`, Aqara, Hue, Bosch,
  `<ieee>,<code>`), checks its CRC, derives the link key (AES-MMO) and
  opens joining; a camera reads the QR code where the browser has
  `BarcodeDetector`. Joining can be opened to devices with an install
  code only. API: `network/install_code/add`, `/remove`, `/list`,
  `network/permit_join` `install_code_only`; MQTT: Zigbee2MQTT's
  `bridge/request/install_code/add` (answered with the device, never the
  code). A code is used up by its device's announcement, not by the
  trust center's admission (a failed join tries again with it). Not on the
  zigbee-rs NCP (ZRHP) yet. The parser has a fuzz target (`fuzz/`,
  `install_code`).
- **Crash reports** (API 1.7, [`docs/crash-reports.md`](docs/crash-reports.md)).
  A crash leaves a report that names the firmware that crashed (version,
  commit, `-dirty` for a modified tree, ELF SHA-256, release build or not:
  a report survives a reflash, and until now a later build showed an
  older build's crash as its own), when (the crashed
  boot's ID, uptime and time), why (panic, watchdog; the exception, abort
  or assert text; the Rust panic message, now with its thread, which the
  hub showed only at the boot right after), where (task, registers and a
  backtrace of up to 16 frames), the failed allocations and the last log
  lines before the crash (kept across the reset in RTC memory). The hub
  keeps the last three until they are cleared (as the JSON it serves:
  replies are written around the stored text, `no_space` rather than an
  abort when memory is short); Settings › Diagnostics › Crashes shows them
  with **Copy report** (Markdown with the decode commands, written by the
  page) and, on the Thread BR board's S3, **Download coredump** (the
  core dump in flash was readable only from a flash backup, and nothing
  said which crash wrote it). Every release now has
  `zigbee-rs-hub-<version>-elf.tar.zst` with the images' ELFs to decode
  them. Home Assistant (integration 0.10.0) raises a repair issue per
  crash. API: `hub/crash`, `hub/crash/coredump`, `hub/crash/ack`,
  `hub/crash/clear`, the event `crash_updated`, `crash` in `hub/system`
  also on the Dongle Max.
- **Only real crashes count as crashes.** `hub/system` `crash.reset` tells
  a panic or watchdog crash from an external reset (EN, JTAG, a flash
  tool), a brownout or a software restart; a watchdog reset the panic
  handler never saw (a debugger's) no longer counts toward the S3's crash
  streak (safe mode) or the Dongle Max's ZRHP crash guard.
- Rust threads have their names as FreeRTOS tasks (`zrhp-link`,
  `hub-app`, `hub-mqtt`, …) instead of `pthread` for all of them: in crash
  reports, core dumps and `hub cpu`.

- **NCP health watchdog** (S3 with the H2, Dongle Max on ZRHP and on
  EmberZNet): an NCP whose link still answers but whose Zigbee stack is
  stuck is reset. Since 0.4.2 the Dongle Max keeps a running zigbee-rs NCP
  at the hub's start (for its boot log), and the S3 resets only an H2 that
  does not answer at all, so such an NCP stayed stuck until a power cycle.
  The hub now watches objective signals: 5 requests in a row the NCP did
  not answer (within 2 min), 3 keepalives in a row unanswered (a cheap
  status request after a minute without any answer, so a quiet network
  without devices answers them and is never reset), or the session or the
  network not up for 5 minutes. It resets through the board's reset line
  (the H2's EN, the MG24's GPIO15), else the backend's own reset; the
  first reset at once, then at least 5 minutes apart, doubling up to once
  an hour; the backoff is kept across hub restarts, so a hub that keeps
  restarting does not reset the NCP at every start. Never during an NCP update or the Gecko bootloader, a trial NCP
  image, a backup, restore, network reset, formation, scan or channel
  change, the restore onto a freshly flashed MG24, in bridge mode or
  `hub rom`. Each reset is in the hub's log, in `network/diagnostics`
  (`watchdog`: resets, the last reason, the backoff, what holds it) and
  in the network log (`ncp_reset`).
- **One self-update for the gateway hubs** (`firmware/*`,
  `hub_app::selfupdate`): the Dongle Max's and the SLZB-06's update is
  one shared implementation, which checks the first chunk before anything
  is written (an ESP image for this chip and this firmware family) and
  the whole image at the end. The Thread BR hub updates through its
  updater instead (above).
- **The hub flashes its H2 NCP itself** (both layouts): Settings › Zigbee
  radio firmware, or `ncp/update/*` with the same requests as the Dongle
  Max's MG24 updater. Upload the zigbee-rs NCP release's
  `zrhp-ncp-h2-br-<ver>-app.bin`; the hub backs the network up, puts the
  H2 into its ROM serial loader and writes it over the board's UART
  (bootloader and partition table only when uploaded and different),
  verifies every region by MD5, boots it and restarts. The network stays
  on the H2. An image for another chip or for the H2 DevKit (USB) is
  refused. The NCP health watchdog leaves the H2 alone from the start of
  the update until the hub runs on the new firmware (and while a failed
  flash keeps the H2 in its ROM loader).

- **Release manifest signatures (prepared; 0.5.0 is unsigned)**: a
  release carries `release-manifest.json.sig` (Ed25519 over the manifest,
  which names every file's SHA-256) once the repository secret
  `RELEASE_MANIFEST_SIGNING_KEY` exists; an updater built with
  `keys/release-manifest-ed25519.pub.pem` ([keys/README.md](keys/README.md))
  checks it and refuses an unsigned release. Neither exists yet: 0.5.0 is
  released unsigned (`ALLOW_UNSIGNED: "1"` in hub-release.yml; its
  `release-manifest.json` says `"signature": "unsigned"`, its notes say
  so), and its updater has no key, so it installs releases `unchecked`
  (SHA-256, size, chip and board are still checked). The updater is never
  updated in the field: **a unit whose updater was built without a key
  stays `unchecked` until the updater itself is reflashed over USB** from
  a release with the key. With `ALLOW_UNSIGNED: "0"` (strict) a tagged
  release fails without the committed public key or the secret.

- `firmware/status` gains `trial`, `board` and `busy`; the hub's update
  and an NCP flash exclude each other on both hubs.
- `hub/system` `build.board` on the Thread BR hub.
- `ncp/update/status` gains `chip` (`EFR32MG24`, `ESP32-H2`).
- The web UI's firmware cards are in every image (shown by the hub's
  maintenance features).

- **Remote radio over TCP** ([docs/remote-radio.md](docs/remote-radio.md)):
  the hub can run on a Zigbee radio behind a serial-over-TCP bridge on the
  LAN (ESPHome `stream_server`, XZG/ZigStar, Tasmota; Zigbee2MQTT's
  `tcp://host:6638`) instead of its board's own, e.g. the radio of an old
  ESP32 gateway too small for the hub. Settings › **Zigbee radio**: the
  bridge's address, the backend (`auto` asks the radio when saved), the
  bridge's UART rate if known; it applies after a restart. ZRHP (zigbee-rs
  NCP) radios in the Thread BR and Dongle Max images (not the SLZB-06's:
  its own radio is the point of that board, and it has no PSRAM; the
  build feature `remote-radio`); EmberZNet (EZSP) radios on the Dongle
  Max (the EZSP backend does not fit the Thread BR images); TI Z-Stack
  (ZNP) radios on the Linux daemon (the ZNP backend is in no ESP image:
  builds with it run them too, `auto` included). The board's own radio is held
  in reset meanwhile (bridge mode and `hub rom` unaffected on the Thread BR
  board; the MG24's firmware update refused on the Dongle Max). A dropped
  connection is a silent radio: requests end by their deadlines, the link
  reconnects by itself (keepalive, `TCP_NODELAY`) and the session resumes;
  there is no hardware reset over TCP (software resets only, also for the
  NCP health watchdog, which waits while the connection is down; Z-Stack,
  without a link layer of its own, is checked after each reconnect and
  gets a new session if it restarted meanwhile) and no
  firmware update of a remote radio. The hub's records stay: a remote
  radio with another network meets the ownership checks of a radio swap,
  nothing is overwritten without your confirmation. Protocol errors on the
  stream (Zigbee2MQTT still connected to the bridge), or a bridge that
  closes every connection at once (its one client slot taken), raise a
  warning; such short connections are retried with a growing delay, not
  in a loop, and the warning ends once a connection proves stable. The
  Thread BR images have 16 sockets instead of 10 (the web server's took
  all 10; the gateway images had 13), for the link, the probe of `auto`
  and MQTT next to the web server. The bridges are plain TCP without
  authentication: keep them on a trusted LAN, Ethernet recommended. API
  1.8: `hub/radio`, `hub/radio/set`, and the link's status as `radio` in
  `hub/info`, `network/info`, `network/diagnostics` and `hub/system`;
  `hub/info` `ncp_fw`: the NCP's firmware as its backend names it.
  `hubctl --tcp HOST[:PORT]`.
- **Serial radios: chunked writes** (`write_chunk`: the Linux daemon's
  key, `--write-chunk`, `ZRH_WRITE_CHUNK`; `hubctl --write-chunk`). A frame
  to a serial radio can be written in pieces of at most N bytes, one write
  each. `auto`, the default, writes 64 bytes at a time to a SEGGER
  J-Link's virtual COM port, found on Linux by its `/dev/serial/by-id`
  name or the USB vendor ID 0x1366: the J-Link OB of the nRF52840 DK
  corrupts or drops host-to-radio USB transfers longer than one 64-byte
  packet while its mass-storage interface is enabled, so larger frames
  (APS data with larger payloads, backup restores, install codes) could
  be lost. Other ports get whole frames, as before; `0` sets that for a
  J-Link too (with its mass storage disabled: `MSDDisable`). `hubctl echo`
  and `soak` take `--echo-size` (up to SYS_ECHO's 64 bytes) and
  `--echo-depth` (echoes in flight, which the host batches into larger
  frames); `soak` ends with a summary: rounds, failures, median and worst
  latency, the frames written, and both ends' link counters (bad frames,
  NAKs, retransmissions).
- **Actual routes on the network map** (API 1.9,
  [docs/network-map.md](docs/network-map.md)): the path each device's
  frames took to the coordinator, learned from the traffic the
  coordinator receives anyway (Route Records on EmberZNet and Z-Stack, the
  last hop of every frame on Z-Stack and the zigbee-rs NCP): no scan, no
  airtime, sleepy devices included. Map › Actual routes draws each
  device's path over the map (or alone, before any scan) with its age and
  last-hop LQI/RSSI. `network/paths`; a scan's links and nodes say
  whether the scan, the traffic or both know them (`origin`). RAM only:
  256 devices with PSRAM, 24 without, 40 B each; a path not heard for
  24 h goes. On the zigbee-rs NCP a device behind routers shows its last
  hop only until the NCP reports Route Records.

### Experimental

- **Experimental no-PSRAM profile** for classic ESP32 gateways
  (`docs/no-psram.md`): an image built without PSRAM support runs the
  application from internal RAM with smaller limits (16 devices at most,
  joining only with 56 KiB of RAM free, 8 diagnostics frames per device,
  no kept network map, smaller stacks and TCP buffers, Ethernet only on
  boards with Ethernet). Measured on
  the Dongle Max with its PSRAM unused, it does not yet keep the 40 KB
  margin; per-device memory is what is missing.
- **SMLIGHT SLZB-06** (classic ESP32, LAN8720, EmberZNet): `zrh-slzb06`
  image with A/B slots on its own 16 MB table, built in CI. **Untested
  board profile**: no release asset yet.
- Every image: a device takes about a quarter less memory (its resolution
  no longer keeps a second copy of each entity).
- **Lite edition** for 4 MB classic ESP32 gateways without PSRAM
  ([`docs/lite-edition.md`](docs/lite-edition.md)): two images for the
  HamGeek HMG-01 Plus (LAN8720, CC2652P7; **untested on hardware**;
  release assets `zrh-lite-<version>-full.bin` and `-app.bin`,
  `zrh-lite-znp-<version>-full.bin` and `-app.bin`, and the bootloader and
  partition table they share, `zrh-lite-<version>-bootloader.bin` and
  `-partitions.bin`, listed by the web flasher without an install button;
  [`docs/hmg01-plus.md`](docs/hmg01-plus.md) has the
  installation over USB, which image to pick and the questions for the
  first unit): `zrh-lite` on the zigbee-rs ZRHP NCP 0.1.7 and
  `zrh-lite-znp` on Koenkk's Z-Stack 3.x.0 coordinator (the radio left as
  XZG has it; 42 KB smaller). One backend each, no MQTT, no TLS,
  no self-update yet (the updater, build-only for the lite board, will
  do it: `firmware/lite/partitions-safeboot.csv` is the lite safeboot
  layout of `docs/safeboot.md`, and the app already sits in its `ota_0`;
  the factory-only table stays the install table until the app has its
  side of the handoff), Zigbee OTA streamed from a client, device
  definitions fetched into a 256 KiB `hubdata`, compact device records
  only (no `json-migration`). 2.65 / 2.61 MB images
  (2 880 KiB slot); up to 12 devices on Ethernet and about 7 on Wi-Fi
  with ZRHP, 20 and about 14 with ZNP (its backend leaves ~35 KB more
  RAM; measured on a proxy). `ncp bsl` on the console identifies the radio through its TI ROM
  bootloader.
- The lite edition runs **Ethernet or Wi-Fi, one at a time**: the
  station starts only while Ethernet has no address (and 68 KiB are free),
  and is de-initialised when Ethernet is back; `wifi off|on`,
  `net eth off|on` on the console. The SLZB-06 stays on Ethernet only
  (its full station does not fit beside it; `net eth off` gives Wi-Fi
  only). No-PSRAM RAM-only stores are 32 KiB (a 128 KiB one aborted the
  boot without PSRAM).
- The hardware RNG goes back to its SAR-ADC entropy source when the Wi-Fi
  station is torn down (Ethernet back, `wifi off`): a network key or API
  token made after that is random again, not only pseudo-random.

### Changes

- **Smaller images.** The firmware reads all JSON through one
  deserializer, and the web UI is compressed with Zopfli at build time
  (the same gzip for the browser, some 2 KB less): about 7.8 KB less in
  the 4 MB Thread BR images, 5.5 KB in the 8 MB ones, 5.3 KB in the
  Dongle Max and SLZB-06 images. Nothing changes in the web UI or the API.
- **Warnings where a support log needs them.** The network going down or
  leaving, channel changes, a formed, adopted or restored network, the
  NCP resetting, each step of an NCP firmware update (H2, MG24) and of
  the hub's own update, reboots and unexpected resets, Wi-Fi
  losses (and, on the Dongle Max and SLZB-06, Ethernet losses), changed
  Wi-Fi credentials, a rotated API token, a remote radio set for the next
  boot, a denied join and a job result too large to keep are logged as
  warnings instead of info (`hub/logs`, the crash report's log). Joins
  and leaves stay info.
- **EmberZNet: routes right after a restart.** The hub now asks the NCP
  for a many-to-one route request as soon as the network is up (after a
  hub start, an NCP reset or the watchdog's), not 10 s or more later, so
  messages to devices behind routers find their source routes at once.
- **Less RAM per device.** The device engine keeps one copy of each
  entity definition for every device that uses it (all devices of a
  model, and generic entities such as link quality or temperature that
  devices of different models share), keeps each device in an allocation
  of its own, and keeps what most devices never have (refused catalog
  definitions, warnings, self-description, reporting readbacks, hub
  options, Tuya and import bookkeeping) out of the device until it is
  needed. A device takes about half of the engine's memory it took (a
  32-bit build with plugs, lights and sensors: 15.2 → 7.9 KB per device,
  7.0 KB with the no-PSRAM profile's 8 diagnostics frames; with Tuya and
  other catalog devices: 24.7 → 9.3 KB). Nothing changes in the API or in
  what the hub stores.
- **Compact entity states and device records.** An entity keeps its
  value, its parts and its two times in 56 bytes (what few entities have,
  such as event attributes, a write in flight or the user's name, only
  when they have it), and its uid is made when needed instead of kept;
  the attribute cache packs each attribute's key and support into one
  word and keeps values only where there are some; configure op keys and
  results, part names, definition IDs and hashes are shared texts; the
  diagnostics frames are kept as bytes. Engine memory per device halves
  again (32-bit: plugs, lights and sensors 7.9 → 4.0 KB, 3.7 KB with 8
  frames; Tuya and other catalog devices 9.3 → 4.7 KB). The API and what
  the hub stores are unchanged.
- **The store keeps no copy of its records in RAM.** The host store's
  journal was held whole in RAM: a device's stored record and last values
  (~2.2 KB of JSON) took ~4.2 KB. The store now keeps an index (key,
  length, hash, place in the journal; values up to 128 bytes in RAM) and
  reads a record when it is needed; the registry and the last values are
  restored and written one device at a time, and a compaction copies the
  records one at a time, so no step holds every record at once (the
  30-second sweep held all devices' records, a compaction the whole
  journal). About 150 bytes per device now. The journal's records are
  unchanged: earlier releases read it as before. A record whose bytes
  changed on flash (its hash or CRC no longer matches) is logged, left
  out of the next compaction instead of stopping it, and the registry
  keeps it instead of deleting it as an unknown device; at start, the
  records after a damaged one are read (that sector is not written into
  any more). A compaction cut short (an error or a power cut) gives its
  sectors back, and what the hub writes after it is no longer taken for
  the rest of that snapshot and lost at the next start. A journal that an
  earlier release left full (its compaction did not fit; it went on
  writing frame-counter checkpoints, values and devices into the last
  sector of that snapshot) is read whole, those later records included:
  the snapshot's other sectors are given back at the first start. If
  that last sector had filled up too, checkpoints may have been lost, so
  the frame counters are raised by 2^24 (a counter that jumps ahead is
  accepted by every device; 0.4 % of the counter space).
- **Device records about 8× smaller.** The registry stores each device as a
  compact binary record instead of JSON: 2.1 KB → ~260 B for a typical
  device (1.4 KB → 140 B for a small sensor, 2.6 KB → 400 B for a TRV with
  user settings), so the host store holds several times more devices and
  a record is one short flash read. Nothing is lost or changed: the API,
  Home Assistant and the network backup see the same devices, and
  `hubctl store export STORE` gives the records as portable JSON
  (`hubctl store import` stores such a document again). The store keeps
  values of up to 16 bytes in RAM (was 128), so the small records stay in
  flash too. A stored record that cannot be read or decoded is kept as it
  is, never deleted by the hub, and listed (`hub/system`
  `app.registry_unreadable`, `registry_unreadable_keys`); neither the
  NCP's device tables nor a rejoin replace it, only pairing the device
  again; `devices/remove` with `force` deletes it.
- **Last values and backups smaller too.** A device's last values
  (`st/`, shown after a restart until it reports) take ~70 B instead of
  ~360 B, and the kept network backups store their devices in ~30 B each
  instead of ~160 B, in parts of at most 3.5 KB: the journal's reserve
  (room kept free to compact its largest value) no longer grows with the
  network. With the compact device records the host store holds about
  6× as many devices: ~210 on the 4 MB Thread BR board (was ~35) and
  ~580 on the 8 MB one, the Dongle Max and the SLZB-06 (was ~100), for
  typical devices (#140's model). A full store still takes a new backup
  no larger than the last, and `network/backup` answers one it cannot
  store.

### Fixes

- **The Dongle Max's MG24 update no longer empties its internal RAM**
  (found in this release's hardware test). After writing the image, the
  updater asked the new firmware itself, with a second ZRHP driver beside
  the backend's: two more threads whose stacks (36 KiB) the classic
  ESP32's internal RAM does not hold next to the updater's own thread. As
  the heap lay, the hub panicked in that probe before its planned restart
  (a mutex's 92 B FreeRTOS semaphore failed), and the update then said
  `interrupted`, "flash the stored image again", although the new firmware
  ran; or the probe could not start and the update said the new firmware
  answered neither EZSP nor ZRHP. Now the updater records the update
  `flashed` and restarts the hub at once, and the boot's detection checks
  the new firmware (`done`, `verified`), with `auto`'s probes also under a
  fixed `ncp_backend` (which then only chooses the backend; the bootloader
  is found too and the UART parked). A boot that finds the stored ZRHP
  image running after an update cut short (a crash or a power cut after
  the upload) says `done` too, not `interrupted`. The radio's firmware was
  written either way; the network and the devices were kept.
- **Crash reports keep a panic of an empty heap whole.** The panic hook
  formatted the message on the heap and called std's default hook, whose
  lock is created at its first use from internal RAM: with that heap
  empty it panicked again, std aborted at once, and the report's
  backtrace was that second panic's (panic code only). The hook needs no
  heap now and prints the message itself; the backtrace keeps up to 32
  frames (was 16), enough to reach the code that panicked.
- `hub/system` `heap.dram` (API 1.10) on the Dongle Max: its `heap.free` counts IRAM
  that only 32-bit accesses reach (about 29 KB); `dram` is the
  byte-accessible part, which runs out first. `hub/reboot` answers
  `failed` when its restart thread cannot start, instead of a restart that
  never comes.
- **A boot whose host store could not be opened is reported.** The hub
  then runs on a RAM store (lost at the next restart), but said nothing
  beyond a log line: `hub/system` showed the store `ok`, the Dongle Max's
  banner and Settings › Storage said the data were on the files
  partition, and devices paired then were gone after the restart. Now
  `hub/system` `store.state` is `unavailable` with the `error`, a `store`
  event says so, the web UI shows a banner (the Dongle Max's storage
  status too), and `network/permit_join` refuses to open joining
  (`store_unavailable`) unless `"confirm_unsaved": true` (the web UI
  asks; automations' request actions are refused alike, as they already
  should have been below `join_min_free`; the MQTT bridge passes the flag
  on).
- **The host store no longer fills up for good with ~16–28 devices.** Up
  to 0.4.4 the journal (128 KiB) compacted by writing all of its records
  again into free sectors once half of it was in use, so the records
  could never take more than half of it, and values over 2000 bytes were
  split so that a device record of 2.1 KB left most of a sector empty.
  With device records of 1.5–2 KB (plus last values and the network
  backup) a hub was healthy up to ~26 devices and full from ~28 (from
  ~16 with 2.1 KB records), and a full journal stayed full across
  restarts: nothing was saved any more (device records, last values,
  frame-counter checkpoints, network records), and a ZRHP NCP could come
  back below frame counters it had already used. The journal now
  compacts one sector at a time, the oldest one: what it holds that is
  still in force is written again at the head, then the sector is free.
  The records may fill most of the journal, values are split to fill
  sectors, and a hub holds about twice the devices: ~36 devices of 2.1 KB
  (50 of 1.4 KB) in 128 KiB. Where `hubdata` has room (the 8 MB S3, the
  Dongle Max, the SLZB-06: 192 KiB beyond its areas), the journal extends
  into it once the records need more: ~100 devices of 2.1 KB (136 of
  1.4 KB). Past that, a record that would take more is refused with
  `storage full` (device records, last values, rules, settings; logged,
  and in the API reply where the API writes it), while frame counters,
  the network, the ownership tag and deletes are always written: the
  journal keeps room for them and for compacting its largest value.
  `hub/system` `store` shows `used_bytes`, `capacity_bytes`, `fill_pct`,
  `refused` and `state` (`ok`, `almost_full` from 80 %, `full`: also
  while records are refused, the fill then a little below 100 %); a
  `store` event (topic `network`) tells when the state changes. A device
  whose record is refused gets the warning `not_saved` (a "not saved"
  badge in the web UI) and a `store_refused` event, once; it is written
  again at every flush until it is taken. A journal 0.4.x left
  full is taken up again at the first start, with what 0.4.x still wrote
  after its snapshot failed (see the store entry above: the snapshot's
  other sectors are free again, frame counters raised if 0.4.x could not
  write them any more). With no sector free, a sector is compacted before
  a frame counter or a delete is written, so they are not refused for
  want of the room they would free.

- zigbee-rs-hub (Linux): a `catalog_key` of 64 bytes that are not 64
  hex digits (another character) is refused at start instead of
  panicking.

- The advanced console no longer stops the hub on a hex payload with
  another character (`zcl/command`, `tuya/send`, an octet-string write);
  it answers `invalid hex payload`. A payload such as `0x+1`, which was
  read as `01`, is refused too.

- An uploaded definition (`definitions/upload`) whose Green Power clause
  has an IEEE prefix that is not hex no longer stops the hub (zdefc
  refuses such a prefix; the hub's decoder did not check it): the
  prefix matches no device. The same for a stored device whose
  self-description hash is not hex.

- **A backup or migration file with another character in a hex field**
  (an address, a key, the PAN ID: `é`, `€`) no longer stops the hub:
  such a character could split a digit pair, and `network/restore`,
  `network/import/preview` and `network/import` panicked the application
  thread. The file is refused (`not hex`). Found by fuzzing
  (`backup_import`).

- The host store's journal no longer stops the hub, or brings older
  values back, when a sector header carries the last sequence number (a
  damaged or foreign `hubdata` whose header CRC is right): the journal
  then takes no more writes and says so (`host store journal sequence
  exhausted`), where a debug build panicked and a release build numbered
  the next sector 0, which the next start read as the oldest. Found by
  fuzzing (`fuzz/`, `store_journal`).

- Log lines between a restart and the application's start were stamped
  with the UTC time as local time (two hours early in Eastern Europe), and
  lines before SNTP with the clock kept over the restart, which a long
  reset leaves minutes off; until SNTP has set the clock and the time zone
  is applied, lines now carry the uptime (`+12.345`).
- **Edit loads the whole automation into the form.** Up to 0.4.4 the
  Automations tab's Edit filled in only the name, the mode and the JSON:
  When, If and Then kept the values of the last rule edited (or
  their defaults), and the first change to any of them rewrote the JSON
  from those, dropping the rule's triggers, conditions and actions, and
  setting a disabled rule enabled and its rate limit back to 20 runs a
  minute. The form now has a row per trigger, condition and action, any
  number of each, with **+** and **×**: triggers on a state (changed,
  changed to a value, received, compared), an event, availability, a
  time or the hub's start; state, time and weekday conditions; commands
  with their parameter, waits, notifications, and enabling or disabling
  a rule. Edit sets every row from the rule, and saving the form gives
  the same rule back. What the form has no row for (an `and`, `or` or
  `not` condition, a `request` action, a command with several
  parameters, a state's `attribute`, a notification's `data`) is shown as
  JSON only and kept exactly as it is; it is edited in the JSON below,
  which the form now follows when it is changed. A device, entity or
  rule the rule refers to that no longer exists is kept and marked
  “missing” instead of being replaced by the first one in the list. A
  format 1 rule (made before 0.4.2) whose `changed` trigger has a value,
  which format 1 ignored, is loaded without it, as it worked, and says
  so. A rule enabled or disabled while it is open in the editor (in the
  list, by another client or by a rule's action, also while the page was
  disconnected) is saved that way, not as it was when Edit was pressed,
  unless `enabled` was changed in the JSON.
- **Web UI: a device's Bindings panel shows its bindings after a page
  load** instead of "Not read yet." until the next change. The snapshot
  of a subscription to both `groups` and `gp` had two `bindings` keys, and
  the Green Power one replaced the devices'. The Green Power binding
  records are now `gp_bindings` in the `gp` snapshot; `bindings` is the
  `groups` topic's, as documented. Home Assistant's integration reads
  neither.
- **The MQTT bridge no longer crashes a hub whose network is not up.**
  The bridge connects as soon as the hub has started, but the network
  stack (lwIP) started only with the Wi-Fi (on the Dongle Max, with its
  first interface): with MQTT enabled and the Wi-Fi not configured
  (`wifi clear` on the S3), or when the bridge was faster than the
  network at the start, its first connection attempt aborted the hub
  (`abort()` in lwIP's `tcpip_send_msg_wait_sem`); on the S3 after
  `wifi clear` at every start, until the crash guard booted the safe
  mode. The network stack now starts with the hub (S3 and Dongle Max): a
  connection made before the network is up fails and is retried.
- **The NCP's devices are read again right after an NCP reset.** When the
  hub's read of the NCP's device list (devices the NCP knows and the hub
  does not are added, removed ones skipped) was lost to an NCP reset or
  a lost link, the next NCP session waited 30 seconds before reading it
  again. The 30 seconds now apply only within the session whose read
  failed; a new session reads at once. This also made the test of a
  removed device after an NCP reset fail now and then.

- **A zigbee-rs NCP that is not the hub's leaves the hub's records alone**
  (found while testing the remote radio): an NCP whose network or store is
  another's (a swapped H2, a remote radio with its own network) got the
  hub's device traffic and had its devices imported and its events (joins,
  frame counter checkpoints) written into the hub's store. Now the hub
  reports `ownership: mismatch` with the records `unverified`
  (read-only), sends nothing and stores nothing until a restore or a
  network reset makes that network the hub's, as EmberZNet NCPs already
  did. `network/registry/adopt` and `clear` are refused meanwhile
  (`registry_read_only`, pointing to restore or reset) instead of
  answering success with nothing changed (`clear` deleted the records,
  the last backup with them, for no effect).
- **A device's own ZDO request no longer fails its interview**: the
  Node_Desc_req a freshly joined CC2530 Z-Stack end device sent the
  coordinator with the TSN of the hub's request (both 1 after a hub
  restart) was taken for the answer, and the interview ended `partial`
  (`node_descriptor` failed). Only the response cluster answers now.

### Upgrading

- **Device records are converted once.** The first start of 0.5.0 on a
  gateway (Dongle Max, SLZB-06), on the Thread BR board (S3, both sizes:
  the safeboot layouts' slots have room for the reader, about 60 KB) or
  on Linux reads the JSON records of 0.4.x and stores each device's
  compact record at the first registry sweep, 30 s later (each one a
  journal write of its own: a power cut leaves every record readable, and
  the next start goes on). On the S3 that needs the devices kept through
  the new layout (`tools/flow/s3_relayout.py`); an erase install starts
  without them. 0.4.x cannot read
  compact records: installing it again after that loses the devices
  (they have to be paired again). Keep a copy first (`hubctl store
  export`, or a `hubdata` backup) if you may go back.
- **Thread BR board (S3): one erase install.** 0.5.0 has a new partition
  table (the safeboot layout): install it with the web flasher's
  **erase** install (or `esptool erase-flash`, then the release's
  `…-merged.bin`). The erase takes the network, the devices, Wi-Fi and the
  API token with it: back up the network first (Settings › Backup, or Home
  Assistant's backup), set Wi-Fi again in the hub's access point, restore
  the backup and pair the devices that need it.
  `tools/flow/s3_relayout.py` keeps everything instead, from a full flash
  backup (for those with esptool at hand). Later updates go through the
  updater and keep everything.
- Downgrading to 0.4.x after the journal has extended (`hub/system` `store.journal_extended`) requires erasing the store.

### Known limitations

- **Unsigned release.** No release signing key exists yet: 0.5.0 has no
  `release-manifest.json.sig` (its manifest says `"signature":
  "unsigned"`), and its updater has no key, so the S3 installs releases
  `unchecked` (size, SHA-256, chip, firmware and the board's build are
  still checked). The updater is never updated in the field: a unit stays
  `unchecked` until its updater is reflashed over USB from a release with
  the key ([keys/README.md](keys/README.md)).
- The lite edition (`zrh-lite`, `zrh-lite-znp`, HMG-01 Plus) is released
  untested on hardware: no unit has run it yet; install it over USB as
  [docs/hmg01-plus.md](docs/hmg01-plus.md) describes, after a backup of
  the whole flash. The SLZB-06 is an untested board profile built in CI
  only: no release asset.
- Install codes need an EmberZNet or Z-Stack radio; the zigbee-rs NCP
  (ZRHP) answers `unsupported`.
- The Linux hub does not update itself or its radio's firmware (the
  package, the image or the add-on update it).

## 0.4.4 (2026-11-29)

Device removal as in Zigbee2MQTT, legacy devices that stay on the network
with zigbee-rs NCP 0.1.5, interviews that start once a device is
authorized, and entity icons and links in the web UI. An update keeps all
data.

### Highlights

- **Removing a device works as in Zigbee2MQTT** (#121): the hub asks the
  device to leave and removes it once the device confirms. A sleeping
  device is removed when it next wakes up. A removal that fails (no
  answer, a refusal) leaves the device in place, and the hub offers
  **Force remove**. API 1.6; MQTT's `bridge/request/device/remove`
  answers as Zigbee2MQTT's and takes `force`.
- **Legacy devices stay on the network** (#121): the SONOFF SNZB-01
  (WB01), Xiaomi/Aqara and other devices that never ask for a link key of
  their own were removed by the NCP about 15 s after joining, again after
  every rejoin. **Update the NCP to zigbee-rs NCP 0.1.5**
  ([ncp-v0.1.5](https://github.com/faronov/zigbee-rs/releases/tag/ncp-v0.1.5)),
  which fixes this. The hub's zigbee-rs crates are pinned to its commit
  (`25de86d3`).
- **The interview starts when the device is authorized** (zigbee-rs NCP,
  #121), not at its join, while it may still be joining: faster and more
  reliable through third-party routers.
- **Fix: a device no longer shows "offline" while its frames arrive**
  after a rejoin (#121).
- **Web UI** (#122, #123): an icon per entity (Material Design Icons).
  The menu items, devices and groups are real links, so they open in a
  new tab (`#/device/<id>` and the like). With too many hub tabs open, a
  dropped tab says so and retries by itself once a minute, instead of
  dropping the others in turn.

### Upgrading from 0.4.3

- **Data:** an update keeps `nvs` (Wi-Fi, mode, API token) and the hub's
  data, as before. The web flasher has the same entries as for 0.4.3.
- **Update the NCP to zigbee-rs NCP 0.1.5**
  ([ncp-v0.1.5](https://github.com/faronov/zigbee-rs/releases/tag/ncp-v0.1.5)):
  legacy devices stay on the network, and a device is reported authorized
  at its announcement, so its interview starts then. The H2 through the
  web flasher, the Dongle Max's MG24 through Settings › Zigbee radio
  firmware (MG24) with the release's `efr32mg24-ncp-sonoff-dongle-m.gbl`,
  as for 0.1.4. Older zigbee-rs NCPs and EmberZNet keep working; with an
  older zigbee-rs NCP legacy devices keep being removed about 15 s after
  joining, and a legacy device's interview starts at its announcement or
  5 s after its join. A device caught in that leave and rejoin loop stays
  once it next joins; one that stopped rejoining needs to be paired again.
- **Home Assistant: update the integration to 0.9.0 or later**
  ([faronov/ha-zigbee-rs-hub](https://github.com/faronov/ha-zigbee-rs-hub);
  released right after this hub release) for the new removal: it waits
  for a sleeping device's removal and offers Force remove. Older
  integrations still work, but "Delete device" of a sleeping device shows
  an error (the hub still removes the device when it wakes up), and a
  device that does not answer (dead or out of range) cannot be deleted
  from Home Assistant until the update.
- **API clients:** `devices/remove` (API 1.6) answers `{"status":
  "removed"}` (the device confirmed, or left), `{"status": "removing",
  "deadline": …}` (still waiting for it: a sleeping device, or no answer
  within 15 s) or the error `remove_failed` (the device stays; `cancelled`
  when the removal was cancelled). Before, the device was removed at once.
  Without `wait` the answer comes within 15 s: treat `removing` as
  pending, the outcome is the event `device_removal` (topic `devices`).
  `force: true` still removes at once.
- **tbr-bridge 0.2.7** (bridge mode) as in 0.4.3, unchanged (the same
  bytes).

### New

- **Device removal waits for the device** (API 1.6). Remove sends the
  device a leave request (ZDO Mgmt_Leave_req, no rejoin) and the device
  shows "removing…" until it answers. A mains device has 15 s. A sleepy
  device's request waits until it is next heard from (a button press, a
  report, its poll on NCP 0.1.4 and later), for at least an hour (twice
  its check-in interval if longer). The device is removed when it
  confirms, or when the coordinator reports that it left or dropped it
  from its children. Without an answer, after a refusal or when the
  request cannot be delivered, the device stays, marked "remove failed"
  with the reason. The device page then offers **Force remove**, which
  forgets the device at once (the leave request and the coordinator's
  removal still go out, without waiting), and **Keep**; Cancel stops a
  removal that waits. `devices/remove` answers `removed`, `removing` (a
  sleeping device's request waits for it; also after 15 s without an
  answer) or the error `remove_failed`, within 15 s by default; `wait`
  chooses (`true`: the outcome however long, `false`: at once), `cancel:
  true` stops a removal, `force: true` removes at once. The event
  `device_removal` and the device record's `removal` fields say how it
  goes. MQTT's `bridge/request/device/remove` answers like Zigbee2MQTT's
  (`"removal": "removing"` for a sleeping device, the error with the
  hub's reason). **Home Assistant:** "Delete device" now fails for a
  device that does not answer, and a sleeping device's removal completes
  when it wakes up; the integration 0.9.0 handles this and offers Force
  remove (Upgrading from 0.4.3).
- **A new device's interview starts once the trust center has seen it use
  the network key** (zigbee-rs NCP 0.1.5's `EVT_DEVICE_AUTHORIZED`, its
  announcement, or 5 s after the join with an older NCP), not at the join
  itself, as zigbee-herdsman's ZRHP adapter does. EZSP is unchanged.
- **Entity icons in the web UI**, as in Home Assistant and the Zigbee2MQTT
  frontend: every entity on the device cards, the device page and the
  groups, and every attribute in the reporting panel, has an icon of its
  kind — a thermometer, a water drop for humidity, CO₂, a molecule for
  VOC and formaldehyde, signal bars for link quality (coloured as the
  card's dot), a battery, a bolt for power, a sine wave for voltage,
  plugs, switches, doors, motion, illuminance, pressure, smoke, leaks,
  vibration, buttons and actions, locks, bulbs, thermostats, covers, fans,
  identify and more. Picked by device class, else by key, unit and
  platform, with what the API already sends. Icons follow the state: an
  open door, an unlocked lock, a detected alarm (smoke, leak, CO) in red,
  motion in the accent colour, a low battery and a light that is on in
  amber. The card's battery emoji is now the same icon. The icons are
  Material Design Icons (Apache License 2.0), inline SVG in the text's
  colour for light and dark mode, hidden from screen readers. 8 MB image
  +5 472 B.
- **Every page of the web UI is a link**, so Ctrl/Cmd/Shift-click, the
  middle button or the browser's "Open in new tab" open it in a new tab;
  a plain click still stays in the page. The sidebar items, device cards
  and names, groups, Green Power devices, binding targets, the network
  log's and the network map's device names, and the back arrows are
  links to hash routes: `#/devices`, `#/device/<id>`, `#/groups`,
  `#/group/<id>` (a group's own page), `#/gp`, `#/conv` (or
  `#/converters`), `#/catalog`, `#/map`, `#/auto` (or `#/automations`),
  `#/settings`, `#/zcl` and `#/ota`. A link opened in a new tab lands on
  its page once the page connects (after the token prompt if the browser
  has no token). Back and Forward work, 0.4.3's `#device/<id>` links
  still work, and any other address shows Devices. 8 MB image +736 B.

### Fixes

- **A device could show "offline" while its frames kept arriving.** When
  a device rejoined under a new short address, the report that it had
  left its old address could arrive after the rejoin (from its parent or
  its own broadcast). The hub then marked the device "left" although it
  was on the network, and it stayed "offline" until its next frame; with
  NCP 0.1.4 removing legacy devices every 15 s this happened after every
  rejoin. A leave of an address the device no longer has now only goes to
  the network log. A device that joins or rejoins is available again,
  whatever made it unavailable.
- **A removed device that is paired again is adopted, not asked to leave
  again.** A new join the trust center admitted now always counts as
  pairing again (before, joining opened on one router only did not count),
  and so does a rejoin up to 10 s after joining closed (a device that
  joined at the end of the window).
- **Too many hub tabs no longer drop each other in turn.** Every web UI
  tab is a connection of its own, and the hub serves 7 at once (with
  Home Assistant and hubctl), dropping the least recently used one for a
  new one. A dropped tab reconnected at once and dropped another tab or
  Home Assistant, again and again. A tab the hub drops twice within a
  minute now says that too many hub tabs or clients may be open (or the
  link is too weak: the hub also drops a client that falls behind) and
  retries once a minute instead of at once; Reconnect tries now. The
  message goes once a connection stays up 30 s.

### Tested on hardware

HIL on hub 9b3ea9b9 (main, this release's code) with zigbee-rs NCP 0.1.5:

- **Thread BR board** (lab S3, 4 MB octal image) **with the H2:**
  - the H2 updated to NCP 0.1.5; left in its ROM loader, it was reset by
    the hub after 10 s, and the network resumed in 238 ms;
  - stable across reboots;
  - heap minimum free about 118.8 KB (0.4.3: about 118.7 KB).
- **SONOFF Dongle Max:**
  - the MG24 updated to NCP 0.1.5, both through Settings › Zigbee radio
    firmware and through Home Assistant's radio firmware update; the
    network kept, TX power +8 dBm, range −24…+20 dBm;
  - removing a device:
    - force removal: `removed` in 0.1 s;
    - an awake sleepy device: `removed` in 0.4 s;
    - a silent device: `removing` at once, then `cancel` → `cancelled`,
      the device kept;
  - re-pairing a removed device adopts it;
  - the interview starts about 0.3 s after the announcement (not the 5 s
    fallback) and completes 5.3 s after the join;
  - a device that re-pairs under new addresses stays available;
  - stable across reboots, the NCP is not reset;
  - heap minimum free 73.7 KB under load with several clients, 79.7 KB
    after a reboot.

### Known limitations

- **Not run on hardware:**
  - `remove_failed` of an unreachable mains device (no mains device in
    the lab);
  - a legacy device that skips the link-key exchange (the NCP 0.1.5 fix
    is host-tested; the lab's devices all do the exchange);
  - a plain rejoin under a new address (only re-pairs ran);
  - the web UI links in a real browser (only the served page was
    checked);
  - as in 0.4.3: an IKEA remote with old firmware (its binding to group
    901, presses, rejoin), the leave request to a removed device that
    comes back while joining is closed, and requests to two unicast
    devices pipelining (groupcasts were used).
- **Removal is held in memory:** a hub restart drops a pending removal,
  and the device simply stays.
- The 8 MB images (and the OTA image store) have not run on an 8 MB board
  yet. The 4 MB octal image ran with Zigbee on the lab board; the 4 MB
  quad image ran on a 2 MB quad-PSRAM S3 devkit without a radio, so Zigbee
  on a quad-PSRAM board is still untested.
- Resuming a partial interview is tested on the simulated backends only
  (a failing interview step cannot be forced on hardware).
- Migration: host-tested on both simulated backends (ZRHP and EZSP) with
  Zigbee2MQTT and ZHA files. On hardware a Zigbee2MQTT-format import of
  the Dongle Max's own network ran (preview `same`, names applied, devices
  complete); an import onto another radio or network and a ZHA import
  have not. Green Power devices are not imported (commission them again);
  after a change of the coordinator IEEE some devices keep the old trust
  center address (prefer a radio that takes the backup's IEEE); Z2M/ZHA
  per-device settings and external converters are not imported
  (`docs/migration.md`, Limits).
- No hub A/B self-update on the 4 MB dev layout; no SoftAP setup (Wi-Fi
  from the console or the browser console).
- Of the definitions that use Zigbee2MQTT's vendor templates, 58 of 223
  (`tuya`) and 99 of 178 (`lumi`) run; the others (e.g. Tuya and Aqara
  lights, `tuya_light`, `lumi_light`) fall back as before, and the
  device's diagnostics name what they lack.
- An rx-on end device restored or imported from a backup becomes a
  sleepy child of the coordinator (the backup format has no capability).
- A zigbee-rs NCP 0.1.3 or older may keep a stale child table entry for a
  device that moved to another network: backups list it, and a restore
  re-creates it as a partial device (remove it with `devices/remove`).
  NCP 0.1.4 ages such children out and backs up only live ones.
- SONOFF Dongle Max: experimental. Ran on the lab unit: the network,
  joining and interviews, reports, a network backup export and restore
  onto the same network, the hub name and version, a Zigbee2MQTT-format
  import of its own network, the 0.4.1 claim refusals and restore, the
  MG24 firmware update in both directions with the hub on either NCP, also
  through Home Assistant (above). Not yet run: Ethernet, `stock confirm`,
  the self-update, installation through SONOFF's web console, a restore or
  import onto another radio, the recovery claim of 0.4.1. The stock
  EmberZNet 7.4.5 does not report the APS frame counter: its backups have
  no TCLK counter, and a restore gives the APS counter a margin of 2²⁰
  (note `counters_unknown`). No Green Power; no crash record (`hub/system`
  `crash` is the S3's); at most 8 groups on the hub's endpoint with
  SONOFF's NCP (its multicast table; an IKEA remote's group 901 and group
  0 count); if the first boot cannot claim SONOFF's `files` partition the
  hub keeps its data in RAM only (the banner says why). Not offered by the
  web flasher (its erase option would wipe SONOFF's firmware): use
  SONOFF's web console or esptool with the two USB parts, after the
  otadata check.
- SONOFF Dongle Max, while SONOFF's firmware is still in `ota_0` (USB or
  web-console install): a hub image in `ota_1` that fails to boot (e.g. an
  interrupted USB write) makes the bootloader start SONOFF's firmware,
  which reformats the `files` partition. The hub's devices, names,
  automations and settings are lost (the Zigbee network stays in the MG24
  and the devices come back through the NCP import, unnamed). The
  recovery claim and a hub backup bring back the devices and groups;
  names, areas, automations and settings have to be set again.

## 0.4.3 (2026-11-29)

Zigbee2MQTT's `tuya` and `lumi` vendor templates (Tuya plugs, strips,
relays and knobs; Xiaomi/Aqara buttons and sensors), about 210 KiB freed
in every S3 image, and a better link to the zigbee-rs NCP. An update
keeps all data.

### Highlights

- **Tuya devices run Zigbee2MQTT's definitions** (template `tuya`): TS011F
  plugs, strips and DIN relays, TS004F knobs (Moes, HOBEIAN ZG-101ZD), the
  Lidl FB21-001 scene remote (#114).
- **Xiaomi/Aqara devices run Zigbee2MQTT's definitions** (template
  `lumi`): buttons (WXKG01LM with hold and release, WXKG11LM/12LM, Opple
  remotes), battery, device temperature, power outage count (#115).
- **About 210 KiB freed in every S3 image**, with no feature change
  (#117): with the rest of this release the 8 MB image leaves about
  199 KiB of its 3 MiB slot free (26 KiB in 0.4.2).
- **The zigbee-rs NCP** (zigbee-rs `2c841178`, #118, #120): sleepy
  devices get their requests as soon as they poll (with NCP 0.1.4); the
  UART line rate is respected, so no spurious retransmissions at
  115 200 Bd; one request at a time per device, in order, while requests
  to other devices pipeline up to the NCP's limit; a `BUSY` refusal is
  retried instead of failing, and a request waiting for its turn has no
  response timeout; the TX power range is shown and set values are
  clamped to it (API 1.5); a restore sets a TX power only if one was set;
  an H2 left in its ROM loader is reset at the hub's start (a known
  limitation of 0.4.2); the NCP's debug log records are shown.

### Upgrading from 0.4.2

- **Data:** an update keeps `nvs` (Wi-Fi, mode, API token) and the hub's
  data, as before. The web flasher has the same entries as for 0.4.2.
- **Update the NCP to zigbee-rs NCP 0.1.4**
  ([ncp-v0.1.4](https://github.com/faronov/zigbee-rs/releases); now
  release candidate 2, the final follows): the reports of sleepy
  children's polls, the TX power range and control (also on the Dongle
  Max's MG24), fewer retransmissions on the UART, ACKs on time on the
  MG24, children that left age out, and an APS ACK table that tracks 16
  frames of the host plus 4 of the stack, never evicts the host's and
  answers `BUSY` when full (before it, bursts were reported not
  delivered). The H2 through the web flasher, the Dongle Max's MG24
  through Settings › Zigbee radio firmware (MG24), as for 0.1.3. Older
  zigbee-rs NCPs and EmberZNet keep working, without these; bursts to one
  device are serialized by the hub anyway.
- **TX power on the Dongle Max's zigbee-rs NCP:** 0.1.4 starts at +8 dBm.
  In the EU, ETSI EN 300 328's limit of 10 dBm/MHz EIRP allows about
  11.5 dBm EIRP, by zigbee-rs's estimate about +6 dBm at the radio with
  the dongle's antenna (about 5 dBi; not published by SONOFF): set the
  TX power in Settings if you need to comply. The regional limit is the
  user's responsibility.
- **A TS004F knob or an Opple remote paired before keeps its mode**
  (command or event), as in Zigbee2MQTT: change it with its
  `operation_mode` select or Reconfigure, or remove the device and pair
  it again.
- **TX power after a restore:** a backup made by an older hub does not
  apply its TX power (it cannot tell a set power from a default): set it
  again in Settings if you had set one.
- **tbr-bridge 0.2.7** (bridge mode) as in 0.4.2, unchanged (the same
  bytes).

### New

- **Tuya devices run zigbee-herdsman-converters' definitions that need the
  `tuya` vendor template**, which the hub refused before ("requires
  template.tuya": the device stayed generic or ran TS011F_plug_1): TS011F
  plugs (`TS011F_plug_2`, `_3`), multi-gang strips, switch modules and DIN
  relays with child lock, indicator mode, power-on behaviour or outage
  memory, switch type and a countdown per switch (On With Timed Off);
  TS004F remotes and knobs such as HOBEIAN ZG-101ZD and Moes
  ERS-10TZBVB-AA (operation mode command/event; single, double, hold and
  rotation actions, and in command mode the Level Control steps); scene
  remotes such as the Lidl FB21-001 (scene buttons besides their on/off
  and dimming events); the measurements of relays and plugs whose
  definition asks for it (TS011F_din_smart_relay_polling; TS011F_plug_3's
  voltage, current and power with the next catalog) read every 60 s while
  they are reachable, less what the device reported meanwhile. 58 of
  the 223 generated definitions that use `tuya` run; the others name what
  they lack (e.g. `template.tuya.tuya_light`) and fall back as before.
  Upgrading: a TS004F paired before keeps its mode (command or event),
  as Zigbee2MQTT does; change it with its `operation_mode` select or
  Reconfigure, or remove the device and pair it again.
- **About 200 KiB more room in every image**, no feature removed: the
  8 MB image left 221 KiB of its 3 MiB slot free (9 KiB before; 199 KiB
  with the rest of this release), room for the vendor templates and
  online updates. The engine's small maps are sorted vectors (same order and results, a fraction of the
  B-tree code), debug log lines are no longer compiled in (they were
  never written), and mbedTLS is a TLS client only, without Wi-Fi
  Enterprise. Sizes per change: `docs/coordinator-profiles.md`.
- **Xiaomi/Aqara devices run zigbee-herdsman-converters' definitions that
  need the `lumi` vendor template**, which the hub refused before
  ("requires template.lumi": they ran on the generic tier): battery,
  voltage, device temperature, power outage count and the other values of
  the Basic 0xFF01/0xFF02 and 0xFCC0 0x00F7 structs (both read for
  definitions with both, e.g. WXKG04LM); WXKG01LM single,
  double (and more) clicks, hold and release (a hold released between two
  ticks of the hub is still a hold); mini switches', wall switches' and
  Opple remotes' clicks (Opple: event mode written at pairing, release
  after a long hold, every button of the model even when the interview
  got only some endpoints); the 0xFCC0 settings (operation
  mode, power outage memory, LED, flip indicator, click mode, …); motion
  sensors' occupancy timeout, illuminance, detection interval and
  sensitivity; a switch's reset or leave announcement is answered as by
  Zigbee2MQTT. 99 of the 178 generated definitions that use `lumi` run;
  the others name what they lack (e.g. `template.lumi.lumi_light`).
  Upgrading: an Opple remote paired before keeps its mode (command or
  event); change it with its `operation_mode` select or Reconfigure, or
  remove the device and pair it again.
- **Sleepy devices get their requests when they poll** (ZRHP, zigbee-rs
  NCP images after 0.1.3). The hub asks an NCP that offers them for its
  reports of its children's data polls (`EVT_CHILD_POLL`) and takes one
  as a frame from the device: seen, awake, and what waits for it
  (configure, reads, binds, settings) goes out at once, the NCP holding it
  for the next poll. A button that polls but rarely sends, like a SONOFF
  SNZB-01, is configured without a press, and gets each request once (one
  the NCP holds for the next poll is not sent again). The reports are
  hints (at most one per child every 2 s, 10 per second in all, only the
  NCP's own children): any frame still sends the queue, as before. NCP
  0.1.3 and EmberZNet are unaffected (`docs/device-support.md` 3.1).
- **API 1.5: the NCP's TX power range.** `network/info` has `tx_power_min`
  and `tx_power_max` when the NCP reports them (zigbee-rs NCP images after
  0.1.3: ESP32-H2/C6, and the MG24 with −24…+20 dBm on its 20 dBm PA);
  `network/set_tx_power` clamps to them and keeps the clamped value, and
  Settings shows the range. The hub sets no TX power of its own: until
  one is set the NCP keeps its default (+8 dBm on the Dongle Max's
  zigbee-rs NCP).
- zigbee-rs crates at master `2c841178` (after NCP 0.1.3, PRs #27 to #35:
  the MG24's `NWK_SET_TX_POWER` and the TX power range, ZRHP ACK-first
  transmission with a line-rate RTO floor, the child poll reports, faster
  polling of sleepy sensors while the network talks to them).

### Fixes

- **A TS011F plug's zero power, current or voltage could be lost** (template
  `tuya_metering_zero_debounce`): a zero held back the 11 s was dropped
  when the next reading came after those 11 s but before the hub's next
  1 s tick. It is published first now.
- **A restore no longer sets a TX power nobody chose.** A backup's
  `tx_power` is the radio's power at the time, and on a network the hub
  formed on EmberZNet without a setting that is 0 dBm: after the Dongle
  Max's move to the zigbee-rs NCP (or any restore of such a backup) the
  NCP ran at 0 dBm until its next reset. A backup of the hub now carries
  the power the operator set (`metadata.internal.zigbee_rs.tx_power`),
  which the restore applies and the hub keeps (its own setting wins);
  otherwise the NCP keeps its default. Backups of the hub from before
  this release cannot tell a set power from a default: their power is not
  applied (set it again with `network/set_tx_power`). Other stacks'
  backups (bellows, zigpy-znp, the ZRHP adapters of Z2M and ZHA) bring
  their configured power, as before.
- **Thread BR board: an H2 left in its ROM loader comes back by itself.**
  After a flash in bridge mode cut short (an interrupted web flasher
  session), the hub found no NCP until `hub ncp reset hard`. Now, when
  the H2 has not answered 10 s after the hub's start, the hub pulses its
  EN once (BOOT released: a normal boot) and logs it; never when it
  answered, after `hub rom`, or over an NCP image being activated. The
  Dongle Max's MG24 was already reset into its application when nothing
  answers (backend detection).
- **ZRHP over a UART: no spurious retransmissions at 115 200 Bd.** The
  link now knows the UART's rate (S3 hub to the H2, Dongle Max to the
  MG24, `hubctl` through a USB-UART bridge, also after a line change): it
  sends ACKs first and holds data while the UART is still busy, and its
  retransmission timeout no longer runs out before the peer could answer
  (about 0.1 s at 115 200 Bd). An NCP's own USB keeps the fixed timeout.
- **No more `BUSY` refusals from a ZRHP NCP under load, and one request at
  a time per device, in order.** The hub sends at most the NCP's
  `max_aps_inflight` APS requests it has not answered yet (16 on the
  zigbee-rs NCP), and to a device one request at a time: the next one
  once the NCP reported the previous one delivered or not (or its confirm
  timed out, 60 s), so the NCP takes the requests to a device in the order
  they were made (on then off, level then colour, Tuya writes), retries
  included, and holds one frame of the hub's for a sleepy device. Before,
  30 reads at once to a sleepy device could overflow the NCP's APS ACK
  table: some were reported not delivered, and their retries arrived out
  of order. Requests to other devices go on. A request waiting for its
  turn has no response timeout (it runs from the delivery, as for a sleepy
  device), so one queued long for a mains device is not sent twice. A
  request the NCP refuses as busy goes back to its place and again shortly
  instead of failing (the `busy` APS counter of `hub/system`), and control
  requests (permit join, removal, groups, GP) never wait for APS ones.
- **The NCP's debug and trace log records are shown.** `network/ncp_log`
  levels 4 and 5 let the NCP send them, but the firmware logs nothing
  below info: they were dropped, yet counted as `forwarded`. They now go
  into the hub's log at info with `D:` or `T:` before their text.

### Tested on hardware

HIL on hub 7032bcc with #120 (0427cdc, 0da8145), zigbee-rs NCP
0.1.4-rc.1, then rc.2:

- Thread BR board (lab S3, 4 MB octal image) with the H2: an H2 left in
  its ROM loader after a flash came back by itself within 10 s of the
  hub's start (logged; no `hub ncp reset hard`); API 1.5, `tx_power_min`
  and `tx_power_max` −24…+20 dBm, set values clamped (30 → 20, −40 →
  −24), the child poll reports negotiated; stable across reboots (crash
  streak 0; the H2 is not reset when it answers); internal heap minimum
  free about 118.7 KB (0.4.2: about 120 KB).
- SONOFF Dongle Max: the MG24 updated to rc.1, then rc.2, through
  `ncp/update`; the +8 dBm default kept across the updates and across a
  backup and restore onto the same network; no NCP reset at the hub's
  start; the sleepy C6 reporting; a read queued for it went out at its
  next poll; a burst of 30 reads to it: 30 of 30 in request order, none
  reported not delivered, no evictions, 8.2 s (rc.1 without #120: 56 not
  delivered, reordered); a mixed burst with groupcasts pipelined (30 of
  30 in 5.7 s).

### Known limitations

- Not run on hardware: an IKEA remote with old firmware (its binding to
  group 901, presses, rejoin; the lab's remote was asleep), the leave
  requests of `devices/remove` and to a removed device that comes back,
  and requests to two unicast devices pipelining (groupcasts were used).
- The 8 MB images (and the OTA image store) have not run on an 8 MB board
  yet. The 4 MB octal image ran with Zigbee on the lab board; the 4 MB
  quad image ran on a 2 MB quad-PSRAM S3 devkit without a radio, so Zigbee
  on a quad-PSRAM board is still untested.
- Resuming a partial interview is tested on the simulated backends only
  (a failing interview step cannot be forced on hardware).
- Migration: host-tested on both simulated backends (ZRHP and EZSP) with
  Zigbee2MQTT and ZHA files. On hardware a Zigbee2MQTT-format import of
  the Dongle Max's own network ran (preview `same`, names applied, devices
  complete); an import onto another radio or network and a ZHA import
  have not. Green Power devices are not imported (commission them again);
  after a change of the coordinator IEEE some devices keep the old trust
  center address (prefer a radio that takes the backup's IEEE); Z2M/ZHA
  per-device settings and external converters are not imported
  (`docs/migration.md`, Limits).
- No hub A/B self-update on the 4 MB dev layout; no SoftAP setup (Wi-Fi
  from the console or the browser console).
- Of the definitions that use Zigbee2MQTT's vendor templates, 58 of 223
  (`tuya`) and 99 of 178 (`lumi`) run; the others (e.g. Tuya and Aqara
  lights, `tuya_light`, `lumi_light`) fall back as before, and the
  device's diagnostics name what they lack.
- An rx-on end device restored or imported from a backup becomes a
  sleepy child of the coordinator (the backup format has no capability).
- A zigbee-rs NCP 0.1.3 or older may keep a stale child table entry for a
  device that moved to another network: backups list it, and a restore
  re-creates it as a partial device (remove it with `devices/remove`).
  NCP 0.1.4 ages such children out and backs up only live ones.
- SONOFF Dongle Max: experimental. Ran on the lab unit: the network,
  joining and interviews, reports, a network backup export and restore
  onto the same network, the hub name and version, a Zigbee2MQTT-format
  import of its own network, the 0.4.1 claim refusals and restore, the
  MG24 firmware update in both directions with the hub on either NCP
  (above). Not yet run: Ethernet, `stock confirm`, the self-update, installation
  through SONOFF's web console, a restore or import onto another radio,
  the recovery claim of 0.4.1. The stock EmberZNet 7.4.5 does not report
  the APS frame counter: its backups have no TCLK counter, and a restore
  gives the APS counter a margin of 2²⁰ (note `counters_unknown`). No
  Green Power; no crash record (`hub/system` `crash` is the S3's); at
  most 8 groups on the hub's endpoint with SONOFF's NCP (its multicast
  table; an IKEA remote's group 901 and group 0 count); if the first
  boot cannot claim SONOFF's `files` partition the hub keeps its data in
  RAM only (the banner says why). Not offered by the web flasher (its
  erase option would wipe SONOFF's firmware): use SONOFF's web console or
  esptool with the two USB parts, after the otadata check.
- SONOFF Dongle Max, while SONOFF's firmware is still in `ota_0` (USB or
  web-console install): a hub image in `ota_1` that fails to boot (e.g. an
  interrupted USB write) makes the bootloader start SONOFF's firmware,
  which reformats the `files` partition. The hub's devices, names,
  automations and settings are lost (the Zigbee network stays in the MG24
  and the devices come back through the NCP import, unnamed). The
  recovery claim and a hub backup bring back the devices and groups;
  names, areas, automations and settings have to be set again.

## 0.4.2 (2026-11-28)

A fix release for 0.4.1, with the Dongle Max's MG24 firmware update and
API 1.4 for the Home Assistant integration, which now has its own
repository. An update keeps all data.

### Highlights

- **Xiaomi (lumi) buttons and sensors finish their interview**, and a
  request to a sleepy device is retried a bounded number of times instead
  of at every wake-up for ever (#109).
- **Automations: the new trigger `reported`** ("received" in the editor)
  fires at every press of a button that reports the same state each time
  (an SOS button's `alarm`, an `action` that reads the same at every
  press), for which `changed` never fired (#110).
- **IKEA remotes with older firmware** (E1524/E1810 and others before
  2.3.075) are bound to group 901, so their presses reach the hub; a
  remote's or button's bindings to the hub are listed on its device page
  (#111).
- **API 1.4**: a network log of joins (also refused ones), rejoins and
  leaves, why a device is unavailable, interview details, the previous
  boot's crash record on the S3 (#112).
- **Security fixes**: no keys in the answers of `network/reset`,
  `network/restore` and `network/import`; another MQTT broker or user
  drops the stored password; removed devices that come back are asked to
  leave again. An explicit "leave network" (Network › New network)
  announces the leave on air; otherwise a zigbee-rs NCP 0.1.3 wipes
  without one. zigbee-rs crates at NCP 0.1.3 (#113).
- **SONOFF Dongle Max**: the hub replaces the MG24's firmware through its
  Gecko bootloader (SONOFF's EmberZNet ⇄ the zigbee-rs NCP; experimental),
  runs on either (EZSP or ZRHP backend), no longer crashes when it probes
  for the zigbee-rs NCP, and shows that NCP's log (#105–#107).
- **The Home Assistant integration moved** to
  [faronov/ha-zigbee-rs-hub](https://github.com/faronov/ha-zigbee-rs-hub)
  (HACS) (#108).

### Upgrading from 0.4.1

- **Data:** an update keeps `nvs` (Wi-Fi, mode, API token) and the hub's
  data, as before. The web flasher has the same entries as for 0.4.1.
- **Home Assistant:** install the integration from
  [faronov/ha-zigbee-rs-hub](https://github.com/faronov/ha-zigbee-rs-hub)
  (HACS › Custom repositories, type Integration), version **0.6.1** or
  later. A copied install: replace `custom_components/zigbee_rs_hub` with
  the one HACS installs and restart Home Assistant. The domain is the
  same, so config entries, devices and entities are kept (steps in its
  README).
- **Update the NCP to zigbee-rs NCP 0.1.3**
  ([ncp-v0.1.3](https://github.com/faronov/zigbee-rs/releases/tag/ncp-v0.1.3)):
  on the Thread BR board, flash the H2 with the web flasher (entry
  "Espressif Thread Border Router board, H2: ZRHP NCP"). It fixes the H2's
  RSSI (reported 10 dB low) and LQI (about 32 low), the secured rejoin of
  sleepy children, and wipes the NCP before a restore without a Leave on
  air. A Dongle Max running the zigbee-rs NCP takes that release's
  `efr32mg24-ncp-sonoff-dongle-m.gbl` through Settings › Zigbee radio
  firmware (MG24); the web flasher cannot reach the MG24.
- **Button automations that never fired:** edit the rule and choose the
  trigger "received" (`reported`) instead of "changed". Rules with
  `reported` or "changed to" are format 2: older firmware refuses them.
- **MQTT:** after changing the broker host or the user name, enter the
  password again.
- **API clients** that kept `backup` from the answers of `network/reset`,
  `network/restore` or `network/import`: fetch the file with the request
  named in `kept` (`network/backup/replaced` or `network/backup/last`).
- **tbr-bridge 0.2.7** (bridge mode): no functional change; rebuilt, its
  bytes differ from 0.2.6.

### New

- **Dongle Max: the MG24's firmware can be replaced from the hub**
  (experimental, run on the lab Dongle Max in both directions). Settings › Zigbee radio
  firmware (MG24) uploads a GBL file and flashes it through the MG24's
  Gecko bootloader, from the ESP32, without USB: SONOFF's EmberZNet NCP by
  the zigbee-rs ZRHP NCP, and back. The image is checked first (never one
  that would write the bootloader, an encrypted or compressed one, or a
  damaged one); the network is backed up with its keys and kept on the hub
  before anything is written; after the flash the hub restarts on the new
  firmware and puts the network back, under the same coordinator IEEE, so
  the devices keep working without pairing again. A failed or interrupted
  flash leaves the MG24 in its bootloader, which is never written: the hub
  starts anyway, says so and flashes again. Images without an
  application (an NV clear) write data only, leave the MG24's application
  running and restore nothing: the kept network waits for the next
  application image. The way back to SONOFF's firmware (an NV clear,
  then SONOFF's GBL, with their checksums) is in `docs/dongle-max.md`. The
  zigbee-rs NCP for the Dongle-M: `efr32mg24-ncp-sonoff-dongle-m.gbl` of
  zigbee-rs `ncp-v0.1.3`.
- **Dongle Max: the hub runs on either NCP firmware.** The image carries
  both coordinator backends (EZSP and ZRHP); at boot it asks the MG24
  which firmware it runs (setting `auto`, the default; `ezsp` or `zrhp` to
  fix it). `hub` on the console and `ncp/update/status` show what answered.
- **Dongle Max: `mg24 ezsp info` shows the custom EUI-64 and CTUNE
  tokens** (bring-up boot): whether the coordinator IEEE is the chip's own,
  and the crystal tuning, before the firmware is replaced.
- `network/backup` takes `keep`: the backup is also kept on the hub as a
  replaced network's (`network/backup/replaced`), whatever backend runs
  later.
- **The zigbee-rs NCP's log in the hub's log** (ZRHP backend). The hub
  now lets the NCP send its log: the records it kept since its reset
  (crystal tuning, where its IEEE comes from, NV state) and the ones after
  go into the hub's log (`hub/logs`, the console) as `ncp`, up to info by
  default, rate-limited. `network/ncp_log` (and `ncp log on|off|level <n>`
  on the Dongle Max console) sets the level, kept across restarts;
  `network/diagnostics` shows it with its counters, and whether the NCP
  keeps an EmberZNet backup's hashed link key root (`ezsp_hashed_tclk`).
- zigbee-rs crates at master `cb9b5c0e` (zigbee-rs NCP 0.1.3, PRs #22 to
  #26: restored EmberZNet devices are admitted by the zigbee-rs NCP's
  Trust Center; late LOG credit is delivered at once; `NWK_LEAVE_RESET`
  flags bit2, the Leave on air only when asked; `SEC_DERIVE_EZSP_KEY`).
- `network/reset` takes `leave` (Network › New network: "announce the
  leave on air"): the coordinator broadcasts a NWK Leave before the wipe,
  for an explicit "leave network". Without it (the default, and always
  before a restore or an import) the wipe is local on zigbee-rs NCP 0.1.3
  and later: the old network's routers keep the coordinator, so its kept
  backup can still be restored. Older zigbee-rs NCPs and EmberZNet always
  broadcast it.
- **Automations: a trigger at every press of a button that reports a
  state.** An SOS button's `alarm`, or an `action` sensor that reads
  `emergency` at every press, reports the same value each time, and a
  `changed` trigger never fired for it. The new state trigger `reported`
  ("received" in the editor, picked for `action`, `alarm` and `sos`
  sensors) fires at every value the device sends on its own (a report, a
  command, a Tuya data frame, a GP frame), of the value given; never at a
  read (the refresh after a restart, a poll), the answer to the hub's Tuya
  query or DP write (for 10 s, whatever the command: TS0601 devices send
  their own changes as dataResponse too), a value the hub set (a
  command's completion) or a restored state. An IAS Zone alarm counts when
  its bit is set and nothing else changed (not at a battery-low or tamper
  notification, nor when it clears); a notification sent again counts
  once. `changed` takes a value too ("changed to"). Rules that use either
  are format 2 (`v`): older firmware refuses them, other rules stay format 1.

### Security

- **No keys in the answers of `network/reset`, `network/restore` and
  `network/import`.** They carried the replaced network's automatic
  backup, network key and link keys included, to whoever made the
  request (with an API token), also in their error frames. They now
  carry `previous_backup`, a summary without keys (extended PAN ID, PAN
  ID, channel, devices, link keys, NWK and APS frame counters) and the
  request that returns the kept file (`network/backup/replaced` or
  `network/backup/last`): keys leave the hub only through the backup
  requests. The web UI fetches the file from there and offers it as
  before; `hubctl import` prints the summary. Clients that saved `backup`
  from these answers must fetch it with the request named in `kept`.
- **MQTT: another broker host or user name drops the stored password.**
  `mqtt/config/set` kept the password when only the host or the user name
  changed, so the hub sent it to whatever broker was set next. Now it goes
  unless the same request gives one (the settings form sends it only when
  typed: enter it again after changing the broker or user).
- **Removed devices are asked to leave again when they come back.** A
  device removed with `devices/remove` that still holds the network key is
  admitted again on its next secured rejoin (by EmberZNet, and by the
  zigbee-rs NCP since 0.1.3), and the hub took it back. Now, heard again
  while joining is closed (a rejoin, its announcement, a frame), it is
  asked to leave again (at most once a minute), stays removed, and a
  `removed_device_back` event (topic `network`) says so. Pairing it again
  while joining is open brings it back. The removal's leave request also
  reaches sleepy devices now (it waited for a wake-up that never came, as
  the device was gone). Only a new network key keeps a device out for
  good: `docs/device-support.md`, `devices/remove`.

### Home Assistant

- **The integration has its own repository,
  [faronov/ha-zigbee-rs-hub](https://github.com/faronov/ha-zigbee-rs-hub),
  and installs and updates through HACS** (HACS › Custom repositories,
  type Integration). Its version 0.6.1 is 0.6.0 with the new links (no
  functional change). The domain stays `zigbee_rs_hub`: a copied install
  moves to HACS without losing its config entry, devices or entities (the
  steps and a table of integration versions and hub firmware are in its
  README). `integrations/home-assistant` is gone from this repository; the
  release notes name the integration version to use.
- **API 1.4: what the integration's events, logbook, repairs and health
  need** (`docs/device-support.md` 14). A network log of joins (admitted
  or refused, and why: joining closed), rejoins, Device_annce frames and
  leaves, on both backends: `network/events` and the event
  `device_network` (the ZRHP backend now passes on refused joins and
  leaves too: a NWK leave without the rejoin flag, a parent's report or a
  trust center removal makes the device unavailable, `left`; a child the
  NCP dropped after a timeout, often a router that now routes through
  others, is only logged, `aged_out`, and keeps its host store record,
  which the import's inventory reads). The web UI lists it on the Network card
  ("Network log"): a device that "blinks then stops" shows its join
  attempts there. Device records gain `logical_type`, `rx_on_when_idle`,
  `rejoins`, `announces`, `leaves`, every `unavailable_reason` (`left`,
  `no_response`, `timeout`) with `unavailable_since`, and for a partial
  interview `interview_since`, `interview_failed` and `interview_quirk`;
  a reinterview sends `device_updated` at once. `hub/system` has a
  `boot_id` and, on the S3, the previous boot's `crash` (panic message,
  ESP-IDF panic record, crash streak). New events: `hub_updated` for the
  NCP session's `hub/info` fields (and `ncp_log` in `maintenance`),
  `definition_missing` (no catalog definition, or only refused ones),
  `topology_updated` (a new network map to fetch: maps up to 96 KiB are
  kept for every client, no longer 8 KB with every other result),
  `mqtt_status`; binding
  records say `queued` while a read waits for a sleeping device.
  `hubctl --sim --sim-devices serve` takes `sim/join`, `sim/announce`
  and `sim/leave` requests and `--sim-crash`, for the integration's tests.

### Fixes

- **Automations' run times were "20784 d ago"** when the hub started before
  its clock was set (SNTP): runs were timed on the clock from power-on,
  the page measured them against Unix time. They are now API times like
  `last_seen` (trace `time`, `last_run`), Unix time once the clock is set,
  runs from before it too.
- **Old Xiaomi buttons and sensors finish their interview.** A WXKG01LM
  (`lumi.sensor_switch`) stayed at "interviewing: basic_0" or
  "active_endpoints" for ever: it answers the interview's requests poorly,
  and each request was sent again at every frame from the device, without
  end. Now, as zigbee-herdsman and zigpy do, the model the device reports
  unasked completes the interview: the WXKG01LM and the MCCGQ01LM
  (`lumi.sensor_magnet`) get their endpoints from zhaquirks' signatures as
  soon as a request of their interview has failed once, other `lumi.`
  models when a step finally fails; the missing identity is filled in
  (LUMI, code 0x1037, a sleepy end device on battery) and the interview
  ends `partial`, with `interview_quirk: "lumi"` in `devices/diagnostics`;
  the next rejoin resumes the real interview. The button's presses (reports
  of its On/Off client cluster) fire the `action` event (`off` pressed, `on`
  released). Xiaomi devices get no binds or reporting a definition does not
  ask for, and their Basic 0xFF01/0xFF02 structs are accepted with any
  manufacturer code and with the malformed lengths they come with.
  Battery, voltage and the single/double/hold clicks need
  zigbee-herdsman-converters' `lumi` template, not in this firmware yet.
  If a button stays stuck, hold it until its LED blinks: it rejoins and
  reports its model.
- **Sleepy devices: retries are bounded, and any frame wakes the queue.**
  A request to a sleeping device that timed out went back into its queue
  as new, so a step the device never answers was retried at every wake-up
  for ever. Now its tries count across wake-ups: 6 for the Node
  descriptor, 2 for the endpoint list, a Simple descriptor and each Basic
  attribute, 3 for anything else; then the step is skipped (the interview
  ends `partial` and resumes at the next rejoin), a bind fails and a
  binding table read ends with its error instead of "reading…". A
  device's Device_annce and its rejoin now send what waits for it (they
  only resumed the interview), and after a rejoin under a new short
  address what waited goes to the new one (also when a frame with its IEEE
  shows the new address). A binding or group request no longer shows
  "until it wakes" after it was sent. The web UI says "press a button on
  the device to wake it" while a sleepy device's interview or binding
  table read waits.
- **IKEA remotes with old firmware reach the hub.** An E1524/E1810 TRADFRI
  remote (also E1743, E1766, E1841) before firmware 2.3.075 can only be
  bound to a group, and sent its presses to a group the hub was not in.
  As zigbee-herdsman-converters does, configure now binds its On/Off to
  group 901 and the hub endpoint joins 901 and 0x0000 (where an unbound
  remote sends, so a press also sends a bind that waited for it); its
  groupcasts fire its `action` events. Newer firmware is bound to the hub
  as before. The hub endpoint's groups for devices (also a definition's
  `configure: group`) are joined again after an NCP reset or a restore,
  on both NCPs, and when a Zigbee2MQTT/ZHA migration imports the remote;
  they count toward the EZSP multicast table, and a full table stops the
  joins (`TABLE_FULL`) until a group is left.
- **A remote's or button's bindings to the hub are listed** (Bindings in
  the device page, `bindings/list`): configure binds its client clusters
  (a SONOFF SNZB-01's On/Off) to the hub endpoint, and the record now
  shows them once the device confirmed them, so a button whose presses do
  not arrive shows whether it is bound.
- **Basic attributes are read one per request** (identity first), as
  zigbee-herdsman does: some devices do not answer a read of several. A
  failed optional attribute (power source, versions, date code, build ID)
  no longer makes the interview partial, and a Default Response instead of
  the answer no longer stalls it. The manufacturer, model and versions are
  also taken from any Basic report or read answer when the interview has
  not got them (strings end at a NUL); a device whose endpoint list is
  unknown gets stub endpoints from the frames it sends.
- Settings › Hub: the time zone field's example is the browser's own
  zone.
- **Dongle Max: the hub no longer crashes when it asks the MG24 for the
  zigbee-rs NCP.** The probe ran the ZRHP link driver on a stack smaller
  than the driver needs (its thread entry reserved 16 KB for code it never
  ran), so the check after flashing the zigbee-rs NCP, and every boot
  after it, crashed the hub. The driver's entry now takes 720 bytes and
  the probe runs it as the hub's own ZRHP backend does. A ZRHP probe or
  backend that crashes the hub at two boots in a row is now skipped: the
  hub starts without it (UART parked), says why, and stays reachable to
  flash another image; after 10 minutes without a crash the next boot
  tries ZRHP once more, and a hub update starts afresh.
- **Dongle Max: `mg24 bootloader` shows the whole menu.** The bootloader
  prints its menu by itself on entry; the wait for the menu after the
  newline stopped at that first copy and cut the second one short.
- **Dongle Max: the zigbee-rs NCP's boot log reaches the hub's log.** The
  hub reset the MG24 at every start, so the records the NCP kept from its
  own reset were lost, among them the NV it erased at its first boot after
  a flash and where its crystal tuning and IEEE come from. A zigbee-rs
  NCP that runs and answers is no longer reset when the hub starts; any
  other NCP is, as before.
- **LQI and RSSI after a hub restart are marked as old.** Devices showed
  the LQI and RSSI kept from before the restart as if measured. The device
  record now has `link_stale: true` until the device's next frame, and the
  web UI shows no LQI or RSSI meanwhile.
- **EZSP: a restore after a hub restart starts above the NCP's frame
  counters.** When the hub restarted between leaving a network and
  restoring a backup, the restore started from the backup's counters
  alone; the counters the EmberZNet NCP still reports are now floors, as
  without the restart.

### Tested on hardware

HIL on main 227471ad (2026-11-28):

- Thread BR board (lab S3, 4 MB octal image; the H2 updated to zigbee-rs
  NCP 0.1.3 with the web flasher, as above): the network resumed with the
  same PAN ID and extended PAN ID; rejoins and announcements in
  `network/events`; the API 1.4 fields, `topology_updated`, the crash
  record, no keys in a restore's answers; `min_free` about 120 KB, as
  with 0.4.1; stable across reboots.
- SONOFF Dongle Max: the hub image installed; the MG24 updated to the
  zigbee-rs NCP 0.1.3 GBL through the hub (`ncp/update`: XMODEM, 3,612
  blocks, none resent, about 52 s, the network kept); no NCP reset at the
  hub's start; the NCP's log in the hub's log; a `reported` trigger fired
  on a real report; the way back (NV clear, SONOFF's stock EmberZNet, the
  network restored, the sleepy C6 rejoining secured) and to 0.1.3 again.

### Known limitations

- Not run on hardware: binding an IKEA remote with old firmware to group
  901 (no such remote in the lab) and the leave requests of
  `devices/remove` and to a removed device that comes back.
- After the H2 was flashed, a session left in its ROM loader (e.g. an
  interrupted web-flasher session) makes the hub find no NCP: the hub
  does not reset the H2 at its start. Run `hub ncp reset hard` on the
  console or power-cycle the board (a fix is planned for the next
  release).
- The 8 MB images (and the OTA image store) have not run on an 8 MB board
  yet. The 4 MB octal image ran with Zigbee on the lab board; the 4 MB
  quad image ran on a 2 MB quad-PSRAM S3 devkit without a radio, so Zigbee
  on a quad-PSRAM board is still untested.
- Resuming a partial interview is tested on the simulated backends only
  (a failing interview step cannot be forced on hardware).
- Migration: host-tested on both simulated backends (ZRHP and EZSP) with
  Zigbee2MQTT and ZHA files. On hardware a Zigbee2MQTT-format import of
  the Dongle Max's own network ran (preview `same`, names applied, devices
  complete); an import onto another radio or network and a ZHA import
  have not. Green Power devices are not imported (commission them again);
  after a change of the coordinator IEEE some devices keep the old trust
  center address (prefer a radio that takes the backup's IEEE); Z2M/ZHA
  per-device settings and external converters are not imported
  (`docs/migration.md`, Limits).
- No hub A/B self-update on the 4 MB dev layout; no SoftAP setup (Wi-Fi
  from the console or the browser console).
- Definitions that need Zigbee2MQTT's vendor templates `tuya` or `lumi`
  are not run yet: TS011F devices for which Zigbee2MQTT picks
  `TS011F_plug_2`/`_3`, multi-gang strips and DIN relays use
  `TS011F_plug_1`, marked **approx.**; Xiaomi devices have no battery,
  voltage or single/double/hold clicks.
- An rx-on end device restored or imported from a backup becomes a
  sleepy child of the coordinator (the backup format has no capability).
- A zigbee-rs NCP (the Thread BR board's H2) may keep a stale child table
  entry for a device that moved to another network: backups list it, and
  a restore re-creates it as a partial device (remove it with
  `devices/remove`; a fix is tracked).
- SONOFF Dongle Max: experimental. Ran on the lab unit: the network,
  joining and interviews, reports, a network backup export and restore
  onto the same network, the hub name and version, a Zigbee2MQTT-format
  import of its own network, the 0.4.1 claim refusals and restore, the
  MG24 firmware update in both directions with the hub on either NCP
  (above). Not yet run: Ethernet, `stock confirm`, the self-update, installation
  through SONOFF's web console, a restore or import onto another radio,
  the recovery claim of 0.4.1. The stock EmberZNet 7.4.5 does not report
  the APS frame counter: its backups have no TCLK counter, and a restore
  gives the APS counter a margin of 2²⁰ (note `counters_unknown`). No
  Green Power; no crash record (`hub/system` `crash` is the S3's); at
  most 8 groups on the hub's endpoint with SONOFF's NCP (its multicast
  table; an IKEA remote's group 901 and group 0 count); if the first
  boot cannot claim SONOFF's `files` partition the hub keeps its data in
  RAM only (the banner says why). Not offered by the web flasher (its
  erase option would wipe SONOFF's firmware): use SONOFF's web console or
  esptool with the two USB parts, after the otadata check.
- SONOFF Dongle Max, while SONOFF's firmware is still in `ota_0` (USB or
  web-console install): a hub image in `ota_1` that fails to boot (e.g. an
  interrupted USB write) makes the bootloader start SONOFF's firmware,
  which reformats the `files` partition. The hub's devices, names,
  automations and settings are lost (the Zigbee network stays in the MG24
  and the devices come back through the NCP import, unnamed). The
  recovery claim and a hub backup bring back the devices and groups;
  names, areas, automations and settings have to be set again.

## 0.4.1 (2026-11-27)

A fix release for 0.4.0: an interview that ended partial finishes when the
device rejoins, backups restore routers as routers and no longer roll the
frame counters back on the Dongle Max, and the Dongle Max can take its
storage back after SONOFF's firmware reformatted it. Same boards, images
and web flasher entries as 0.4.0; an update keeps all data.

### Fixes

- **A partial interview resumes when the device rejoins.** A device whose
  interview ended `partial` (a descriptor or Basic read failed or timed out,
  e.g. a router busy right after its join) stayed so until
  `devices/reinterview` was called by hand. Now its next rejoin or
  Device_annce (the moment a sleepy device is awake) resumes the interview
  asking only the answers it lacks (e.g. just the Node descriptor of a
  device whose endpoints were read), so a failure then loses nothing it
  knew; the user's names and settings stay. Works on both coordinator
  backends. A device that keeps failing is retried at most 5 times per hub
  run, the first at once, then no sooner than 10, 20, 40 and 80 min after
  the previous try, however often it announces; a complete interview is
  never repeated. `devices/diagnostics` counts the resumptions
  (`interview_resumes`). A join and the Device_annce of the same rejoin no
  longer send each interview request twice, and an Active_EP_rsp with an
  error status now makes the interview partial (it was taken as a device
  without endpoints).
- **Dongle Max: a refused storage claim says why, and the hub's region
  can be claimed again after SONOFF's firmware reformatted it.** Every
  refusal of `storage/claim` (and of the first boot's claim) now has a
  code and a message, in the request's error and in `storage/status`
  `last` (now `{"code", "message"}`); 0.4.0 refused the claim after such
  a reformat without a word. That state (the hub's claim recorded in NVS,
  which every boot that finds the region the hub's now writes if it is
  missing; SONOFF's new file system over the hub's data; the claim's copy
  of SONOFF's files intact) is shown as `reformatted` in `storage/status`
  and in the RAM-only banner, and `storage/claim` with `"recover": true`
  (console `files recover confirm`; Settings › Storage asks for it)
  claims the region again, keeping the copy of SONOFF's original files
  for `stock confirm`. The hub restarts with an empty store, takes the
  MG24's network and imports its devices; the most recent hub backup
  restored onto it brings back its groups and devices (not names or
  automations: `docs/dongle-max.md`, "Recovery after SONOFF's firmware
  reformatted `files`"). Make the first update a self-update: the
  bootloader's fallback is then a hub image, not SONOFF's firmware.
- **EZSP: a backup restored over its own running network no longer rolls
  the frame counters back.** The restore started from the backup's NWK
  and APS frame counters plus 10 000; the coordinator sends thousands of
  frames a day, so a backup a day or two old made the devices drop its
  frames. It now starts from the NCP's own counters when they are higher
  (read before the network is left; note `floor_raised`), and a stored
  network whose counters the NCP does not report gets a margin of 2²⁰
  (note `counters_unknown`). A zigbee-rs NCP (ZRHP) already started above
  the counters it used.
- **EZSP: after a restore the NCP resumes above the frame counters used
  before it, and the report says where.** EmberZNet stores the counters a
  restore writes truncated to 4096 and resumed from there at the
  restore's reset (lab unit, 7.4.5: `nwk_fc_start` 96 058 reported,
  94 208 in use): up to 4095 below the intended margin, and below the
  counters the restored network had already sent (devices drop such
  frames). The start is now on a 4096 boundary and the NCP is reset a
  second time: the session after that reset starts above every counter
  used before (lab Dongle Max: start 110 592 written, the NCP resumed at
  118 785), and `nwk_fc_start`/`aps_fc_start` are read back then. The
  short session between the two resets may still reuse a few counters
  (its many-to-one route requests and link status only).
- **Backups restore routers as routers.** A zigbee-rs NCP (the Thread BR
  board's H2) lists a router that joined directly through the coordinator
  as its child, and `network/backup` wrote it so (`is_child`). Restoring
  that backup made the router a sleepy end-device child: the NCP held
  every frame to it for a poll a router never sends (seen on hardware: the
  interview hung, ZCL requests got no APS ACK, `devices/remove` never
  reached it). New backups write such a router as a plain device (as
  zigpy and Zigbee2MQTT mean `is_child`), and a restore or import of an
  older file gives no child entry to a device the hub knows as a router
  (its node descriptor) or the file lists as one (`type: "router"`), on
  both backends. End devices stay children.

### Upgrading from 0.4.0

- **Data:** an update keeps `nvs` (Wi-Fi, mode, API token) and the hub's
  data (`hubdata` on the S3, the claimed `files` region on the Dongle
  Max), as from 0.3.0 to 0.4.0. The web flasher has the same entries as
  for 0.4.0.
- **Make a new backup after the update** (Settings › Backup). A backup
  made by 0.4.0 or earlier on the Thread BR board lists routers that
  joined directly through the coordinator as children. 0.4.1 restores
  such a file correctly onto a hub that knows those devices as routers
  (e.g. the same hub, its devices interviewed); restored onto an empty
  hub, such a router would still become a sleepy child.
- **Frame counters on restore:** a restore starts the network's frame
  counters from the higher of the backup's and the NCP's own counters,
  plus a margin (10 000; 2²⁰ for a counter the NCP stores but does not
  report, note `counters_unknown`). The NCP's counters count on EZSP
  since 0.4.1 (note `floor_raised`); a zigbee-rs NCP already kept them.
  On EZSP the start is rounded up to a multiple of 4096 and the NCP
  resumes above it after the restore's second reset, so the reported
  `nwk_fc_start` is higher than with 0.4.0. An older backup restored
  onto the same network is therefore safe. A restore
  onto another radio cannot know what the old coordinator sent after the
  backup: take the backup last and do not run the old coordinator again.
- **SONOFF Dongle Max:** download a hub backup (Settings › Backup) before
  every update over USB or through SONOFF's web console, and prefer the
  hub's self-update (Settings › Hub firmware; the first one with *Replace
  SONOFF's firmware* ticked): the bootloader's fallback is then a hub
  image, not SONOFF's firmware, which would reformat the hub's region. If
  that happened (`storage/status` and the banner say `reformatted`):
  [Recovery after SONOFF's firmware reformatted `files`](https://github.com/faronov/zigbee-rs-hub/blob/hub-v0.4.1/docs/dongle-max.md#recovery-after-sonoffs-firmware-reformatted-files).
- **Home Assistant:** integration **0.6.0** as in 0.4.0 (unchanged).
  **tbr-bridge 0.2.6** as in 0.4.0 (unchanged, the same bytes).

### Tested on hardware

- Thread BR board (lab S3, zigbee-rs NCP on the H2): install, devices,
  `interview_resumes` in `devices/diagnostics`, a backup (an end device
  listed as a child) and a `network/restore` of a fresh backup.
- SONOFF Dongle Max (stock EmberZNet 7.4.5): the new `storage/status`
  fields, the claim refusals `confirm_required` and `already_claimed`; a
  restore over its own network: start 110 592 written, the NCP resumed at
  118 785 after the second reset (one 4096 step above the model, the safe
  side), its counter at or above the start 1 and 5 min later, a sleepy
  end device (C6) reporting and answering reads after it, a normal reboot
  resuming ahead.

### Known limitations

- The 8 MB images (and the OTA image store) have not run on an 8 MB board
  yet. The 4 MB octal image ran with Zigbee on the lab board; the 4 MB
  quad image ran on a 2 MB quad-PSRAM S3 devkit without a radio, so Zigbee
  on a quad-PSRAM board is still untested.
- Resuming a partial interview is tested on the simulated backends only
  (a failing interview step cannot be forced on hardware).
- Migration: host-tested on both simulated backends (ZRHP and EZSP) with
  Zigbee2MQTT and ZHA files. On hardware a Zigbee2MQTT-format import of
  the Dongle Max's own network ran (preview `same`, names applied, devices
  complete); an import onto another radio or network and a ZHA import
  have not. Green Power devices are not imported (commission them again);
  after a change of the coordinator IEEE some devices keep the old trust
  center address (prefer a radio that takes the backup's IEEE); Z2M/ZHA
  per-device settings and external converters are not imported
  (`docs/migration.md`, Limits).
- No hub A/B self-update on the 4 MB dev layout; no SoftAP setup (Wi-Fi
  from the console or the browser console).
- Definitions that need the vendor template `tuya` are not run yet
  (TS011F devices for which Zigbee2MQTT picks `TS011F_plug_2`/`_3`,
  multi-gang strips, DIN relays): they use `TS011F_plug_1`, marked
  **approx.**, and the device's diagnostics name Zigbee2MQTT's definition.
- An rx-on end device restored or imported from a backup becomes a
  sleepy child of the coordinator (the backup format has no capability).
- A zigbee-rs NCP (the Thread BR board's H2) may keep a stale child table
  entry for a device that moved to another network: backups list it, and
  a restore re-creates it as a partial device (remove it with
  `devices/remove`; a fix is tracked).
- SONOFF Dongle Max: experimental. Ran on the lab unit: the network,
  joining and interviews, reports, a network backup export and restore
  onto the same network (0.3.0; the joined sensor kept working), the hub
  name and version, a Zigbee2MQTT-format import of its own network, the
  0.4.1 items above. Not yet run: Ethernet, `stock confirm`, the
  self-update, installation through SONOFF's web console, a restore or
  import onto another radio, the recovery claim of 0.4.1 itself (it needs
  a region SONOFF's firmware reformatted; host-tested, also with real
  LittleFS). The stock EmberZNet 7.4.5 does not report the APS frame
  counter: its backups have no TCLK counter, and a restore gives the APS
  counter a margin of 2²⁰ (note `counters_unknown`). No Green Power, no
  MG24 firmware update; at most 8 groups on the hub's endpoint (the NCP's
  multicast table); if the first boot cannot claim SONOFF's `files`
  partition the hub keeps its data in RAM only (the banner says why). Not
  offered by the web flasher (its erase option would wipe SONOFF's
  firmware): use SONOFF's web console or esptool with the two USB parts,
  after the otadata check.
- SONOFF Dongle Max, while SONOFF's firmware is still in `ota_0` (USB or
  web-console install): a hub image in `ota_1` that fails to boot (e.g. an
  interrupted USB write) makes the bootloader start SONOFF's firmware,
  which reformats the `files` partition. The hub's devices, names,
  automations and settings are lost (the Zigbee network stays in the MG24
  and the devices come back through the NCP import, unnamed). The
  recovery claim and a hub backup bring back the devices and groups;
  names, areas, automations and settings have to be set again.

## 0.4.0

### Highlights

- **Migration from Zigbee2MQTT and ZHA without pairing again.** The hub
  restores the network (key, PAN, channel, frame counters) from the
  source's backup and takes the devices from its records: they appear at
  once with their names, areas and entities, and nothing is sent to them
  until they are heard from (with the same coordinator IEEE their
  configuration is kept; on another radio they are configured again).
  Three ways in, each with a preview first (`network/import/preview`; the
  running network's backup is kept before an apply):
  - web UI: Settings › *Migrate from Zigbee2MQTT or ZHA* (reads Z2M's
    `database.db`, `coordinator_backup.json` and names in the browser);
  - Home Assistant: the admin services `zigbee_rs_hub.import_from_zha`
    (ZHA's `zigbee.db` with HA's names and areas; apply refused while ZHA
    runs) and `zigbee_rs_hub.copy_names_areas` (names and areas from ZHA or
    Zigbee2MQTT devices);
  - `hubctl import z2m DIR` / `hubctl import zha zigbee.db`.

  Both backends (the Thread BR board's zigbee-rs NCP and the Dongle Max's
  EmberZNet NCP). Never run the old coordinator again on that network.
  What carries over and the limits: `docs/migration.md`.

### Fixes

- **MQTT: why the broker refused the bridge.** `mqtt/status` `last_error`
  now says `connection refused: not authorized`, `bad user name or
  password` or `the broker closed the connection after CONNECT (it may
  require a user name and password)` instead of `disconnected`, and the
  web UI points to a Home Assistant user or the Mosquitto add-on's logins
  when an anonymous client is refused (the add-on does not accept
  anonymous clients; checked against it). A password without a user name
  is no longer sent (MQTT 3.1.1 forbids it).
- **Dongle Max: hub version.** `hub/info` `name` carries the image's
  version (0.3.0 said `zigbee-rs-hub 0.2.0`), and the Home Assistant
  integration reads the version from the name on every board (the Dongle
  Max's hub device had no software version).
- **Tuya TS011F plugs get their definition** (`TS011F_plug_1` and its white
  labels, e.g. NEO NAS-WR01B for `_TZ3000_gjnozsaz`): the hub implements
  the vendor template `tuya_metering_zero_debounce` they need. As in
  Zigbee2MQTT, a zero power, current or voltage reading is published only
  if it stands for about 11 s (spurious zeros are dropped), and power is 0
  while the plug is off. TS011F devices for which Zigbee2MQTT picks a
  definition that needs template `tuya` (not implemented yet:
  `TS011F_plug_2`/`_3`, multi-gang strips, DIN relays) use `TS011F_plug_1`
  meanwhile, marked **approx.** on the device card and page (the tooltip
  names Zigbee2MQTT's definition and what it needs; `definition_approximate`
  in the device record and diagnostics). The definitions a device could
  not run stay with it across restarts and are checked again, shard by
  shard, after a catalog update or a firmware that gains the feature.
  After the update
  use Find definition on the device page (or Catalog › Fetch missing
  definitions) to fetch it.
- **A removed device stays removed.** A device removed with
  `devices/remove` (with or without `force`) that the coordinator still
  listed came back at the next hub restart or NCP reset, as a partial
  device without a name (the hub imports the devices the NCP knows). The
  removal now purges the NCP's tables (ZRHP: the NCP's Trust Center record
  and link key, `TBL_INVALIDATE`, and the host store's device record;
  EZSP: an APS Remove-Device to a router, the device's key table entry),
  and the hub remembers the last 64 removed devices so that the NCP's
  child or neighbor entries (kept until the device ages out) do not bring
  them back. A removed device that joins or announces itself again is
  added as before. Forming, resetting or restoring the network forgets
  them. Checked on hardware: a force-removed sensor stayed removed after
  an NCP hard reset and a hub reboot.
- **Find definition no longer says "the catalog has no definition" for a
  definition the firmware cannot run.** Catalog definitions that need a
  feature the hub lacks (a vendor template, e.g. every Tuya TS011F plug
  definition in 0.3.0) were dropped without a word, so such devices stayed
  generic for no visible reason. The hub now names them: Find definition
  says which definition matched and what it needs, and the device's
  diagnostics list it (`catalog_refused`).
- A definition fetched from one catalog shard no longer keeps a better one
  from a later shard out (a device's keys span several shards).
- A catalog shard or definition shared by several devices is no longer
  checked or fetched for the first of them only: uploading it for one
  device does not end the check of the others.

### Other changes

- **Web UI: tabs in a sidebar.** On screens 900 px wide or more the tabs
  are a sidebar on the left; on phones a menu button (☰, with the open
  tab's title) opens them over the page (a tab, Escape or a tap on the
  dimmed page closes it). No horizontal scroll at 320 px any more (the
  device grid overflowed there).
- **Device cards: status at the top.** Battery, LQI, RSSI, last seen and
  power source sit right under the card's title, in the device page's
  order, in the same place on every card (they were under the entities).
- **Device diagnostics in the web UI.** The device page's **Diagnostics**
  button shows what the device reported (manufacturer, model ID,
  application, stack and HW version, SW build ID, date code, ZCL version,
  power source, logical type, endpoints with their clusters) and what the
  hub made of it (definition and its layers, catalog definitions this
  firmware cannot run, unknown attributes, Tuya DPs), with **Copy JSON**
  and **Download JSON** (`zigbee-rs-hub-diagnostics-<IEEE>.json`: the
  record, entities, states and `devices/diagnostics`, as Home Assistant's
  "Download diagnostics"). A module loaded on the first click.
- Internal: every firmware crate pins esp-idf-svc 0.53.0 (the MQTT error
  reporting reads its event layout). The zigbee-herdsman-converters parity
  test also resolves the definitions that need features the hub lacks,
  with every feature, and lists them by feature.

### Upgrading from 0.3.0

- **Data:** an update keeps `nvs` (Wi-Fi, mode, API token) and `hubdata`
  (devices, settings, network backup), as from 0.2.0 to 0.3.0. The web
  flasher has the same entries as for 0.3.0 (standard images, the
  Developer edition, the Dongle Max listed without an install button).
- **Home Assistant:** integration **0.6.0** (`integrations/home-assistant`):
  the migration services above and the hub version read from the name.
- **tbr-bridge 0.2.6** (the S3 app for bridge mode on Espressif's stock
  layout): no functional change (esp-idf-svc pinned). Its image no longer
  carries a build time, so later releases rebuild it byte for byte and it
  keeps its version until its code changes.

### Known limitations

- The 8 MB images (and the OTA image store) have not run on an 8 MB board
  yet. The 4 MB octal image ran with Zigbee on the lab board; the 4 MB
  quad image ran on a 2 MB quad-PSRAM S3 devkit without a radio, so Zigbee
  on a quad-PSRAM board is still untested.
- Migration: host-tested on both simulated backends (ZRHP and EZSP) with
  Zigbee2MQTT and ZHA files. On hardware a Zigbee2MQTT-format import of
  the Dongle Max's own network ran (preview `same`, names applied, devices
  complete); an import onto another radio or network and a ZHA import
  have not. Green Power
  devices are not imported (commission them again); after a change of the
  coordinator IEEE some devices keep the old trust center address (prefer
  a radio that takes the backup's IEEE); Z2M/ZHA per-device settings and
  external converters are not imported (`docs/migration.md`, Limits).
- No hub A/B self-update on the 4 MB dev layout; no SoftAP setup (Wi-Fi
  from the console or the browser console).
- Definitions that need the vendor template `tuya` are not run yet
  (TS011F devices for which Zigbee2MQTT picks `TS011F_plug_2`/`_3`,
  multi-gang strips, DIN relays): they use `TS011F_plug_1`, marked
  **approx.**, and the device's diagnostics name Zigbee2MQTT's definition.
- SONOFF Dongle Max: experimental. Ran on the lab unit: the network,
  joining and interviews, reports, a network backup export and restore
  onto the same network (0.3.0; the joined sensor kept working), the hub
  name and version, a Zigbee2MQTT-format import of its own network. Not
  yet run: Ethernet, `stock confirm`, the self-update, installation
  through SONOFF's web console, a restore or import onto another radio.
  No Green Power, no MG24 firmware update; at most 8
  groups on the hub's endpoint (the NCP's multicast table); if the first
  boot cannot claim SONOFF's `files` partition the hub keeps its data in
  RAM only (a banner says so). Not offered by the web flasher (its erase
  option would wipe SONOFF's firmware): use SONOFF's web console or
  esptool with the two USB parts, after the otadata check.
- SONOFF Dongle Max, while SONOFF's firmware is still in `ota_0` (USB or
  web-console install): a hub image in `ota_1` that fails to boot (e.g. an
  interrupted USB write) makes the bootloader start SONOFF's firmware,
  which reformats the `files` partition. The hub's devices, names,
  automations and settings are lost (the Zigbee network stays in the MG24
  and the devices come back through the NCP import, unnamed). Download a
  hub backup (Settings › Backup) before updating over USB; after a hub
  self-update the fallback is the previous hub image. Re-claiming after
  such a reformat is refused without a reason (fixed in 0.4.1: `recover`).

## 0.3.0

### Highlights

- **Crash fix (important for every 0.2.0 hub).** Rust atomics now go through
  ESP-IDF's PSRAM-safe functions: the S3's compare-and-set instruction is
  not atomic between the two cores on PSRAM, where the hub keeps its data.
  0.2.0 hubs could crash or reboot under API load (`LoadProhibited`,
  `Cache error`, mutex asserts; on the lab board after 40–80 network
  diagnostics); with the fix it ran 1000 in a row without a crash
  (measurements in the README, `hub atomics`). Updating every 0.2.0 hub
  is recommended.
- **Zigbee device OTA** (Upgrade server, cluster 0x0019) in the 8 MB
  images: an Updates tab, `ota/*` API, Home Assistant `update` entities,
  an image store in the inactive app slot, larger images streamed from a
  client. The 4 MB images are built without it.
- **Reporting configuration:** editable defaults per value class
  (Settings › Reporting defaults), per-entity overrides on the device
  page (`min`, `max`, `change` in the entity's units, or `off`), and
  readback of what the device applied.
- **Device page** (`#device/<id>`) with compact device cards on the
  dashboard; event entities (remotes) show their last action; grouped
  sections (Sensors, Controls, Events, Configuration, Diagnostic).
- **Developer edition (devtools)** of the 8 MB images
  (`tbr-hub-0.3.0-8mb-devtools[-opi]-…`, its own entry in the web flasher)
  and of the Dongle Max (`zrh-donglem-0.3.0-devtools-app.bin`): the web UI's
  developer tools (the ZCL/Tuya console) always on, `edition: "devtools"`
  in `hub/info`. For developers; everyone else keeps the standard image.
  Same layout and data as the standard image: switching keeps `nvs` and
  `hubdata`.
- **Last panic in RTC memory:** the console's `info` shows the last
  ESP-IDF panic and how many boots ago it happened.
- **SONOFF Dongle Max (experimental):** the hub application on the
  dongle's stock EmberZNet NCP (`zrh-donglem`, EZSP backend), installed
  into `ota_1` of SONOFF's unchanged partition table. It runs on one lab
  unit (network formed, a sleepy device joined, interviewed and reporting;
  EZSP session up in 2.6 s); the rest of its hardware checklist is pending
  (`docs/dongle-max.md`).

### Other changes

- 4 MB images: the Zigbee2MQTT-compatible MQTT bridge is now included;
  the advanced ZCL/Tuya console and frame tap are 8 MB only (feature
  `advanced`). `hub/system` reports the memory mode, build features and
  limits. A board without the PSRAM its image was built for keeps the
  Zigbee network but does not start the application and says which image
  to flash.
- Definitions: device selection matches zigbee-herdsman-converters for
  6,081 of its 6,082 fingerprint vectors. White labels by model ID,
  software build (Paulmann `RGBWW`), logical type, hardware version and
  endpoints (SONOFF SNZB-03/SNZB-05, BTicino K4027C), with zhc's exact
  names; `date_code` clauses. Tuya week-schedule thermostats (ENGO EONE,
  TS0601_thermostat_2, …) get their definition instead of staying generic.
  The interview keeps the Green Power endpoint 242 for matching, so 13
  more models match (e.g. Shelly 2PM, OSRAM DALI, Gledopto GL-C-007-1ID).
  A *generic* badge and *Find definition* for unmatched devices.
- SWBuildID and DateCode are read again after an OTA upgrade and on
  rejoin, so the definition and white label follow the new firmware
  without a re-interview.
- Web UI: the rarely used tabs (Converters, Catalog, ZCL console,
  Updates) load when first opened, which keeps the page small; a page left
  open over a firmware update reloads once.
- "Find definition" no longer fails with `SHA-256 differs from the
  installed manifest`: the catalog is updated before shards are fetched.
- Automations: device-then-entity pickers that tell identical devices
  apart; the run mode is labelled and explained in the editor (*single*
  ignores triggers while a run is in progress, *restart* starts over); the
  network map lays out small networks readably.
- **Time zone picker** in Settings › Hub: search the zone by name or take
  the browser's (the hub keeps the IANA name, `hub/time` `tz_name`, next to
  its POSIX string); Home Assistant can keep the hub's zone in sync with
  its own (integration option). Settings no longer scrolls sideways on
  phones.
- `network/info` reports the coordinator's table sizes (`capacity`).
- SONOFF Dongle Max: network backup and restore through EZSP (Open
  Coordinator Backup, the format zigpy/ZHA and Zigbee2MQTT use, so a
  network can move between them and the hub); host-tested against the
  simulated NCP (EZSP 13–18), not yet run on a Dongle Max.
- Hub records are tagged with the network they belong to (`hub/owner`):
  `network/info.registry`, `network/registry/adopt` and
  `network/registry/clear` (both need `"confirm": true`). After an adopt,
  or once the records are readable again, groups, bindings, last values,
  automations and OTA states load too (a start-up race left them hidden
  until the next restart).
- Internal: the coordinator boundary (host store, coordinator traits, the
  non-blocking ZRHP pump, ticketed device transport) and the EZSP backend
  as a build option. The TBR board images stay on ZRHP and need no NCP
  update (ZRHP 1.0, H2 NCP 0.1.2).

### Upgrading from 0.2.0

- **Data:** an update keeps `nvs` (Wi-Fi, mode, API token) and `hubdata`
  (devices, settings, network backup). At its first boot 0.3.0 adds one
  record to the host store, the owner tag (`hub/owner`, derived from the
  stored network); nothing else is rewritten and no data are lost. Going
  back to 0.2.0 is safe: it ignores the tag.
- **Web flasher:** pick the board, leave *Erase* unticked; the image is
  chosen from the detected flash and PSRAM. Changing the layout (4 MB dev
  ↔ 8 MB) still needs an erase: back up the network first.
- **ZCL/Tuya console (8 MB, Dongle Max):** the tab is now a developer
  tool: switch on **Developer mode** (Settings › Hub) to see it; the
  console's API (`zcl/*`, `tuya/send`, topic `frames`) stays available with
  the API token. The developer edition always shows it.
- **4 MB boards:** no Zigbee OTA (no Updates tab, `ota/*` answers
  `unsupported`) and no advanced console any more; MQTT is new there.
  **8 MB boards:** OTA, the advanced console and MQTT.
- **Home Assistant:** integration **0.5.0**, from this release's source
  (`integrations/home-assistant`): it adds the firmware `update` entities
  of the Zigbee OTA server (8 MB hubs) and the option to sync the hub's
  time zone from Home Assistant.
- **tbr-bridge 0.2.5** (the S3 app for bridge mode on Espressif's stock
  layout): no functional change; a new version because the rebuilt image
  differs from the 0.2.4 file of release 0.2.0.

### Known limitations

- The 8 MB images (and the OTA image store) have not run on an 8 MB board
  yet. The 4 MB octal image ran with Zigbee on the lab board; the 4 MB
  quad image ran on a 2 MB quad-PSRAM S3 devkit without a radio (in-place
  upgrade with the data kept, web UI and API under load, no crash), so
  Zigbee on a quad-PSRAM board is still untested.
- No hub A/B self-update on the 4 MB dev layout; no SoftAP setup (Wi-Fi
  from the console or the browser console).
- SONOFF Dongle Max: experimental, full hub hardware test pending
  (Ethernet, `stock confirm`, self-update not yet run); installation
  through SONOFF's web console not yet verified on hardware; network
  backup/restore through EZSP host-tested only, not yet run on a Dongle
  Max; no Green Power, no MG24 firmware update; at
  most 8 groups on the hub's endpoint (the NCP's multicast table); if the
  first boot cannot claim SONOFF's `files`
  partition the hub keeps its data in RAM only (a banner says so). Not
  offered by the web flasher (its erase option would wipe SONOFF's
  firmware): use SONOFF's web console or esptool with the two USB parts.
