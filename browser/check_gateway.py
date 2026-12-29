"""Prove the local-media grant against a disposable peer with no Internet route."""

from pathlib import Path
import ipaddress
import secrets
import subprocess

ROOT = Path(__file__).resolve().parents[1]
PYTHON = "python:3.13-slim"
PEER = """
import socket
with socket.create_server(('',443)) as server:
    print('ready', flush=True)
    while True:
        conn,_ = server.accept()
        print('accepted', flush=True)
        with conn:
            while data := conn.recv(32):
                conn.sendall(data)
"""
CLIENT = r"""
import json,socket,time
def channel(area, name):
    sock = socket.socket(socket.AF_UNIX)
    sock.settimeout(4)
    sock.connect('/run/opry-'+area+'/'+name+'.sock')
    return sock

def control(change=None):
    with channel('control','policy') as sock:
        sock.sendall(json.dumps(change).encode())
        sock.shutdown(socket.SHUT_WR)
        return json.load(sock.makefile())

def connect(host, status):
    sock = channel('web','access')
    sock.sendall(('CONNECT '+host+':443 HTTP/1.1\r\n\r\n').encode())
    data = b''
    while not data.endswith(b'\r\n\r\n'):
        part = sock.recv(1024)
        assert part and len(data) < 1024
        data += part
    assert data.split()[1] == str(status).encode()
    return sock

for _ in range(50):
    try:
        old = control()
        break
    except (FileNotFoundError,ConnectionRefusedError):
        time.sleep(0.1)
else:
    raise RuntimeError('gateway never started')
assert not old['enabled']
connect('media.test',403).close()
grant = control(dict(preview=old['preview'],enable=True,confirm=True))
assert grant['enabled']
connect('other.test',403).close()
with connect('media.test',200) as tunnel:
    tunnel.sendall(b'fixture')
    assert tunnel.recv(7) == b'fixture'
    assert not control(dict(preview=grant['preview'],enable=False,confirm=True))['enabled']
    assert tunnel.recv(1) == b''
try:
    control(dict(preview=old['preview'],enable=True,confirm=True))
except json.JSONDecodeError:
    pass
else:
    raise RuntimeError('withdrawn approval could be replayed')
connect('media.test',403).close()
"""


def docker(*args):
    return subprocess.check_output(["docker", *args], cwd=ROOT, timeout=180, text=True).strip()


def main():
    name = "opry-policy-" + secrets.token_hex(8)
    peer, gateway = name + "-media", name + "-gateway"
    data, control = name + "-web", name + "-control"
    image = docker("build", "--quiet", "--target", "gateway", ".").splitlines()[-1]
    docker("network", "create", "--internal", name)
    try:
        run = ("run", "--pull", "never", "-d", "--network", name, "--read-only", "--cap-drop", "ALL")
        docker(*run, "--network-alias", "media.test", "--network-alias", "other.test",
               "--name", peer, PYTHON, "python", "-c", PEER)
        address = docker("inspect", "-f", "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}", peer)
        assert ipaddress.ip_address(address).is_private
        docker(*run, "--name", gateway, "-v", data + ":/run/opry-web", "-v", control + ":/run/opry-control",
               "-e", "OPRY_WEB_POOL=default", "-e", "OPRY_WEB_SERVER=192.168.252.1",
               "-e", "OPRY_HOME_NETWORKS=" + address + "/32", "-e", "OPRY_WEB_MEDIA=media.test=" + address,
               image)
        client = ("run", "--rm", "--pull", "never", "--network", "none", "--read-only", "--cap-drop", "ALL",
                  "--user", "1002:100", "-v", data + ":/run/opry-web:ro", "-v", control + ":/run/opry-control:ro",
                  PYTHON, "python", "-c")
        docker(*client, CLIENT)
        docker("stop", gateway)
        docker(*client, CLIENT.split("for _ in range(")[0] + """
try:
    channel('web','access')
except OSError:
    pass
else:
    raise RuntimeError('route remained open')
""")
        assert docker("logs", peer).splitlines() == ["ready", "accepted"]
        print("PASS one approved destination, one connection, immediate withdrawal and closed gateway")
    finally:
        for args in [("rm", "-f", gateway, peer), ("volume", "rm", data, control), ("network", "rm", name)]:
            subprocess.run(["docker", *args], stdout=subprocess.DEVNULL, check=False, timeout=60)


if __name__ == "__main__":
    main()
