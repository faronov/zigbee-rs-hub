[English](README.md) | **Русский**
<!-- source: README.md sha256:e3b0c44298fc -->

# Закреплённые корневые сертификаты TLS
<!-- source: #the-pinned-tls-roots sha256:2a8e6eaaf273 -->

Программа обновления (safeboot) и собственная загрузка каталога хабом
(`hub_app::catalog::sync`, образы с TLS) доверяют только этим корневым
сертификатам (DER, `hub_update::roots::GITHUB`), а не набору сертификатов
ESP-IDF (18 КБ в образе): цепочки хостов, к которым они подключаются,
заканчиваются на них.

| Хост | Цепочка (2026-12) | Корень здесь |
|---|---|---|
| `github.com` (ссылки на загрузку релизов) | Sectigo Public Server Authentication Root E46, кросс-подписанный | `usertrust-ecc.der` (а также `sectigo-e46.der`) |
| `release-assets.githubusercontent.com`, `objects.githubusercontent.com` (сами файлы) | Let's Encrypt | `isrg-root-x1.der` (а также `isrg-root-x2.der`) |
| `faronov.github.io` (GitHub Pages: зеркало каталога определений) | Let's Encrypt YR1, ISRG Root YR (кросс-подписан ISRG Root X1) | `isrg-root-yr.der` (а также `isrg-root-x1.der`) |

На случай смены удостоверяющего центра GitHub сохранены `usertrust-rsa.der`,
`sectigo-r46.der`, `digicert-g2.der` (прежняя цепочка GitHub). На случай
следующих корней Let's Encrypt (программа обновления в поле никогда не
обновляется) сохранены `isrg-root-yr.der` (ISRG Root YR, RSA, SHA-256
E5:7B:7E:6F:…:A8:6F) и `isrg-root-ye.der` (ISRG Root YE, ECDSA P-384,
SHA-256 E1:4F:FC:AD:…:56:66), взятые с
`https://letsencrypt.org/certs/gen-y/root-y{r,e}.der` (срок действия
с 2025-09-03 по 2045-09-02).

Сертификаты взяты из `components/mbedtls/esp_crt_bundle/cacrt_all.pem`
ESP-IDF v5.5.1 (список Mozilla) командой `openssl x509 -outform DER`.
Цепочку хоста можно проверить так:
`openssl s_client -connect github.com:443 -showcerts`. Если GitHub перейдёт
на корень, которого здесь нет, онлайн-установка и загрузка каталога
завершатся ошибкой TLS, а загрузка файлов вручную продолжит работать;
добавьте корень и выпустите новую программу обновления и новые образы хаба.
