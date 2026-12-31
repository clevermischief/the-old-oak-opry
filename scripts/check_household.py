"""Test a local build or an extracted --install-dir. Browser tests also need the local phone image."""

import argparse
import base64
import hashlib
import http.cookiejar
import json
import os
import re
import secrets
import socket
import ssl
import subprocess
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
IP = "127.0.0.1"


def certificate(folder):
    folder.mkdir(mode=0o755)
    cert = folder / "fullchain.pem"
    key = folder / "privkey.pem"
    subprocess.run(
        [
            "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
            "-subj", "/CN=localhost", "-addext", f"subjectAltName=IP:{IP}",
            "-keyout", key, "-out", cert,
        ],
        check=True, stderr=subprocess.PIPE,
    )
    # Only the disposable container sees this subdirectory inside the private temporary directory.
    folder.chmod(0o755)
    key.chmod(0o644)
    cert.chmod(0o644)
    return ssl.create_default_context(cafile=str(cert))


def ports():
    with socket.socket() as first, socket.socket() as second:
        first.bind((IP, 0))
        second.bind((IP, 0))
        return str(first.getsockname()[1]), str(second.getsockname()[1])


def project(folder, https, speaker, install=ROOT):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("OPRY_", "COMPOSE_"))}
    env.update(
        OPRY_BIND_IP=IP, OPRY_HOST=IP, OPRY_CERT_DIR=str(folder / "certs"),
        OPRY_HTTPS_PORT=https, OPRY_SPEAKER_PORT=speaker,
        OPRY_HOME_NETWORKS="127.0.0.0/8,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16",
    )
    empty = folder / "empty.env"
    empty.touch()
    name = "opry-check-" + secrets.token_hex(6)

    def compose(*args, browser=False, streams=False, pools=False, apps=False, stdin=None):
        command = ["docker", "compose", "--env-file", str(empty), "-p", name, "-f", "compose.yaml"]
        if browser:
            command.extend(["-f", "compose.browser.yaml"])
        if pools:
            command.extend(["-f", "compose.pools.yaml"])
        if streams:
            command.extend(["-f", "compose.speakers.yaml"])
        if apps:
            command.extend(["-f", "compose.apps.yaml"])
        return subprocess.check_output([*command, *args], cwd=install, env=env, input=stdin)

    return compose


def check_ports(compose):
    pools = json.loads(compose("config", "--format", "json", browser=True, pools=True, streams=True))["services"]
    trunk = pools["trunk"]["environment"]
    if not trunk["OPRY_PHONE_ORIGIN"].startswith("https://") or not trunk["OPRY_PUBLIC_URL"].startswith("http://"):
        raise RuntimeError("The HTTP speaker option must keep the phone origin on HTTPS")
    connected = json.loads(compose("config", "--format", "json", apps=True))["services"]["trunk"]
    if connected["environment"]["OPRY_API_ADDR"] != "0.0.0.0:7461" or sorted(
            (p["host_ip"], p["target"]) for p in connected["ports"]) != [(IP, 7460), (IP, 7461)]:
        raise RuntimeError("The connected apps option must publish only its own port on the home address")
    seen = set()
    for suffix in ("", "-separate"):
        worker, access = pools["browser" + suffix], pools["web-access" + suffix]
        if worker.get("network_mode") != "none" or set(access["networks"]) != {"outbound" + suffix}:
            raise RuntimeError("The household pools need independent network boundaries")
        for service in (worker, access):
            if service.get("ports") or not service["read_only"] or "ALL" not in service["cap_drop"]:
                raise RuntimeError("The household pool lost its container restrictions")
        storage = {v["source"] for s in (worker, access) for v in s["volumes"]}
        if seen & storage or len(storage) != 4:
            raise RuntimeError("Browser pools must not share storage or sockets")
        seen.update(storage)
    for browser in (False, True):
        for streams in (False, True):
            services = json.loads(compose("config", "--format", "json", browser=browser, streams=streams))["services"]
            published = [(name, p["host_ip"], p["target"], p["protocol"], p["published"])
                         for name, svc in services.items() for p in svc.get("ports", [])]
            expected = [("trunk", IP, 7460, "tcp")]
            if streams:
                expected.append(("trunk", IP, 7463, "tcp"))
            if browser:
                expected.extend(("trunk", IP, port, "udp") for port in (50033, 50034))
            if sorted(p[:4] for p in published) != expected or any(str(p[2]) != p[4] for p in published if p[3] == "udp"):
                raise RuntimeError("Unexpected published ports")
            if services["trunk"]["environment"].get("OPRY_WEBRTC_UDP") != (f"{IP}:50033" if browser else None):
                raise RuntimeError("WebRTC address does not match the household browser configuration")
            if browser:
                if services["trunk"]["environment"].get("OPRY_PURCHASED_FILES") == "1":
                    raise RuntimeError("Household browser file transfers must stay disabled")
                worker = services["browser"]
                if worker.get("network_mode") != "none" or worker.get("networks"):
                    raise RuntimeError("The browser must have no network interface outside loopback")
                targets = {v["target"] for v in worker["volumes"]}
                if targets != {"/profile", "/run/opry-view", "/run/opry-web"}:
                    raise RuntimeError("Unexpected browser mounts")
                gateway = services["web-access"]
                if set(gateway["networks"]) != {"outbound"} or gateway.get("ports"):
                    raise RuntimeError("Browser web access must be separate from the trunk network")
                if {v["target"] for v in gateway["volumes"]} != {"/run/opry-web", "/run/opry-control"}:
                    raise RuntimeError("The web gateway must not see the profile or trunk")


