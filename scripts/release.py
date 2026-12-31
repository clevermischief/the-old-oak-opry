"""Prepare or verify the source and Linux downloads for an explicitly reviewed public commit."""

import argparse
from datetime import datetime, timezone
import io
import json
import os
from pathlib import Path, PurePosixPath
import re
import struct
import subprocess
import tarfile
import tomllib
import zipfile

from package_linux import TARGETS, check_elf, digest, install_files, read

NAMESPACE = "release@theoldoakopry.com"


def git(root: Path, *args: str) -> bytes:
    return subprocess.check_output(["git", *args], cwd=root)


def release_heading(changelog: str) -> str:
    lines = iter(changelog.splitlines())
    heading = next((line for line in lines if line.startswith("## ")), "")
    if heading.strip() == "## Unreleased":
        heading = next((line for line in lines if line.strip()), "")
        if not heading.startswith("## "):
            raise ValueError("Move pending changes into the release notes before tagging")
    return heading


def candidate(root: Path, revision: str) -> str:
    if not re.fullmatch("[0-9a-f]{40}", revision) or git(root, "rev-parse", "HEAD").decode().strip() != revision:
        raise ValueError("Check out the reviewed full public commit")
    if git(root, "status", "--porcelain", "--untracked-files=all") or not git(root, "ls-files", "ARCHITECTURE.md"):
        raise ValueError("Use a clean public checkout")
    version = tomllib.loads(read(root, "Cargo.toml").decode())["package"]["version"]
    heading = release_heading(read(root, "CHANGELOG.md").decode())
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version) or not heading.startswith(f"## {version} "):
        raise ValueError("Check the release version and heading")
    tag = f"refs/tags/v{version}"
    if tag not in git(root, "tag", "--points-at", revision, "--format=%(refname)").decode().splitlines():
        raise ValueError(f"Expected {tag} on the reviewed commit")
    return version


def checksum(name: str, data: bytes) -> bytes:
    return f"{digest(data)}  {name}\n".encode("ascii")


def verify_digest(folder: Path, name: str, data: bytes, signers: Path) -> None:
    expected = checksum(name, data)
    if read(folder, name + ".sha256") != expected:
        raise ValueError(f"Incorrect filename or checksum for {name}")
    signature = folder / (name + ".sha256.sig")
    subprocess.run(["ssh-keygen", "-Y", "verify", "-I", "opry-release", "-n", NAMESPACE,
                    "-f", str(signers), "-s", str(signature)], input=expected, check=True)


def check_paths(actual: set[str], expected: set[str]) -> None:
    if actual != expected:
        raise ValueError(f"Missing or unexpected files: {sorted(actual ^ expected)}")


def contents(data: bytes, prefix: str) -> dict[str, bytes]:
    files = {}
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        for entry in archive:
            name = entry.name.removeprefix(prefix + "/")
            if (name == entry.name or name in files or not entry.isfile() or "\\" in name
                    or any(p in {"", ".", ".."} for p in name.split("/"))):
                raise ValueError("Invalid archive entry")
            if entry.mode != (0o755 if name in ("dist/opry", "dist/opry-rtc") else 0o644):
                raise ValueError(f"Incorrect mode for {name}")
            stream = archive.extractfile(entry)
            if stream is None:
                raise ValueError(f"Unreadable entry {name}")
            files[name] = stream.read()
    return files


def crate_notices(record: dict, files: dict[str, bytes], lock_path: str, required: set[str]) -> set[str]:
    lock = tomllib.loads(files[lock_path].decode())["package"]
    crates = {(p["name"], p["version"]): p["checksum"] for p in lock if "checksum" in p}
    names = set()
    for crate in record["compiled_crates_including_build_tools"]:
        name, version = crate["name"], crate["version"]
        prefix = f"licenses/{name}-{version}/"
        if crates.pop((name, version), None) != crate["crate_sha256"] or not crate["notices"]:
            raise ValueError(f"Missing or duplicate crate, wrong checksum or missing notices for {name}")
        for path in crate["notices"]:
            if not path.startswith(prefix):
                raise ValueError(f"Unexpected notice path for {name}")
            names.add(path)
        required.discard(name)
        if name == "libsqlite3-sys":
            names.add(prefix + "sqlite3-header.txt")
    if required:
        raise ValueError(f"Missing dependency records for {sorted(required)}")
    return names


def check_notices(record: dict, files: dict[str, bytes]) -> set[str]:
    names = set(record["standard_library_notices"])
    required = {"licenses/rust/COPYRIGHT-library.html", "licenses/rust/licenses/MIT.txt", "licenses/rust/licenses/Apache-2.0.txt"}
    if not required <= names or any(not name.startswith("licenses/rust/") for name in names):
        raise ValueError("Missing or unexpected Rust standard library notices")
    names.update(crate_notices(record, files, "Cargo.lock", {"libsqlite3-sys"}))
    names.update(crate_notices(record["worker"], files, "browser/rtc/Cargo.lock", {"str0m", "str0m-openssl", "str0m-proto", "is"}))
    if not all(files.get(path, b"").strip() for path in names):
        raise ValueError("Missing dependency notices")
    return names


