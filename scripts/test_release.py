"""Release gates using disposable keys and local fixtures only."""
import base64
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest import mock
import io
import zipfile

import release
import verify_image as image
from package_linux import archive


BUNDLE = Path(__file__).resolve().parents[1]


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_require_the_exact_public_tag(self):
        def git(*args):
            return subprocess.check_output(["git", *args], cwd=self.root).decode().strip()

        git("init", "-q")
        (self.root / "Cargo.toml").write_text('[package]\nversion = "0.1.0"\n', encoding="ascii")
        (self.root / "ARCHITECTURE.md").touch()
        (self.root / "CHANGELOG.md").write_text("## Unreleased\n\n## 0.1.0 \n", encoding="ascii")
        git("add", ".")
        git("-c", "user.name=Fixture", "-c", "user.email=test@example.invalid", "commit", "--no-gpg-sign", "-qm", "Fixture")
        revision = git("rev-parse", "HEAD")
        git("-c", "tag.gpgSign=false", "tag", "v0.1.1")
        with self.assertRaises(ValueError):
            release.candidate(self.root, revision)
        git("-c", "tag.gpgSign=false", "tag", "v0.1.0")
        self.assertEqual(release.candidate(self.root, revision), "0.1.0")
        data = release.source_archive(self.root, "0.1.0", revision)
        release.check_source(self.root, data, "0.1.0", revision)
        stream = io.BytesIO(data)
        with zipfile.ZipFile(stream, "a") as source:
            source.writestr("opry-0.1.0/household.env", b"fixture")
        with self.assertRaises(ValueError):
            release.check_source(self.root, stream.getvalue(), "0.1.0", revision)
        with self.assertRaises(ValueError):
            release.candidate(self.root, "1" * 40)
        (self.root / "untracked").touch()
        with self.assertRaises(ValueError):
            release.candidate(self.root, revision)

    def test_source_archive_never_records_the_local_time_zone(self):
        def git(*args, zone="UTC"):
            env = {**os.environ, "TZ": zone, "GIT_AUTHOR_DATE": "@1700000000 +0000", "GIT_COMMITTER_DATE": "@1700000000 +0000"}
            return subprocess.check_output(["git", *args], cwd=self.root, env=env)

        git("init", "-q")
        (self.root / "README.md").write_bytes(b"fixture")  # no line ending for Git to convert
        git("add", ".")
        git("-c", "user.name=Fixture", "-c", "user.email=test@example.invalid", "commit", "--no-gpg-sign", "-qm", "Fixture")
        revision = git("rev-parse", "HEAD").decode().strip()
        # A build shell one hour east of UTC writes that hour into every entry.
        local = git("archive", "--format=zip", "--prefix=opry-0.1.0/", revision, zone="XXX-1")
        with zipfile.ZipFile(io.BytesIO(local)) as source:
            self.assertEqual({release.zone_seconds(entry) for entry in source.infolist()}, {3600.0})
        with self.assertRaisesRegex(ValueError, "time zone"):
            release.check_source(self.root, local, "0.1.0", revision)
        # The release archive is built in UTC whatever the shell is set to.
        with mock.patch.dict(os.environ, {"TZ": "XXX-1"}):
            data = release.source_archive(self.root, "0.1.0", revision)
        with zipfile.ZipFile(io.BytesIO(data)) as source:
            self.assertEqual({release.zone_seconds(entry) for entry in source.infolist()}, {0.0})
        release.check_source(self.root, data, "0.1.0", revision)

    def test_require_empty_unreleased_section_when_tagging(self):
        for heading in ("## 0.1.0 Initial", "## Unreleased\n\n## 0.1.0 Initial"):
            self.assertEqual(release.release_heading(heading), "## 0.1.0 Initial")
        for heading in ("## Unreleased\n- Pending\n## 0.1.0 Initial", "## Unreleased"):
            with self.assertRaises(ValueError):
                release.release_heading(heading)

    def test_reject_incomplete_or_extra_archive_entries(self):
        for name in ("household.env", "browser/chrome.deb"):
            with self.subTest(name=name), self.assertRaises(ValueError):
                data = archive("opry", {"dist/opry": b"demo", name: b"extra"})
                release.check_paths(set(release.contents(data, "opry")), {"dist/opry"})
        with self.assertRaises(ValueError):
            release.contents(archive("elsewhere", {"dist/opry": b"demo"}), "opry")
        with self.assertRaises(ValueError):
            release.check_paths({"dist/opry"}, {"dist/opry", "LICENSE"})

    def test_worker_must_be_executable_and_have_its_own_notices(self):
        complete = archive("kit", {"dist/opry": b"trunk", "dist/opry-rtc": b"worker"})
        self.assertEqual(release.contents(complete, "kit")["dist/opry-rtc"], b"worker")
        worker = {"compiled_crates_including_build_tools": []}
        lock = "browser/rtc/Cargo.lock"
        with self.assertRaisesRegex(ValueError, "str0m"):
            release.crate_notices(worker, {lock: b"package = []"}, lock, {"str0m"})

    def test_verify_only_the_expected_download_with_the_trusted_key(self):
        key = self.root / "fixture"
        signers = self.root / "allowed"
        run = subprocess.check_call
        run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "test", "-f", str(key)])
        public = key.with_suffix(".pub").read_bytes()
        signers.write_bytes(b"opry-release " + public)
        name = "opry-0.1.0-linux-amd64.tar.gz"
        digest = self.root / (name + ".sha256")
        digest.write_bytes(release.checksum(name, b"fixture"))
        run(["ssh-keygen", "-Y", "sign", "-n", release.NAMESPACE, "-f", str(key), str(digest)])
        release.verify_digest(self.root, name, b"fixture", signers)
        with self.assertRaises(ValueError):
            release.verify_digest(self.root, name, b"changed", signers)
        swapped = name.replace("amd64", "arm64")
        (self.root / (swapped + ".sha256")).write_bytes(digest.read_bytes())
        with self.assertRaises(ValueError):
            release.verify_digest(self.root, swapped, b"fixture", signers)
        signers.write_bytes(b"unrelated " + public)
        with self.assertRaises(subprocess.CalledProcessError):
            release.verify_digest(self.root, name, b"fixture", signers)
        signers.write_bytes(b"opry-release " + public)
        digest.write_bytes(release.checksum(name, b"changed"))
        with self.assertRaises(subprocess.CalledProcessError):
            release.verify_digest(self.root, name, b"changed", signers)


class ImageTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.build = {"version": "0.1.1", "target": "x86_64-unknown-linux-gnu", "commit": "a" * 40}
        self.record = {
            "version": "0.1.1", "platform": "linux/amd64", "purpose": "release", "revision": "a" * 40,
            "cosign_pub_sha256": image.sha(b"key"), "images": {
                "household": self.entry("the-old-oak-opry", "household", "1234"),
                "browser": self.entry("the-old-oak-opry-browser", "browser", "6789")},
        }

    @staticmethod
    def entry(repo, name, digits):
        pair = ["sha256:" + d * 64 for d in digits[:2]]
        return {"repositories": {"hub": "docker.io/clevermischief/" + repo, "ghcr": "ghcr.io/clevermischief/" + repo},
                "manifests": {"image": pair[0], "source": pair[1]},
                "sha256": {name + "-source-and-notices.tar": digits[2] * 64, name + ".cdx.json": digits[3] * 64}}

    def test_release_identity(self):
        image.check_record(self.record, b"key", self.build)
        for field, value in (("revision", "b" * 40), ("version", "0.1.0"), ("purpose", "test-only"),
                             ("platform", "linux/arm64"), ("cosign_pub_sha256", "0" * 64),
                             ("images", {"household": self.record["images"]["household"]})):
            with self.subTest(field=field), self.assertRaises(ValueError):
                image.check_record(dict(self.record, **{field: value}), b"key", self.build)

    def test_each_image_keeps_its_own_registry_and_digests(self):
        images = self.record["images"]
        for name, other in (("household", "browser"), ("browser", "household")):
            for field in ("repositories", "manifests", "sha256"):
                changed = dict(images, **{name: dict(images[name], **{field: images[other][field]})})
                with self.subTest(name=name, field=field), self.assertRaises(ValueError):
                    image.check_record(dict(self.record, images=changed), b"key", self.build)
            changed = dict(images, **{name: dict(images[name], manifests={})})
            with self.assertRaises(ValueError):
                image.check_record(dict(self.record, images=changed), b"key", self.build)

    def test_wrong_signature_subject_or_record(self):
        payload = {"_type": "https://in-toto.io/Statement/v1", "predicateType": "https://sigstore.dev/cosign/sign/v1",
                   "subject": [{"digest": {"sha256": "1" * 64}, "annotations": {
                       "opry-purpose": "release", "opry-release-sha256": "5" * 64}}]}
        bundle = json.dumps({"dsseEnvelope": {"payload": base64.b64encode(json.dumps(payload).encode()).decode()}})
        image.check_statement(bundle, "sha256:" + "1" * 64, "5" * 64)
        for subject, record in (("2", "5"), ("1", "6")):
            with self.assertRaisesRegex(ValueError, "bind"):
                image.check_statement(bundle, "sha256:" + subject * 64, record * 64)

    def test_source_must_match_image_and_payloads(self):
        hashes = self.record["images"]["household"]["sha256"]
        layers = [{"annotations": {"org.opencontainers.image.title": name}, "mediaType": kind, "digest": "sha256:" + sha}
                  for (name, sha), kind in zip(hashes.items(), ("application/x-tar", "application/vnd.cyclonedx+json"))]
        source = {"artifactType": "application/vnd.theoldoakopry.source.v1", "layers": layers,
                  "subject": {"digest": "sha256:" + image.sha(b"image"), "size": 5, "mediaType": image.MANIFEST}}
        image.check_attachment(json.dumps(source), b"image", "household", hashes)
        with self.assertRaisesRegex(ValueError, "attachment"):
            image.check_attachment(json.dumps(source), b"other", "household", hashes)
        layers[1]["digest"] = layers[0]["digest"]
        with self.assertRaisesRegex(ValueError, "SBOM"):
            image.check_attachment(json.dumps(source), b"image", "household", hashes)

    def test_no_compose_after_failed_verification(self):
        (self.root / "BUILD.json").write_text(json.dumps(self.build))
        for name in ("compose.yaml", "compose.browser.yaml", "compose.pools.yaml"):
            (self.root / name).write_bytes((BUNDLE / name).read_bytes())
        for name in ("household-image", "household-source", "browser-image", "browser-source"):
            (self.root / f"{name}.sigstore.json").write_bytes(b"fixture")
        with mock.patch.object(image, "endorsements", return_value=(self.record, "5" * 64)), \
                mock.patch.object(image, "verify_manifest", side_effect=[b"image", b"source", b"image", ValueError("bad signature")]), \
                mock.patch.object(image, "check_attachment"), \
                self.assertRaisesRegex(ValueError, "bad signature"):
            image.verify(self.root, self.root, self.root / "trust", "hub")
        self.assertEqual(list(self.root.glob("compose.image*")), [])
        with mock.patch.object(image, "endorsements", return_value=(self.record, "5" * 64)), \
                mock.patch.object(image, "verify_manifest", return_value=b"manifest"), \
                mock.patch.object(image, "check_attachment"):
            image.verify(self.root, self.root, self.root / "trust", "ghcr")
            written = {path.name for path in self.root.glob("compose.image*")}
            self.assertEqual(written, {"compose.image.yaml", "compose.image.browser.yaml", "compose.image.pools.yaml"})
            with self.assertRaisesRegex(ValueError, "newly extracted"):
                image.verify(self.root, self.root, self.root / "trust", "ghcr")

    def test_only_replace_household_build(self):
        original = (BUNDLE / "compose.yaml").read_text()
        ref = "ghcr.io/clevermischief/the-old-oak-opry@sha256:" + "1" * 64
        result = image.compose(original, ref)
        self.assertIn("    image: " + ref + "\n", result)
        self.assertIn("OPRY_AUTH_MODE: required", result)
        self.assertNotIn("build:", result)
        with self.assertRaisesRegex(ValueError, "original"):
            image.compose(result, ref)

    def test_browser_overlays_pin_both_images_and_keep_chrome_local(self):
        household = "ghcr.io/clevermischief/the-old-oak-opry@sha256:" + "1" * 64
        browser = "ghcr.io/clevermischief/the-old-oak-opry-browser@sha256:" + "6" * 64
        for name in ("compose.browser.yaml", "compose.pools.yaml"):
            original = (BUNDLE / name).read_text()
            result = image.compose_browser(original, household, browser)
            self.assertIn(f"    image: {household}\n    command: [web-access]\n", result)
            self.assertIn(f"      target: stock-chrome\n      args:\n        OPRY_BROWSER_BASE: {browser}\n", result)
            self.assertNotIn("target: gateway", result)
            self.assertEqual(result.count("network_mode: none"), 1)
            self.assertEqual(result.count("cap_drop: [ALL]"), original.count("cap_drop: [ALL]"))
            with self.assertRaisesRegex(ValueError, "original"):
                image.compose_browser(result, household, browser)


if __name__ == "__main__":
    unittest.main()