def restore(source, destination, browser):
    # Both projects are stopped. Use the same non-root users as the installed services.
    run = ("run", "--rm", "--no-deps", "-T", "--entrypoint", "tar")
    volumes = [("trunk", "/data")]
    if browser:
        volumes.append(("browser", "/profile"))
    for service, path in volumes:
        archive = source(*run, service, "-C", path, "-cf", "-", ".", browser=browser)
        destination(*run, service, "-C", path, "-xf", "-", browser=browser, stdin=archive)


def recover(compose, login, browser):
    compose("down", browser=browser)
    replacement = secrets.token_hex(16)
    output = compose("run", "--rm", "--no-deps", "-T", "trunk", "user", "reset", login["username"],
                     "--password-stdin", browser=browser, stdin=replacement.encode())
    if replacement.encode() in output:
        raise RuntimeError("The recovery command printed the replacement")
    return dict(login, secret=replacement)


def phone_view(compose, login, tls, erase=False):
    # Share only the disposable trunk network namespace. A loopback candidate
    # cannot traverse a desktop VM's NAT. Test the actual published mappings above.
    trunk = compose("ps", "-q", "trunk", browser=True, streams=erase).decode().strip()
    if not re.fullmatch("[0-9a-f]{64}", trunk):
        raise RuntimeError("Expected one disposable trunk")
    cert, = tls.get_ca_certs(binary_form=True)
    public = subprocess.check_output(["openssl", "x509", "-inform", "DER", "-pubkey", "-noout"], input=cert)
    der = subprocess.check_output(["openssl", "pkey", "-pubin", "-outform", "DER"], input=public)
    pin = base64.b64encode(hashlib.sha256(der).digest()).decode()
    script = ROOT / "scripts/check_household_view.py"
    subprocess.run([
        "docker", "run", "--rm", "-i", "--init", "--pull", "never", "--network", "container:" + trunk,
        "--security-opt", "seccomp=" + str(ROOT / "browser/seccomp.json"), "--shm-size=256m",
        "-v", f"{script}:/phone.py:ro", "--entrypoint", "/opt/test/bin/python", "opry-input:fixture", "-B", "/phone.py",
    ], input=json.dumps([login, pin, erase]).encode(), check=True, timeout=90)


def erase_profile(compose, api, login, tls):
    def markers(*args):
        return compose("exec", "-T", "browser", *args, browser=True, streams=True)

    marker = "opry-erase-fixture"
    folders = ["/profile/browser/Default", "/profile/chromium", "/tmp/browser-cache"]
    markers("mkdir", "-p", *folders)
    markers("touch", *(folder + "/" + marker for folder in folders))
    phone_view(compose, login, tls, erase=True)
    for _ in range(60):
        time.sleep(0.5)
        if not markers("find", "/profile", "/tmp", "-name", marker, "-print", "-quit") and api("/api/browser/status")["service"] == "healthy":
            markers("test", "-d", "/profile/browser/Default")
            return
    raise RuntimeError("The browser did not restart with an empty profile")


