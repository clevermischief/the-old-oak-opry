# The runtime image: the bridge, and the encoder it runs as a child process.
#
# scripts/build-linux.sh builds both executables in dist/ before the image build.
# Build the image with the repository's top folder as the context:
#   docker build -t opry:<tag> .
FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c AS gateway
RUN apt-get update && apt-get install -y --no-install-recommends libssl3 && rm -rf /var/lib/apt/lists/* \
 && install -d -m 0700 -o 1002 -g 100 /run/opry-web /run/opry-control
COPY --chmod=0755 dist/opry /usr/local/bin/opry
USER 1002:100
ENTRYPOINT ["/usr/local/bin/opry","web-access"]

FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c AS voice

RUN apt-get update \
 && apt-get install -y --no-install-recommends ffmpeg python3-venv ca-certificates curl \
 && rm -rf /var/lib/apt/lists/*

# One local neural voice for packaged announcements and titles from the catalog.
RUN python3 -m venv /opt/opry/tts && /opt/opry/tts/bin/pip install --no-cache-dir piper-tts==1.4.2 onnxruntime==1.32.0
ARG VOICE_BASE=https://huggingface.co/rhasspy/piper-voices/resolve/613b6e5ad36ddca4e70e171957291483dc244d9f/en/en_US/kristin/medium
RUN mkdir -p /opt/opry/voice && cd /opt/opry/voice \
 && curl -fsSL --retry 3 "$VOICE_BASE/en_US-kristin-medium.onnx" -o voice.onnx \
 && curl -fsSL --retry 3 "$VOICE_BASE/en_US-kristin-medium.onnx.json" -o voice.onnx.json \
 && curl -fsSL --retry 3 "$VOICE_BASE/MODEL_CARD" -o MODEL_CARD \
 && printf '%s\n' \
    '5849957f929cbf720c258f8458692d6103fff2f0e3d3b19c8259474bb06a18d4  voice.onnx' \
    '5681426d4aead22195de70531eeeeddb46493cfaffc5764b2ea3db73428b651c  voice.onnx.json' \
    '8c181b1d5f7d8152b914faab941fcbe6b8f0495e63e5189d6f27b8c68c8393fc  MODEL_CARD' \
    | sha256sum -c -
COPY voice/render.py /opt/opry/voice/render.py

FROM voice AS bridge

COPY --chmod=0755 dist/opry dist/opry-rtc /usr/local/bin/
COPY LICENSE THIRD_PARTY_NOTICES.md /usr/local/share/doc/opry/
COPY sound/README.md /usr/local/share/doc/opry/sound/README.md
# Pre-create /data for the default unprivileged USER (65534:65534) BEFORE VOLUME /data so
# Docker initializes fresh named volumes with writable 0700 ownership without affecting existing ones.
RUN install -d -m 0700 -o 1002 -g 100 /run/opry-files \
 && install -d -m 0700 -o 1002 -g 100 /run/opry-web /run/opry-control \
 && install -d -m 0700 -o 65534 -g 65534 /data

# Only the browser overlay adds two home UDP ports. The private door and the add-on port stay
# inside the container. State (roots, branches, keys; never sound) lives in /data.
# Fail-closed startup guard: because OPRY_FRONT_ADDR binds 0.0.0.0:7460,
# starting the container requires either OPRY_AUTH_MODE=required or an explicit
# OPRY_ALLOW_LAN_NO_AUTH=1 opt-in for private LAN testing.
ENV OPRY_DATA_DIR=/data \
    OPRY_FRONT_ADDR=0.0.0.0:7460
EXPOSE 7460

HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
  CMD /usr/local/bin/opry status >/dev/null 2>&1

ENTRYPOINT ["/usr/local/bin/opry"]
CMD ["trunk"]

# Keep the same data owner whether or not the household uses the private browser socket.
FROM bridge AS household
RUN chown 1002:100 /data
VOLUME /data
USER 1002:100

# Preserve ownership for standalone installations.
FROM bridge AS runtime
VOLUME /data
USER 65534:65534
