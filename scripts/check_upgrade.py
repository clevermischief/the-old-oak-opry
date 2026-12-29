"""Rehearse a legacy standalone HTTP upgrade and rollback using generated data.

Run after the Linux build with a trusted, locally built pre-TLS image as the sole argument.
Uses the household check's prerequisites. No existing data volumes are used.
"""

import contextlib
import http.cookiejar
import json
import re
import secrets
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

from check_household import IP, certificate, ports, project


def docker(*args, data=None):
    return subprocess.check_output(["docker", *args], input=data, timeout=100)


@contextlib.contextmanager
def legacy(image, port, archive=None):
    volume = docker("volume", "create", "opry-upgrade-" + secrets.token_hex(8)).decode().strip()
    common = ("run", "--rm", "--pull", "never", "--read-only", "-v", volume + ":/data")
    tar = (*common, "-i", "--network", "none", "--entrypoint", "tar", image, "-C", "/data")
    try:
        if archive is not None:
            docker(*tar, "-xf", "-", data=archive)
        container = docker(
            *common, "-d", "--tmpfs", "/tmp", "-p", f"{IP}:{port}:7460",
            "-e", "OPRY_AUTH_MODE=required", "-e", "OPRY_ENV=production",
            "-e", f"OPRY_PUBLIC_URL=http://{IP}:{port}", image,
        ).decode().strip()

        def stopped_backup():
            nonlocal container
            docker("stop", container)
            container = None
            return docker(*tar, "-cf", "-", ".")

        try:
            for _ in range(90):
                health = docker("inspect", "-f", "{{.State.Health.Status}}", container).strip()
                if health == b"healthy":
                    break
                time.sleep(1)
            else:
                raise RuntimeError("Legacy trunk did not become healthy")
            yield container, stopped_backup
        finally:
            if container:
                docker("stop", container)
    finally:
        # Docker can still be releasing an auto-removed container's volume after stop returns.
        for attempt in range(10):
            try:
                subprocess.run(["docker", "volume", "rm", volume], check=True, capture_output=True, timeout=15)
                break
            except subprocess.CalledProcessError as error:
                if attempt == 9 or b"in use" not in error.stderr:
                    raise
                time.sleep(0.5)


def phone(origin, tls=None):
    client = urllib.request.build_opener(
        urllib.request.ProxyHandler({}), urllib.request.HTTPSHandler(context=tls),
        urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()),
    )

    def api(path, body=None):
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(origin + path, data, {"Content-Type": "application/json", "Origin": origin})
        with client.open(request, timeout=10) as response:
            return json.load(response)

    return api


def snapshot(api):
    roots = api("/api/v1/roots")["roots"]
    apps = api("/api/v1/apps")["apps"]
    groups = api("/api/v1/groups")["groups"]
    if len(roots) != 1 or len(apps) != 1 or len(groups) != 2:
        raise RuntimeError("Missing or unexpected fixture data")
    address = roots[0]["branches"][0]["address"]
    with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(address, timeout=10) as response:
        if len(response.read(2048)) != 2048:
            raise RuntimeError("Saved stream unavailable")
    return address, roots[0]["name"], roots[0]["enabled"], apps, sorted(g["id"] for g in groups)


def create_legacy(image, port, login):
    with legacy(image, port) as (container, stopped_backup):
        logs = subprocess.check_output(["docker", "logs", container], stderr=subprocess.STDOUT)
        token = re.search(rb"one-time setup token: (\S+)", logs)
        if not token:
            raise RuntimeError("Expected protected legacy setup")
        api = phone(f"http://{IP}:{port}")
        api("/auth/setup", dict(login, token=token[1].decode(), credential_kind="password"))
        root = api("/api/v1/roots", {"name": "Fixture", "kind": "tone"})
        api(f"/api/v1/roots/{root['id']}/branches", {"label": "Fixture"})
        api("/api/v1/apps", {"label": "Fixture", "sessions": True, "controls": False})
        api("/api/v1/groups", {"name": "Fixture"})
        expected = snapshot(api)
        print("Previous build", api("/api/v1/info")["version"])
        return stopped_backup(), expected


def run(image, folder):
    tls = certificate(folder / "certs")
    https, speaker = ports()
    compose = project(folder, https, speaker)
    login = {"username": "fixture", "secret": secrets.token_hex(16)}
    backup, expected = create_legacy(image, speaker, login)
    try:
        compose("build", streams=True)
        compose("run", "--rm", "--no-deps", "-T", "--entrypoint", "tar", "trunk", "-C", "/data", "-xf", "-",
                streams=True, stdin=backup)
        compose("up", "-d", "--wait", "--wait-timeout", "90", "--no-build", "--pull", "never", streams=True)
        api = phone(f"https://{IP}:{https}", tls)
        api("/auth/login", login)
        print("New build", api("/api/v1/info")["version"])
        if snapshot(api) != expected:
            raise RuntimeError("Upgrade changed saved data")
        api("/api/v1/groups", {"name": "Only after the upgrade"})
    finally:
        compose("down", "--volumes", "--rmi", "local", streams=True)
    with legacy(image, speaker, backup):
        api = phone(f"http://{IP}:{speaker}")
        api("/auth/login", login)
        if snapshot(api) != expected:
            raise RuntimeError("Rollback failed to recover the original snapshot")
    print("Upgrade and matching backup rollback preserved sign-in, groups, app grants and the playing address.")


if __name__ == "__main__":
    if len(sys.argv) != 2 or sys.argv[1].startswith("-"):
        sys.exit("Usage: python scripts/check_upgrade.py <local-legacy-image>")
    image = docker("image", "inspect", "-f", "{{.Id}}", sys.argv[1]).decode().strip()
    with tempfile.TemporaryDirectory() as temp:
        run(image, Path(temp))
