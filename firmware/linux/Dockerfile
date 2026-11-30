# The zigbee-rs hub for Linux as a container image (docs/linux.md), from the
# static musl binaries the release builds: no compiler in the image, one
# COPY per architecture (linux/amd64, linux/arm64, linux/arm/v7).
#
#   bin/amd64/zigbee-rs-hub, bin/arm64/zigbee-rs-hub, bin/armv7/zigbee-rs-hub
#   docker buildx build --platform linux/amd64,linux/arm64,linux/arm/v7 \
#     -f firmware/linux/Dockerfile --build-arg VERSION=0.5.0 -t ghcr.io/faronov/zigbee-rs-hub:0.5.0 .
#
#   docker run -d --name zigbee-rs-hub --restart unless-stopped -p 8080:8080 \
#     -v zigbee-rs-hub:/data --device /dev/serial/by-id/usb-…:/dev/zigbee \
#     ghcr.io/faronov/zigbee-rs-hub --radio /dev/zigbee
#
# The Home Assistant add-on (faronov/ha-addons) runs this image with its
# options in /data/options.json.
FROM alpine:3.22

ARG TARGETARCH
ARG TARGETVARIANT
ARG VERSION=dev

LABEL org.opencontainers.image.title="zigbee-rs-hub" \
      org.opencontainers.image.description="zigbee-rs hub: Zigbee coordinator with web UI, WebSocket API and MQTT bridge" \
      org.opencontainers.image.source="https://github.com/faronov/zigbee-rs-hub" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0" \
      org.opencontainers.image.version="${VERSION}" \
      io.hass.type="addon" \
      io.hass.name="zigbee-rs hub" \
      io.hass.version="${VERSION}"

COPY bin/${TARGETARCH}${TARGETVARIANT}/zigbee-rs-hub /usr/bin/zigbee-rs-hub

ENV ZRH_DATA_DIR=/data
VOLUME /data
EXPOSE 8080
ENTRYPOINT ["/usr/bin/zigbee-rs-hub"]
