# Browser integration checks

For normal use follow [Install Opry](../INSTALL.md). The files in this directory are for isolated local trials. They may disable sign-in or use temporary storage. Never reuse a household profile for a fixture.

On a native Linux AMD64 host (ARM64 is alpha and untested on physical hardware), run the following commands at the repository root with Docker Compose, Python 3.11+ and OpenSSL. The browser build downloads a vendor package for local use. Keep the [sandbox license](seccomp.LICENSE) and [notice](seccomp.NOTICE) with the policy.

```sh
sh scripts/build-linux.sh
sh scripts/build-linux.sh --fixture
export OPRY_CATALOG_TAG=fixture-local
docker build -t "opry:$OPRY_CATALOG_TAG" .
docker build -f browser/Dockerfile --target stock-chrome -t "opry-browser:$OPRY_CATALOG_TAG" .
docker pull python:3.13-slim
python3 browser/check_saved_stack.py
python3 browser/check_saved_stack.py --tabs
python3 browser/check_saved_stack.py --shop
python3 browser/check_saved_stack.py --purchased
python3 browser/check_gateway.py
python3 browser/check_site_data.py
```

The test harness mounts the HTTP comparison driver from `dist/fixture/opry` over the trunk executable only inside the disposable project. Keep that driver out of installations. The fixture serves generated pages over a temporary HTTPS connection. The second run exercises simultaneous tabs. The third checks store selection, library pagination, covers, credits and playback with a simulated bookstore. The purchased books fixture checks delayed shelf rows and file menus. The gateway check exercises local media permissions. The site data check uses the comparison driver with two disposable profiles to verify selective removal and profile erasure. No provider credentials are needed.

For a longer check, run `OPRY_CHECK_TAB_ROUNDS=3 python3 browser/check_saved_stack.py --tabs`. Each round samples both streams for eight seconds and checks the tab assignments. The fixture then pauses, resumes, switches tabs and samples again. Each stream should carry only its own tone. Use one to four rounds.

## Check browser input

After building both Linux executables and the comparison driver, build a disposable Chromium test image. The household drill uses this image as a phone in the test trunk’s network namespace. The two WebRTC tests below run with external networking disabled. Each creates its own certificates and uses synthetic accounts and a local page.

```sh
docker build -f browser/Dockerfile --target chromium -t opry-browser:trial .
docker build -f browser/secure-input.Dockerfile -t opry-input:fixture browser
for mode in direct home; do
  set --
  if [ "$mode" = home ]; then set -- --home; fi
  docker run --rm --init --network none --shm-size=256m \
    --security-opt "seccomp=$PWD/browser/seccomp.json" \
    -v "$PWD/browser:/check:ro" -v "$PWD/dist/opry:/usr/local/bin/opry:ro" \
    -v "$PWD/dist/opry-rtc:/usr/local/bin/opry-rtc:ro" \
    -e PYTHONPATH=/check --entrypoint /opt/test/bin/python opry-input:fixture \
    -B /check/rtc/check_view.py "$@" || exit 1
done
```

Check the [WebRTC requirements](rtc/README.md). Run the HTTPS comparison separately with the test driver.

```sh
docker run --rm --init --network none --shm-size=256m \
  --security-opt "seccomp=$PWD/browser/seccomp.json" \
  -v "$PWD/browser:/check:ro" -v "$PWD/dist/fixture/opry:/usr/local/bin/opry:ro" \
  opry-input:fixture
```

The fixture checks the sequence of edits through a terminating proxy and an opaque TLS relay. It also delays a picture on a phone-sized screen, checks that the warning leaves controls in place, interrupts the request and waits for recovery. The **Browser response** time includes server work and retries. It does not measure typing time, picture decoding or audio latency.
