"""Build a Linux Compose kit inside the offline compiler container."""
import gzip
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import platform
import re
import subprocess
import tarfile
import tomllib

TARGETS = {"amd64": "x86_64-unknown-linux-gnu", "arm64": "aarch64-unknown-linux-gnu"}
PROGRAMS = {"opry": Path("."), "opry-rtc": Path("browser/rtc")}


def check_elf(binary: bytes, arch: str) -> None:
    machine = {"amd64": 62, "arm64": 183}.get(arch)
    if not machine or binary[:6] != b"\x7fELF\x02\x01" or binary[18:20] != machine.to_bytes(2, "little"):
        raise ValueError(f"Expected a Linux {arch} executable")


INPUTS = (
    "licenses/Apache-2.0.txt", "licenses/MPL-2.0.txt",
    "INSTALL.md", "LICENSE", "PRIVACY.md", "THIRD_PARTY_NOTICES.md", "SECURITY.md", "CHANGELOG.md", "integrations/README.md", "Cargo.lock",
    "Dockerfile", ".dockerignore", "household.env.example", "compose.yaml", "scripts/verify_image.py",
    "compose.browser.yaml", "compose.pools.yaml", "compose.speakers.yaml", "compose.apps.yaml", "voice/render.py", "sound/README.md",
    "browser/Dockerfile", "browser/Dockerfile.dockerignore", "browser/policy.json", "browser/rtc/Cargo.lock",
    "browser/seccomp.json", "browser/seccomp.LICENSE", "browser/seccomp.NOTICE",
    "browser/start.sh", "browser/chromium.sh", "browser/desk.sh",
    "browser/fixture.html", "browser/fixture.css", "browser/fixture.js",
)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def read(root, name):
    path = root / name
    if path.resolve(strict=True) != root.resolve() / name or not path.is_file():
        raise ValueError(f"Expected regular file: {name}")
    return path.read_bytes()


def install_files(root):
    # Never recursively copy a checkout, previous build, running profile or local settings.
    files = {name: read(root, name) for name in INPUTS}
    # These links refer to files that live only in the full source distribution.
    files["THIRD_PARTY_NOTICES.md"] = files["THIRD_PARTY_NOTICES.md"].replace(
        b"included in [this copy](contracts/README.md)", b"in the source tree"
    )
    return files


def notices(root):
    files = {}
    for path in root.rglob("*"):
        licence_dir = path.parent == root / "LICENSES" and path.suffix == ".txt"
        if path.is_file() and (licence_dir or re.fullmatch(r"(licen[cs]e|copying|notice|copyright|unlicense)([._-].*)?", path.name, re.I)):
            name = path.relative_to(root).as_posix()
            files[name] = read(root, name)
    if not any(("/" not in name or name.startswith("LICENSES/")) and data.strip() for name, data in files.items()):
        raise ValueError(f"No root licence text for {root.name}")
    return files


# These exact published crates omit a standalone licence. Use the reviewed
# terms in the source distribution, including on offline cross builds.
SUPPLEMENTAL = {
    ("asn1-rs-impl", "0.2.0", "MIT/Apache-2.0"): "Apache-2.0",
    ("kbkdf", "0.1.0-rc.1", "MIT OR Apache-2.0"): "Apache-2.0",
    ("crypto-glue", "0.2.3", "MPL-2.0"): "MPL-2.0",
    **{(name, "0.6.3", "MPL-2.0"): "MPL-2.0"
       for name in ("webauthn-attestation-ca", "webauthn-rs", "webauthn-rs-core", "webauthn-rs-proto")},
}
TERM_DIGESTS = {
    "Apache-2.0": "a60eea817514531668d7e00765731449fe14d059d3249e0bc93b36de45f759f2",
    "MPL-2.0": "1f256ecad192880510e84ad60474eab7589218784b9a50bc7ceee34c2b91f1d5",
}


def crate_notices(package, packages):
    terms = SUPPLEMENTAL.get((package["name"], package["version"], package["license"]))
    if terms:
        name = terms + ".txt"
        text = read(Path(__file__).resolve().parents[1] / "licenses", name)
        if digest(text) != TERM_DIGESTS[terms]:
            raise ValueError(f"Review changed {terms} text")
        return {name: text}
    root = Path(package["manifest_path"]).parent
    # These three workspace members omit the repository's MIT file from their crates.
    # The checked upstream revisions and the pinned str0m crate have identical text.
    members = {("is", "0.12.1"), ("str0m-openssl", "0.7.0"), ("str0m-proto", "0.8.0")}
    if (package["name"], package["version"]) not in members:
        return notices(root)
    owner, = [p for p in packages.values() if p["name"] == "str0m"]
    text = read(Path(owner["manifest_path"]).parent, "LICENSE-MIT.txt")
    if package["license"] != "MIT OR Apache-2.0" or digest(text) != "5b460f37be48ac4cf2181596181cc6cae432fc2caae05944873f380730829a4b":
        raise ValueError("Review updated WebRTC workspace licence")
    return {"LICENSE-MIT.txt": text}


def standard_library(root: Path) -> dict[str, bytes]:
    # Cargo's artifact stream omits the precompiled Rust standard library.
    names = ["COPYRIGHT-library.html", *(p.relative_to(root).as_posix() for p in (root / "licenses").glob("*.txt"))]
    files = {"licenses/rust/" + name: read(root, name) for name in names}
    if not {"licenses/MIT.txt", "licenses/Apache-2.0.txt"}.issubset(names) or not all(data.strip() for data in files.values()):
        raise ValueError("Missing Rust standard library notices")
    return files


