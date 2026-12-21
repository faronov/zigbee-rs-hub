#!/usr/bin/env bash
# CI: runs a container command (docker pull, docker build, docker buildx
# build) and runs it again, up to three times, when it failed on the image
# registry rather than on the build: a rate limit (Docker Hub's 429 Too Many
# Requests, "too many failed login attempts"), a 5xx or a dropped
# connection. A pause before each retry (15 s, then 30 s, 60 s). Any other
# failure ends it at once with the command's status.
#   tools/ci-retry-registry.sh <command> [args...]
# The images themselves come from mirrors of Docker Hub, pinned by digest
# (firmware/linux/Dockerfile, BINFMT_IMAGE and BUILDKIT_IMAGE in the
# workflows), so that CI does not depend on Docker Hub's anonymous limits.
# A build (a command with the argument `build`) is retried from the next
# mirror of the Dockerfile's base image: `--build-arg BASE_REGISTRY=...`
# from CI_BASE_REGISTRIES (default: ECR Public, Google's mirror, Docker
# Hub), in turn; the digest pins the same image on each.
set -uo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
retries=${CI_REGISTRY_RETRIES:-3}
delay=${CI_REGISTRY_RETRY_DELAY:-15}
# What docker and BuildKit print when the registry, not the build, failed.
signature="429 Too Many Requests|toomanyrequests|too many failed login attempts"
signature+="|50[234] (Bad Gateway|Service Unavailable|Gateway Timeout)"
signature+="|TLS handshake timeout|i/o timeout|connection reset by peer|unexpected EOF"
signature+="|context deadline exceeded|Client.Timeout exceeded|net/http: request canceled"

logdir="${RUNNER_TEMP:-$root/target}"
mkdir -p "$logdir"
log=$(mktemp "$logdir/ci-retry-registry.XXXXXX")
trap 'rm -f "$log"' EXIT

read -r -a registries <<< "${CI_BASE_REGISTRIES:-public.ecr.aws/docker/library mirror.gcr.io/library docker.io/library}"
args=("$@")
build=-1
for i in "${!args[@]}"; do
  if [ "${args[i]}" = build ]; then build=$((i + 1)); break; fi
done

attempt=0
while :; do
  cmd=("${args[@]}")
  if [ "$attempt" -gt 0 ] && [ "$build" -gt 0 ] && [ "${#registries[@]}" -gt 0 ]; then
    base=${registries[attempt % ${#registries[@]}]}
    cmd=("${args[@]:0:build}" --build-arg "BASE_REGISTRY=$base" "${args[@]:build}")
    echo "base image from $base"
  fi
  "${cmd[@]}" 2>&1 | tee "$log"
  status=${PIPESTATUS[0]}
  [ "$status" -eq 0 ] && exit 0
  match=$(grep -Eo -m1 "$signature" "$log" | head -1)
  if [ -z "$match" ]; then exit "$status"; fi
  if [ "$attempt" -ge "$retries" ]; then
    echo "::error::$*: failed on the registry ($match) after $retries retries"
    exit "$status"
  fi
  attempt=$((attempt + 1))
  echo "::warning::$*: failed on the registry ($match): retry $attempt of $retries in ${delay}s"
  sleep "$delay"
  delay=$((delay * 2))
done
