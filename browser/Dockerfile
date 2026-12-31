# The image that the Chrome step below starts from: the stage in this file, or a published image by digest.
ARG OPRY_BROWSER_BASE=household-browser

FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends dbus-daemon pulseaudio pulseaudio-utils playerctl xvfb ca-certificates at-spi2-core libjpeg-turbo-progs tzdata \
    fonts-liberation fonts-dejavu-core fonts-noto-core fonts-noto-cjk fonts-noto-color-emoji \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd -g 1002 opry && useradd -u 1002 -g 1002 -d /tmp/browser-home opry \
    && install -d -m 0700 -o 1002 -g 1002 /profile \
    && install -d -m 0770 -o 1002 -g 100 /run/opry-view
COPY browser/policy.json /etc/chromium/policies/managed/opry.json
RUN ln -s /run/opry-file-policy/transfer.json /etc/chromium/policies/managed/zz-transfer.json \
    # Chrome watches its policy folders and not what a link in them points to. This one makes it see the file above change.
    && ln -s /run/opry-file-policy /etc/chromium/policies/recommended \
    && install -d -m 0700 -o 1002 -g 100 /run/opry-files
COPY LICENSE THIRD_PARTY_NOTICES.md /usr/local/share/doc/opry/
COPY sound/README.md /usr/local/share/doc/opry/sound/README.md
COPY browser/seccomp.LICENSE browser/seccomp.NOTICE /usr/local/share/doc/opry/browser/
COPY browser/start.sh browser/chromium.sh browser/desk.sh browser/fixture.html browser/fixture.css browser/fixture.js /opt/opry/
USER 1002:100
ENV HOME=/tmp/browser-home XDG_RUNTIME_DIR=/tmp/browser-runtime DISPLAY=:83
ENTRYPOINT ["bash","/opt/opry/start.sh"]

FROM scratch AS chrome-package-amd64
ADD --checksum=sha256:a656b2db00a8cb7f13a1d754f6aad91f84014906452c6dfb7f3ead93035da03b https://dl.google.com/linux/chrome/deb/pool/main/g/google-chrome-stable/google-chrome-stable_158.0.8127.88-1_amd64.deb /chrome.deb

FROM scratch AS chrome-package-arm64
ADD --checksum=sha256:532edb79c34742f2c1a474581ac519c0bcb9fa0a9428e69aa581334e52646d5b https://dl.google.com/linux/chrome/deb/pool/main/g/google-chrome-stable/google-chrome-stable_159.0.8154.112-1_arm64.deb /chrome.deb

FROM chrome-package-${TARGETARCH} AS chrome-package

# Everything the household browser needs except Chrome itself. Only the package's dependency list is
# read here, so no file from the vendor package enters this image and it can be shared.
FROM runtime AS household-browser
USER root
RUN --mount=type=bind,from=chrome-package,source=/chrome.deb,target=/tmp/chrome.deb \
    test "$(dpkg-deb -f /tmp/chrome.deb Architecture)" = "$(dpkg --print-architecture)" && \
    apt-get update && \
    apt-get satisfy -y --no-install-recommends "$(dpkg-deb -f /tmp/chrome.deb Depends)" && \
    rm -rf /var/lib/apt/lists/* && \
    install -Dm644 /etc/chromium/policies/managed/opry.json /etc/opt/chrome/policies/managed/opry.json && \
    ln -s /run/opry-file-policy/transfer.json /etc/opt/chrome/policies/managed/zz-transfer.json && \
    ln -sfn /run/opry-file-policy /etc/opt/chrome/policies/recommended
COPY --chmod=0755 dist/opry /usr/local/bin/opry
ENV OPRY_DEFAULT_BROWSER=chrome
USER 1002:100

# The household adds Chrome on its own machine. Keep the vendor package and the resulting layer local.
FROM ${OPRY_BROWSER_BASE} AS stock-chrome
USER root
RUN --network=none --mount=type=bind,from=chrome-package,source=/chrome.deb,target=/tmp/chrome.deb \
    dpkg-deb -x /tmp/chrome.deb / && \
    /opt/google/chrome/google-chrome --version
USER 1002:100

# The original target remains the default for local checks, including on non-amd64 hosts.
FROM runtime AS chromium
USER root
RUN apt-get update && apt-get install -y --no-install-recommends chromium chromium-sandbox && rm -rf /var/lib/apt/lists/*
COPY --chmod=0755 dist/opry /usr/local/bin/opry
USER 1002:100
