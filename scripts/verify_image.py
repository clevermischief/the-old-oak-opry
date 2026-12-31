"""Verify the household and browser images for an authenticated Linux bundle and pin Compose."""

import argparse
import base64
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

HOSTS = {"hub": "docker.io", "ghcr": "ghcr.io"}
IMAGES = {"household": "the-old-oak-opry", "browser": "the-old-oak-opry-browser"}
MANIFEST = "application/vnd.oci.image.manifest.v1+json"
PREDICATE = "https://sigstore.dev/cosign/sign/v1"


def repositories(name):
    return {key: f"{host}/clevermischief/{IMAGES[name]}" for key, host in HOSTS.items()}


def payloads(name):
    return {name + "-source-and-notices.tar": "application/x-tar", name + ".cdx.json": "application/vnd.cyclonedx+json"}


def sha(data):
    return hashlib.sha256(data).hexdigest()


def read_json(raw):
    def unique(pairs):
        if len(pairs) != len(dict(pairs)):
            raise ValueError("Duplicate JSON field")
        return dict(pairs)

    return json.loads(raw, object_pairs_hook=unique)


def check_record(record, key, build):
    if (record["purpose"] != "release" or record["platform"] != "linux/amd64"
            or build["target"] != "x86_64-unknown-linux-gnu" or record["version"] != build["version"]
            or not re.fullmatch("[0-9a-f]{40}", build["commit"]) or record["revision"] != build["commit"]
            or record["cosign_pub_sha256"] != sha(key) or set(record["images"]) != set(IMAGES)):
        raise ValueError("Release, build, key or image mismatch")
    digests = []
    for name, entry in record["images"].items():
        if entry["repositories"] != repositories(name):
            raise ValueError("Unexpected registry")
        if (set(entry["manifests"]) != {"image", "source"} or set(entry["sha256"]) != set(payloads(name))
                or not all(re.fullmatch("[0-9a-f]{64}", v) for v in entry["sha256"].values())):
            raise ValueError("Invalid image or source digests")
        digests.extend(entry["manifests"].values())
    if len(set(digests)) != len(digests) or not all(re.fullmatch("sha256:[0-9a-f]{64}", v) for v in digests):
        raise ValueError("Invalid image or source digests")


def endorsements(folder, signers, build, work):
    for name in ("cosign.pub", "release.json"):
        data = (folder / name).read_bytes()
        subprocess.run(["ssh-keygen", "-Y", "verify", "-I", "opry-release", "-f", signers,
                        "-n", "cosign@theoldoakopry.com", "-s", folder / (name + ".sig")],
                       input=data, check=True, timeout=30)
        (work / name).write_bytes(data)
    raw = (work / "release.json").read_bytes()
    record = read_json(raw)
    check_record(record, (work / "cosign.pub").read_bytes(), build)
    return record, sha(raw)


def check_statement(bundle, digest, record_hash):
    envelope = read_json(bundle)["dsseEnvelope"]
    statement = read_json(base64.b64decode(envelope["payload"], validate=True))
    annotations = {"opry-purpose": "release", "opry-release-sha256": record_hash}
    if (statement["predicateType"] != PREDICATE or statement["_type"] != "https://in-toto.io/Statement/v1"
            or statement["subject"] != [{"digest": {"sha256": digest[7:]}, "annotations": annotations}]):
        raise ValueError("Signature does not bind this manifest to the release record")


def verify_manifest(work, ref, digest, signature, record_hash):
    raw = subprocess.check_output(["oras", "manifest", "fetch", f"{ref}@{digest}"], timeout=90)
    if "sha256:" + sha(raw) != digest or read_json(raw)["mediaType"] != MANIFEST:
        raise ValueError("Registry returned a different manifest")
    check_statement(signature, digest, record_hash)
    (work / "bundle.json").write_bytes(signature)
    (work / "manifest.json").write_bytes(raw)
    # This release uses a directly trusted key with detached, offline signatures.
    subprocess.run(["cosign", "verify-blob-attestation", "--bundle", "bundle.json", "--key", "cosign.pub",
                    "--trusted-root", "root.json", "--type", PREDICATE, "--rekor-threshold=0",
                    "--timestamp-threshold=0", "manifest.json"], cwd=work, check=True, timeout=90)
    return raw