def exercise(compose, fresh, tls, origin, speaker_origin, browser):
    cookies = http.cookiejar.CookieJar()
    client = urllib.request.build_opener(
        urllib.request.ProxyHandler({}), urllib.request.HTTPSHandler(context=tls), urllib.request.HTTPCookieProcessor(cookies),
    )

    def api(path, body=None):
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(origin + path, data, {"Content-Type": "application/json", "Origin": origin})
        with client.open(request, timeout=10) as response:
            return json.load(response)

    def denied(url, status):
        try:
            with client.open(url, timeout=10):
                raise RuntimeError("Unexpected anonymous access")
        except urllib.error.HTTPError as error:
            if error.code != status:
                raise

    def stream(address):
        with client.open(urllib.request.Request(address, method="HEAD"), timeout=10) as response:
            if response.headers.get_content_type() != "audio/mpeg" or "Content-Length" in response.headers:
                raise RuntimeError("Unexpected speaker response")
        with client.open(address, timeout=10) as response:
            if len(response.read(2048)) != 2048:
                raise RuntimeError("Stream ended early")

    up = ("up", "-d", "--wait", "--wait-timeout", "90", "--no-build", "--pull", "never")
    compose(*up)
    tokens = re.findall(rb"one-time setup token: (\S+)", compose("logs", "--no-color", "trunk"))
    if len(tokens) != 1:
        raise RuntimeError("Expected one production setup token")
    login = {"username": "fixture", "secret": secrets.token_hex(16)}
    api("/auth/setup", dict(login, token=tokens[0].decode(), credential_kind="password"))
    roots = "/api/v1/roots"
    root = api(roots, {"name": "Fixture", "kind": "tone"})
    branch = api(f"{roots}/{root['id']}/branches", {"label": "Fixture"})
    address = branch["address"]
    if not address.startswith(origin + "/s/"):
        raise RuntimeError("Wrong default stream origin")
    cookies.clear()
    denied(origin + roots, 401)
    stream(address)
    compose("down")
    compose(*up, browser=browser)
    api("/auth/login", login)
    saved = next(r for r in api(roots)["roots"] if r["id"] == root["id"])
    if saved["branches"][0]["address"] != address:
        raise RuntimeError("Speaker address changed on recreation")
    if browser:
        if api("/api/browser/status")["service"] != "healthy":
            raise RuntimeError("Browser socket unavailable")
        if api("/api/browser/network")["enabled"] or api("/api/browser/sites")["sites"]:
            raise RuntimeError("An empty installation must have no local-media grant or site rules")
        compose("exec", "-T", "browser", "test", "!", "-e", "/usr/bin/chromium", browser=browser)
        try:
            api("/api/browser", {"action": "picture", "width": 390, "height": 640, "live": True})
        except urllib.error.HTTPError as error:
            if error.code != 403:
                raise
        else:
            raise RuntimeError("The installed trunk accepted a browser command outside WebRTC")
        phone_view(compose, login, tls)
    original = login
    replacement = recover(compose, login, browser)
    compose(*up, browser=browser)
    denied(origin + roots, 401)
    try:
        api("/auth/login", login)
    except urllib.error.HTTPError as error:
        if error.code != 401:
            raise
    else:
        raise RuntimeError("The old password still worked after recovery")
    login = replacement
    api("/auth/login", login)
    stream(address)
    if browser:
        compose("exec", "-T", "browser", "touch", "/profile/browser/Default/fixture", browser=browser)
    compose("down", browser=browser)
    restore(compose, fresh, browser)
    fresh(*up, browser=browser, streams=True)
    if browser:
        fresh("exec", "-T", "browser", "test", "-f", "/profile/browser/Default/fixture", browser=browser, streams=True)
    cookies.clear()
    denied(speaker_origin + roots, 404)
    try:
        api("/auth/login", original)
    except urllib.error.HTTPError as error:
        if error.code != 401:
            raise
    else:
        raise RuntimeError("Restore revived the retired password")
    api("/auth/login", login)
    if browser:
        if api("/api/browser/network")["enabled"]:
            raise RuntimeError("Restore revived a media grant")
        erase_profile(fresh, api, login, tls)
        fresh("exec", "-T", "browser", "test", "!", "-e", "/profile/browser/Default/fixture", browser=browser, streams=True)
    logs = fresh("logs", "--no-color", browser=browser, streams=True)
    if any(value.encode() in logs for value in (login["secret"], address.split("/s/")[1], *(cookie.value for cookie in cookies))):
        raise RuntimeError("Sensitive fixture data in service logs")
    restored = next(r for r in api(roots)["roots"] if r["id"] == root["id"])
    speaker_address = speaker_origin + address.removeprefix(origin)
    if restored["branches"][0]["address"] != speaker_address:
        raise RuntimeError("Restore changed the stream key or ignored the speaker port")
    cookies.clear()
    stream(address)
    stream(speaker_address)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--direct-only", action="store_true", help="exercise the installation without the optional browser")
    parser.add_argument("--install-dir", type=Path, default=ROOT, help="directory containing the trusted Compose files")
    args = parser.parse_args()
    browser = not args.direct_only
    install = args.install_dir.resolve(strict=True)
    with tempfile.TemporaryDirectory() as temp:
        folder = Path(temp)
        tls = certificate(folder / "certs")
        https, speaker = ports()
        compose = project(folder, https, speaker, install)
        fresh = project(folder, https, speaker, install)
        check_ports(compose)
        cleanup = ("down", "--volumes", "--rmi", "local")
        try:
            compose("build", browser=browser)
            try:
                fresh("build", browser=browser)
                exercise(compose, fresh, tls, f"https://{IP}:{https}", f"http://{IP}:{speaker}", browser)
            finally:
                fresh(*cleanup, browser=browser, streams=True)
        finally:
            compose(*cleanup, browser=browser, streams=True)
    print("Setup, recovery, session revocation, addresses, restore, log checks and speaker ports passed.")
    print("WebRTC picture, profile restore and erasure passed." if browser else "Direct-only run. Browser checks excluded.")


if __name__ == "__main__":
    main()
