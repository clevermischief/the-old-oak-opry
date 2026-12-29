"""Offline packaging checks. Run with python3 -B scripts/test_package_linux.py."""
import io
import os
from pathlib import Path
import runpy
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import package_linux as bundle


class BundleTests(unittest.TestCase):
    def test_worker_executable_and_lock_travel_with_the_trunk(self):
        self.assertIn("browser/rtc/Cargo.lock", bundle.INPUTS)
        packed = bundle.archive("kit", {"dist/opry": b"bridge", "dist/opry-rtc": b"worker"})
        with tarfile.open(fileobj=io.BytesIO(packed)) as tar:
            self.assertEqual(tar.getmember("kit/dist/opry-rtc").mode, 0o755)

    def test_only_reviewed_crates_can_use_supplemental_terms(self):
        with tempfile.TemporaryDirectory() as temp:
            crate = {"manifest_path": str(Path(temp) / "Cargo.toml"), "name": "webauthn-rs", "version": "0.6.3", "license": "MPL-2.0"}
            self.assertIn(b"Mozilla Public License", bundle.crate_notices(crate, {})["MPL-2.0.txt"])
            kdf = dict(crate, name="kbkdf", version="0.1.0-rc.1", license="MIT OR Apache-2.0")
            self.assertIn(b"Apache License", bundle.crate_notices(kdf, {})["Apache-2.0.txt"])
            for change in ({"version": "0.6.4"}, {"name": "unknown"}, {"license": "MIT"}):
                with self.assertRaises(ValueError):
                    bundle.crate_notices(crate | change, {})
            with patch.object(bundle, "read", return_value=b"changed"):
                with self.assertRaises(ValueError):
                    bundle.crate_notices(crate, {})

    def test_crate_licence_directory(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "LICENSES").mkdir()
            (root / "LICENSES/MIT.txt").write_bytes(b"notice")
            self.assertEqual(bundle.notices(root), {"LICENSES/MIT.txt": b"notice"})

    def test_architecture_is_checked_against_the_executable(self):
        for arch, machine in [("amd64", 62), ("arm64", 183)]:
            elf = b"\x7fELF\x02\x01" + bytes(12) + machine.to_bytes(2, "little")
            bundle.check_elf(elf, arch)
            for other in ("arm64" if arch == "amd64" else "amd64", "armv7"):
                with self.assertRaises(ValueError):
                    bundle.check_elf(elf, other)
            with self.assertRaises(ValueError):
                bundle.check_elf(b"invalid", arch)

    def test_speech_opts_out_before_importing_the_runtime(self):
        # Stop at the first speech dependency. This test needs no model or network.
        class StopImport(Exception):
            pass

        class CheckImport:
            def find_spec(self, fullname, path=None, target=None):
                if fullname in ("piper", "onnxruntime"):
                    raise StopImport(os.environ.get("ORT_DISABLE_TELEMETRY"))

        with patch.dict(os.environ, ORT_DISABLE_TELEMETRY="0"), patch.object(sys, "meta_path", [CheckImport(), *sys.meta_path]):
            with self.assertRaises(StopImport) as caught:
                runpy.run_path(str(Path(__file__).resolve().parents[1] / "voice/render.py"))
        self.assertEqual(caught.exception.args, ("1",))

    def test_standard_library_notices_are_required(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "licenses").mkdir()
            for name in ("COPYRIGHT-library.html", "licenses/MIT.txt", "licenses/Apache-2.0.txt", "licenses/ISC.txt"):
                (root / name).write_bytes(b"notice")
            files = bundle.standard_library(root)
            self.assertEqual(len(files), 4)
            self.assertIn("licenses/rust/COPYRIGHT-library.html", files)
            self.assertIn("licenses/rust/licenses/ISC.txt", files)
            (root / "licenses/MIT.txt").write_bytes(b"")
            with self.assertRaises(ValueError):
                bundle.standard_library(root)

    def test_only_install_files_are_eligible(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            for name in (*bundle.INPUTS, "household.env", "browser/chrome.deb", "dist/opry", "extra"):
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b"fixture")
            files = bundle.install_files(root)
            self.assertIn("compose.browser.yaml", files)
            self.assertIn("browser/seccomp.json", files)
            self.assertTrue(set(files).isdisjoint({"household.env", "browser/chrome.deb", "dist/opry", "extra"}))
            (root / "LICENSE").unlink()
            with self.assertRaises(FileNotFoundError):
                bundle.install_files(root)

    def test_missing_and_nested_notices(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "src").mkdir()
            (root / "src/LICENSE").write_text("extra", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "licence"):
                bundle.notices(root)
            (root / "LICENSE-MIT").write_text("main", encoding="utf-8")
            self.assertEqual(bundle.notices(root), {"LICENSE-MIT": b"main", "src/LICENSE": b"extra"})

    def test_stable_modes_and_no_host_information(self):
        files = {"dist/opry": b"executable", "INSTALL.md": b"guide"}
        packed = bundle.archive("opry-demo", files)
        self.assertEqual(packed, bundle.archive("opry-demo", dict(reversed(list(files.items())))))
        with tarfile.open(fileobj=io.BytesIO(packed)) as tar:
            for entry in tar:
                self.assertEqual((entry.uid, entry.gid, entry.uname, entry.gname, entry.mtime), (0, 0, "", "", 0))
                self.assertEqual(entry.mode, 0o755 if entry.name.endswith("/opry") else 0o644)
        for path in ("../outside", "/absolute", "a/../secret", "a\\b"):
            with self.assertRaises(ValueError):
                bundle.archive("opry-demo", {path: b""})


if __name__ == "__main__":
    unittest.main()
