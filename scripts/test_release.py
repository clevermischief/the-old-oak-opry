"""Release gates using disposable keys and local fixtures only."""
from pathlib import Path
import subprocess
import tempfile
import unittest
import io
import zipfile

import release
from package_linux import archive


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
        (self.root / "CHANGELOG.md").write_text("## 0.1.0 \n", encoding="ascii")
        git("add", ".")
        git("-c", "user.name=Fixture", "-c", "user.email=test@example.invalid", "commit", "--no-gpg-sign", "-qm", "Fixture")
        revision = git("rev-parse", "HEAD")
        git("-c", "tag.gpgSign=false", "tag", "v0.1.1")
        with self.assertRaises(ValueError):
            release.candidate(self.root, revision)
        git("-c", "tag.gpgSign=false", "tag", "v0.1.0")
        self.assertEqual(release.candidate(self.root, revision), "0.1.0")
        data = release.git(self.root, "archive", "--format=zip", "--prefix=opry-0.1.0/", revision)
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


if __name__ == "__main__":
    unittest.main()