def build(arch, program):
    # Use the compiler's actual artifact list, including build tools and proc macros.
    command = ["cargo", "build", "--target", TARGETS[arch], "--release", "--locked", "--offline", "--bin", program,
               "--manifest-path", str(PROGRAMS[program] / "Cargo.toml"),
               "--target-dir", "/tmp/bundle-target", "--message-format=json-render-diagnostics"]
    if program == "opry":
        command.extend(["--features", "webrtc"])
    output = subprocess.check_output(command)
    used = set()
    binaries = []
    for line in output.splitlines():
        message = json.loads(line)
        if message["reason"] == "compiler-artifact":
            used.add(message["package_id"])
            if message["target"]["name"] == program and message["executable"]:
                if program == "opry" and "webrtc" not in message["features"]:
                    raise ValueError("Trunk built without WebRTC")
                binaries.append(Path(message["executable"]))
    executable, = binaries
    binary = executable.read_bytes()
    check_elf(binary, arch)
    return binary, used


def inventory(used, files, arch, program):
    root = PROGRAMS[program]
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--locked", "--offline", "--format-version", "1",
        "--manifest-path", str(root / "Cargo.toml"),
        "--filter-platform", TARGETS[arch],
    ]))
    packages = {p["id"]: p for p in metadata["packages"]}
    lock = tomllib.loads((root / "Cargo.lock").read_text(encoding="utf-8"))
    checksums = {(p["name"], p["version"], p["source"]): p["checksum"] for p in lock["package"] if "source" in p}
    own = metadata["resolve"]["root"]
    if own not in used or len(used) < 2:
        raise ValueError("Incomplete Cargo build record")
    entries = []
    for package_id in sorted(used - {own}):
        p = packages[package_id]
        name, version = p["name"], p["version"]
        path = Path(p["manifest_path"]).parent
        texts = crate_notices(p, packages)
        prefix = f"licenses/{name}-{version}/"
        files.update({prefix + key: data for key, data in texts.items()})
        entries.append({"name": name, "version": version, "license": p["license"],
                        "crate_sha256": checksums[name, version, p["source"]], "notices": sorted(prefix + n for n in texts)})
        if name == "libsqlite3-sys":
            sqlite = read(path, "sqlite3/sqlite3.c")
            sqlite_version = re.search(rb'#define SQLITE_VERSION\s+"([^"]+)"', sqlite)
            if not sqlite_version:
                raise ValueError("Could not identify bundled SQLite")
            files[prefix + "sqlite3-header.txt"] = sqlite.split(b"*/", 1)[0] + b"*/\n"
            entries[-1]["bundled_sqlite"] = {"version": sqlite_version[1].decode(), "source_sha256": digest(sqlite)}
    return packages[own]["version"], entries


def archive(folder, files):
    stream = io.BytesIO()
    with tarfile.open(fileobj=stream, mode="w") as tar:
        for name, data in sorted(files.items()):
            path = PurePosixPath(name)
            if path.is_absolute() or ".." in path.parts or "\\" in name or path.as_posix() != name:
                raise ValueError(f"Unsafe archive path: {name}")
            entry = tarfile.TarInfo(f"{folder}/{name}")
            entry.mode = 0o755 if name in ("dist/opry", "dist/opry-rtc") else 0o644
            entry.size = len(data)
            tar.addfile(entry, io.BytesIO(data))
    return gzip.compress(stream.getvalue(), mtime=0)


def main():
    revision = os.environ["OPRY_BUILD_REV"]
    arch = os.environ["OPRY_BUNDLE_ARCH"]
    if arch not in TARGETS:
        raise ValueError("Unsupported release architecture")
    if platform.system() != "Linux" or platform.machine() != "x86_64" or not re.fullmatch("[0-9a-f]{40}", revision):
        raise ValueError("Run sh scripts/build-linux.sh --bundle from the release checkout on Linux x86-64")
    files = install_files(Path.cwd())
    rust = subprocess.check_output(["rustc", "-V"], text=True).strip()
    sysroot = Path(subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip())
    library = standard_library(sysroot / "share/doc/rust")
    files.update(library)
    records = {}
    for program, root in PROGRAMS.items():
        binary, used = build(arch, program)
        version, crates = inventory(used, files, arch, program)
        files["dist/" + program] = binary
        records[program] = {"version": version, "binary_sha256": digest(binary),
                            "cargo_lock_sha256": digest(files[(root / "Cargo.lock").as_posix()]),
                            "compiled_crates_including_build_tools": crates}
    version = records["opry"]["version"]
    if records["opry-rtc"]["version"] != version:
        raise ValueError("Worker and trunk release versions differ")
    folder = f"opry-{version}-linux-{arch}"
    record = {**records["opry"], "worker": records["opry-rtc"], "commit": revision, "target": TARGETS[arch],
              "rustc": rust, "standard_library_notices": sorted(library)}
    files["BUILD.json"] = (json.dumps(record, indent=2) + "\n").encode()
    files["SHA256SUMS"] = "".join(f"{digest(data)}  {name}\n" for name, data in sorted(files.items())).encode()
    output = Path("/out") / (folder + ".tar.gz")
    data = archive(folder, files)
    output.write_bytes(data)
    checksum = f"{digest(data)}  {output.name}\n"
    output.with_suffix(".gz.sha256").write_text(checksum, encoding="ascii")
    print(f"Packaged {len(files)} files including notices for the trunk and WebRTC worker")
    print(checksum, end="")


if __name__ == "__main__":
    main()
