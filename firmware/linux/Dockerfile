# The zigbee-rs hub for Linux as a container image (docs/linux.md), from the
# static musl binaries the release builds: no compiler in the image, one
# COPY per architecture (linux/amd64, linux/arm64, linux/arm/v7).
#
#   bin/amd64/zigbee-rs-hub, bin/arm64/zigbee-rs-hub, bin/armv7/zigbee-rs-hub
#   docker buildx build --platform linux/amd64,linux/arm64,linux/arm/v7 \
#     -f firmware/linux/Dockerfile --build-arg VERSION=0.5.0 -t ghcr.io/faronov/zigbee-rs-hub:0.5.0 .
#
#   docker run -d --name zigbee-rs-hub --restart unless-stopped -p 8080:8080 \
#     --user 1000:1000 --group-add "$(stat -Lc %g /dev/serial/by-id/usb-…)" \
#     -v zigbee-rs-hub:/data --device /dev/serial/by-id/usb-…:/dev/zigbee \
#     ghcr.io/faronov/zigbee-rs-hub --radio /dev/zigbee
#
# It runs as root unless started with --user (docs/linux.md, Docker: the
# device node keeps the host's group, which --group-add gives the user).
# The Home Assistant add-on (faronov/ha-addons) runs this image as root,
# with its options in /data/options.json.
#
# The base: Docker's official alpine image from its mirror on Amazon ECR
# Public (the same image index as docker.io/library/alpine), pinned by
# digest, so that a build is not subject to Docker Hub's anonymous limits
# and every build starts from the same base. BASE_REGISTRY names another
# mirror of Docker's library with the same digest (mirror.gcr.io/library,
# docker.io/library): tools/ci-retry-registry.sh moves to the next one when
# a registry refuses the pull (ECR Public's "Data limit exceeded").
ARG BASE_REGISTRY=public.ecr.aws/docker/library
FROM ${BASE_REGISTRY}/alpine:3.22.8@sha256:49340b346798875b5592e5d420241f2f9cfba5f47e62ebb1446a1b34734e898f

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
# /data for --user 1000:1000: a new named volume starts with this owner
# (root, the default user, writes it too).
RUN install -d -m 0700 -o 1000 -g 1000 /data

ENV ZRH_DATA_DIR=/data
VOLUME /data
# 8080: the web UI and the API. The Matter bridge (UDP 5540 and mDNS on
# 5353) needs the host's network (`--network host`, the add-on's
# host_network): its multicast does not cross Docker's bridge.
EXPOSE 8080 5540/udp
ENTRYPOINT ["/usr/bin/zigbee-rs-hub"]
