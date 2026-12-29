# Disposable Linux fixture. Build from the local browser runtime, then run offline.
ARG BROWSER_IMAGE=opry-browser:trial
FROM ${BROWSER_IMAGE}
USER root
RUN apt-get update && apt-get install -y --no-install-recommends ffmpeg libnss3-tools python3-cryptography python3-venv \
    && python3 -m venv --system-site-packages /opt/test \
    && /opt/test/bin/pip install --no-cache-dir playwright==1.56.0
USER 1002:100
ENV OPRY_BROWSER_DRIVER=pipe OPRY_BROWSER=chromium
ENTRYPOINT ["/opt/test/bin/python", "-B", "/check/check_secure_input.py"]