def check_bundle(root: Path, data: bytes, version: str, revision: str, arch: str) -> None:
    files = contents(data, f"opry-{version}-linux-{arch}")
    check_elf(files["dist/opry"], arch)
    check_elf(files["dist/opry-rtc"], arch)
    record = json.loads(files["BUILD.json"])
    worker = record["worker"]
    if (worker["version"] != version or worker["binary_sha256"] != digest(files["dist/opry-rtc"])
            or worker["binary_sha256"] == digest(files["dist/opry"])
            or worker["cargo_lock_sha256"] != digest(files["browser/rtc/Cargo.lock"])):
        raise ValueError("Unexpected WebRTC worker build identity")
    rust = tomllib.loads(read(root, "rust-toolchain.toml").decode())["toolchain"]["channel"]
    if (record["commit"] != revision or record["version"] != version or record["target"] != TARGETS[arch]
            or not record["rustc"].startswith(f"rustc {rust} ") or record["binary_sha256"] != digest(files["dist/opry"])
            or record["cargo_lock_sha256"] != digest(files["Cargo.lock"])):
        raise ValueError("Unexpected release build identity")
    expected = install_files(root)
    if any(files.get(name) != data for name, data in expected.items()):
        raise ValueError("Installation inputs differ from the tagged checkout")
    check_paths(set(files), set(expected) | check_notices(record, files) | {"BUILD.json", "SHA256SUMS", "dist/opry", "dist/opry-rtc"})
    if files.pop("SHA256SUMS") != b"".join(checksum(name, files[name]) for name in sorted(files)):
        raise ValueError("Incomplete or incorrect inner checksums")


def source_archive(root: Path, version: str, revision: str) -> bytes:
    # A zip entry stores local time. Archive in UTC so a download never shows the build machine's time zone.
    return subprocess.check_output(["git", "archive", "--format=zip", f"--prefix=opry-{version}/", revision],
                                   cwd=root, env={**os.environ, "TZ": "UTC"})


def zone_seconds(entry: zipfile.ZipInfo) -> float:
    """Return how far an entry's stored local time is from its UTC timestamp field."""
    extra = entry.extra
    while len(extra) >= 4:
        tag, size = struct.unpack("<HH", extra[:4])
        if tag == 0x5455 and size >= 5 and extra[4] & 1:
            utc = struct.unpack("<i", extra[5:9])[0]
            return datetime(*entry.date_time, tzinfo=timezone.utc).timestamp() - utc
        extra = extra[4 + size:]
    raise ValueError(f"No UTC timestamp for {entry.filename}")


def check_source(root: Path, data: bytes, version: str, revision: str) -> None:
    prefix = f"opry-{version}/"
    expected = {prefix + path.decode() for path in git(root, "ls-tree", "-r", "--name-only", "-z", revision).split(b"\0") if path}
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        if archive.comment != revision.encode() or len(set(archive.namelist())) != len(archive.namelist()):
            raise ValueError("Wrong source commit or repeated archive name")
        # Stored times have a two-second resolution. Any larger gap is a time zone offset.
        if any(abs(zone_seconds(entry)) > 2 for entry in archive.infolist()):
            raise ValueError("Source archive records a local time zone. Build it in UTC")
        folders = {str(parent) + "/" for path in expected for parent in PurePosixPath(path).parents if str(parent) != "."}
        check_paths(set(archive.namelist()), expected | folders)
        for path in expected:
            mode = archive.getinfo(path).external_attr >> 16
            if mode & 0o170000 not in (0, 0o100000) or archive.read(path) != read(root, path.removeprefix(prefix)):
                raise ValueError(f"Source mismatch for {path}")


def build_bundle(root: Path, version: str, revision: str, name: str, arch: str) -> bytes:
    subprocess.run(["sh", "scripts/build-linux.sh", "--bundle", arch], check=True)
    if candidate(root, revision) != version:
        raise ValueError("Release changed during build")
    data = read(root / "dist", name)
    if read(root / "dist", name + ".sha256") != checksum(name, data):
        raise ValueError(f"Build checksum mismatch for {arch}")
    check_bundle(root, data, version, revision, arch)
    return data


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["prepare", "verify"])
    parser.add_argument("commit", help="full public commit approved for this version")
    parser.add_argument("directory", type=Path, help="release files outside the checkout")
    parser.add_argument("--signers", type=Path, help="independently trusted OpenSSH allowed signers file")
    args = parser.parse_args()
    root = Path.cwd().resolve()
    folder = args.directory.resolve()
    if folder.is_relative_to(root) or (args.action == "verify") != bool(args.signers):
        parser.error("Use an external directory. Supply --signers only and always for verify.")
    version = candidate(root, args.commit)
    source = f"opry-{version}-source.zip"
    bundles = {f"opry-{version}-linux-{arch}.tar.gz": arch for arch in TARGETS}
    if args.action == "prepare":
        if folder.exists() or git(root, "ls-files", "--others") or "OPRY_RUST_IMAGE" in os.environ:
            parser.error("Use a fresh clone, a new output directory and the pinned compiler image")
        downloads = {name: build_bundle(root, version, args.commit, name, arch) for name, arch in bundles.items()}
        archive = source_archive(root, version, args.commit)
        check_source(root, archive, version, args.commit)
        folder.mkdir()
        downloads[source] = archive
        for name, payload in downloads.items():
            (folder / name).write_bytes(payload)
            (folder / (name + ".sha256")).write_bytes(checksum(name, payload))
        print("Prepared unsigned downloads for review", args.commit)
    else:
        if args.signers.resolve(strict=True).is_relative_to(folder):
            parser.error("Keep trusted signers outside the downloads")
        check_paths({p.name for p in folder.iterdir()}, {n + s for n in (*bundles, source) for s in ("", ".sha256", ".sha256.sig")})
        for name in (source, *bundles):
            data = read(folder, name)
            verify_digest(folder, name, data, args.signers)
            if name in bundles:
                check_bundle(root, data, version, args.commit, bundles[name])
            else:
                check_source(root, data, version, args.commit)
        print("Verified source, AMD64 and ARM64 signed downloads against", args.commit)


if __name__ == "__main__":
    main()