def check_attachment(source, image, name, hashes):
    doc = read_json(source)
    subject = {"mediaType": MANIFEST, "digest": "sha256:" + sha(image), "size": len(image)}
    if (doc["artifactType"] != "application/vnd.theoldoakopry.source.v1" or doc["subject"] != subject
            or len(doc["layers"]) != len(hashes)):
        raise ValueError("Wrong source attachment for this image")
    expected = payloads(name)
    for layer in doc["layers"]:
        title = layer["annotations"]["org.opencontainers.image.title"]
        kind = expected.pop(title, None)
        if kind is None or layer["mediaType"] != kind or layer["digest"] != "sha256:" + hashes[title] or "urls" in layer:
            raise ValueError("Unexpected source or SBOM layer")
    if expected:
        raise ValueError("Missing source or SBOM")


def receive_source(ref, folder, hashes):
    folder.mkdir(parents=True)
    subprocess.run(["oras", "pull", ref, "--output", folder], check=True)
    if {p.name for p in folder.iterdir()} != set(hashes):
        raise ValueError("Unexpected source files")
    for name in hashes:
        with (folder / name).open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != hashes[name]:
                raise ValueError(f"Incorrect downloaded hash for {name}")


def replace_once(template, old, new):
    if template.count(old) != 1:
        raise ValueError("Expected the original Compose files from this bundle")
    return template.replace(old, new)


def compose(template, household):
    return replace_once(template, "    build:\n      context: .\n      target: household\n", f"    image: {household}\n")


def compose_browser(template, household, browser):
    """The gateway runs from the household image. Chrome is still added to the verified base on this machine."""
    gateway = f"    image: {household}\n    command: [web-access]\n    tmpfs: [/data]\n"
    result = replace_once(template, "    build:\n      context: .\n      target: gateway\n", gateway)
    return replace_once(result, "${OPRY_BROWSER_BASE:-household-browser}", browser)


def verify_pair(work, folder, name, entry, registry, fingerprint):
    repo, data = entry["repositories"][registry], {}
    for kind, digest in entry["manifests"].items():
        signature = (folder / f"{name}-{kind}.sigstore.json").read_bytes()
        data[kind] = verify_manifest(work, repo, digest, signature, fingerprint)
    check_attachment(data["source"], data["image"], name, entry["sha256"])
    return {kind: f"{repo}@{digest}" for kind, digest in entry["manifests"].items()}


def verify(root, folder, signers, registry, output=None):
    build = read_json((root / "BUILD.json").read_bytes())
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        record, fingerprint = endorsements(folder, signers, build, work)
        (work / "root.json").write_text('{"mediaType":"application/vnd.dev.sigstore.trustedroot+json;version=0.1"}')
        refs = {name: verify_pair(work, folder, name, record["images"][name], registry, fingerprint) for name in IMAGES}
    household, browser = refs["household"]["image"], refs["browser"]["image"]
    files = {"compose.image.yaml": compose((root / "compose.yaml").read_text(encoding="utf-8"), household)}
    for option in ("browser", "pools"):
        template = (root / f"compose.{option}.yaml").read_text(encoding="utf-8")
        files[f"compose.image.{option}.yaml"] = compose_browser(template, household, browser)
    if any((root / name).exists() for name in files):
        raise ValueError("Start from a newly extracted bundle: a generated Compose file already exists")
    if output:
        for name in IMAGES:
            receive_source(refs[name]["source"], output / name, record["images"][name]["sha256"])
    for name, content in files.items():
        with (root / name).open("xb") as stream:
            stream.write(content.encode())
    print(f"Verified Opry {build['version']} at {build['commit']}")
    for name in IMAGES:
        print(f"{name} image {refs[name]['image']}\n{name} source and SBOM {refs[name]['source']}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("registry", choices=HOSTS)
    parser.add_argument("signatures", type=Path)
    parser.add_argument("--signers", type=Path, required=True)
    parser.add_argument("--source-output", type=Path, help="New directory for both images' source, notices and SBOM")
    args = parser.parse_args()
    try:
        verify(Path.cwd(), args.signatures, args.signers, args.registry, args.source_output)
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        sys.exit(f"Verification failed. Do not start the image. {error}")
