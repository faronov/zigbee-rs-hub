[English](README.md) | **Русский**
<!-- source: README.md sha256:e3b0c44298fc -->

# Ключи подписи каталога
<!-- source: #catalog-signing-keys sha256:9d0853898051 -->

`zdef-catalog-ed25519.pub.pem` — открытая часть ключа Ed25519, которым
подписывается каталог определений устройств из
[faronov/zigbee-rs-definitions](https://github.com/faronov/zigbee-rs-definitions)
(секрет GitHub Actions `ZDEF_SIGNING_KEY`, создан 2026-11-20). Прошивка хаба
содержит его и отвергает каталоги, банки и шарды, подпись манифеста которых
не проходит проверку (docs/device-support.md §9).

Открытый ключ, 32 байта (hex):

```
ff931767df347a7bccd14b69602d4eb7841ef8503f771248b717f4554f63c6a2
```

Закрытый ключ хранится у мейнтейнера офлайн и никогда не коммитится. Второй
слот ключа в прошивке зарезервирован для смены ключа.

# Ключи релизов
<!-- source: #release-keys sha256:635a4dc0271d -->

`release-manifest-ed25519.pub.pem` (слот 0, текущий ключ) и
`release-manifest-ed25519-2.pub.pem` (слот 1, следующий ключ, хранится офлайн
для смены) — открытые части ключа релизов Ed25519. Им подписываются
`release-manifest.json` и заявления об образах (`image-signatures.json`)
релизов хаба (`hub-v*`) и релизов NCP из zigbee-rs (`ncp-v*`)
([docs/release-signing.md](../docs/release-signing.ru.md)). Созданы мейнтейнером
2026-12-05:

| Слот | Файл | Key id | Открытый ключ (hex) |
|---|---|---|---|
| 0, текущий (подписывает) | `release-manifest-ed25519.pub.pem` | `9f5af66f6b888699` | `cc7005fc5da1e02f873335f7fd11d68ad93e722a6d080442622d817a5e063de0` |
| 1, следующий (офлайн, для смены) | `release-manifest-ed25519-2.pub.pem` | `67bc87d9f9844409` | `9b28e5b2be4c0a5837cf309d9c895a5c6912a9d0cc3e106edc37b9d69d7ab4dd` |

Те же два файла лежат в `keys/` репозитория faronov/zigbee-rs (якоря доверия
веб-прошивальщика), а те же hex-строки — в
`custom_components/zigbee_rs_hub/release_keys.py` репозитория
faronov/ha-zigbee-rs-hub. Закрытые ключи никогда не коммитятся и не покидают
машину мейнтейнера; исключение — секрет окружения
`RELEASE_MANIFEST_SIGNING_KEY` (текущий ключ) защищённого окружения
`release-signing`.

`crates/hub-update/build.rs` встраивает оба файла в каждый образ
(`hub_update::release::RELEASE_KEYS`): программа обновления (updater) проверяет
ими онлайн-установки, приложение хаба — заявления о загружаемых файлах
(`firmware/begin`, `ncp/update/begin`), и каждый образ updater несёт их в своём
маркере доверия (это проверяет `release-images.py`). Если файла нет, его слот
остаётся пустым; без обоих файлов образы сообщают `unchecked`.

`hub-release.yml` отказывается выпускать производственный тег (`hub-vX.Y.Z`,
`-rc.N`) без `release-manifest-ed25519.pub.pem`; без подписи публикуется только
сборка для разработки `-dev.N`. Задание `sign` проверяет свою подпись этими
файлами (секрет и закоммиченный ключ должны быть парой), задание `publish` —
ещё раз.

Как получить id ключа (его называют подписи) и открытый ключ в hex (якорь для
Home Assistant):

```sh
python3 tools/sign-manifest.py --key-id --pubkey keys/release-manifest-ed25519.pub.pem
python3 tools/sign-manifest.py --pubkey-hex --pubkey keys/release-manifest-ed25519.pub.pem
```

**Updater, собранные до появления ключей** (`zrh-safeboot` 0.1.0 из хаба 0.5.0,
0.1.1 из хаба 0.6.0, 0.1.2 из сборок main после него), ключа не имеют и
устанавливают релизы как `unchecked`. В поле updater никогда не обновляется,
поэтому так будет, пока вы не перепрошьёте его по USB из подписанного релиза
(команды для каждой платы — в docs/release-signing.md; кнопка Update
веб-прошивальщика сохраняет `nvs` и `hubdata`). Для них `firmware/status`
в поле `trust.updater` сообщает `keyless`.
