"""Offline contract tests for workspace interpreter installation."""

import hashlib
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import zipfile


SCRIPT = Path(__file__).resolve().parents[1] / "install-workspace-runtime.py"
SPEC = importlib.util.spec_from_file_location("installer", SCRIPT)
installer = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(installer)


class WorkspaceRuntimeInstallerTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.base = Path(temporary.name)
        self.target = "windows-x86_64"
        url, _, prefix, _ = installer.distribution("node", self.target)
        self.archive = self.base / url.rsplit("/", 1)[1]
        with zipfile.ZipFile(self.archive, "w") as source:
            source.writestr(f"{prefix}/node.exe", b"interpreter")
            source.writestr(f"{prefix}/LICENSE", b"notices")
            source.writestr(f"{prefix}/node_modules/npm/bin/npm-cli.js", b"omitted")

    def install(self):
        return installer.install("node", self.target, self.base / "installed", self.base, False)

    def test_bad_archive_fails_before_publication(self):
        with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
            self.install()
        self.assertFalse(list(self.base.rglob("node.exe")))

    def test_read_grants_cover_only_the_required_runtime_files(self):
        roots = installer.runtime_read_roots
        with patch.object(Path, "is_file", return_value=True):
            self.assertEqual(roots("node", "linux-x86_64", self.base), [Path("/etc/ssl/openssl.cnf")])
            self.assertEqual(roots("node", "darwin-aarch64", self.base), [])
            self.assertEqual(roots("node", self.target, self.base), [])
            self.assertEqual(roots("python", "linux-aarch64", self.base), [self.base])
            self.assertEqual(roots("python", "darwin-x86_64", self.base), [self.base])
            self.assertEqual(roots("python", self.target, self.base), [])
        with patch.object(Path, "is_file", return_value=False):
            self.assertEqual(roots("node", "linux-aarch64", self.base), [])

    def test_publish_content_addressed_runtime_without_package_manager(self):
        expected = hashlib.sha256(self.archive.read_bytes()).hexdigest()
        with patch.dict(installer.PINS, {self.target: (expected, "")}):
            program, package = self.install()
            self.assertEqual(program.read_bytes(), b"interpreter")
            self.assertEqual(set(p.name for p in package.iterdir()), {"node.exe", "LICENSE", "runtime.json"})
            self.assertEqual(json.loads((package / "runtime.json").read_bytes())["sha256"], expected)
            self.assertEqual(package.name, "colossus-runtime-v1-" + installer.fingerprint(package))
            with self.assertRaises(FileExistsError):
                self.install()

    def test_no_archive_path_traversal_or_side_load(self):
        with zipfile.ZipFile(self.archive, "w") as source:
            source.writestr("python/Lib/../../escaped", b"unsafe")
        with self.assertRaisesRegex(ValueError, "invalid runtime archive path"):
            installer.extract(self.archive, "python", "python.exe", self.base / "payload")
        self.assertFalse((self.base / "escaped").exists())

    def test_package_fingerprint_agrees_with_sandbox_and_covers_libraries(self):
        package = self.base / "package"
        (package / "bin").mkdir(parents=True)
        (package / "bin/node").write_bytes(b"interpreter")
        (package / "library").write_bytes(b"original")
        digest = installer.fingerprint(package)
        self.assertEqual(digest, "45354aa5e67e7de0b603a05d0b02e5ab8cdae047d2c45431a625be0256f54051")
        (package / "library").write_bytes(b"modified")
        self.assertNotEqual(installer.fingerprint(package), digest)


if __name__ == "__main__":
    unittest.main()
