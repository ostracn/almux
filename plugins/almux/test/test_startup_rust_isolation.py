"""The Rust startup tests must not launch the almnc the environment provides (it keeps usage in the owner's store)."""
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]


@unittest.skipUnless(shutil.which("cargo"), "cargo not installed")
class TestRustStartupIsolation(unittest.TestCase):
    def test_rust_startup_tests_never_launch_the_ambient_almnc(self):
        with tempfile.TemporaryDirectory() as tmp:
            mark = Path(tmp) / "launched"
            if os.name == "nt":
                fake = Path(tmp) / "almnc.bat"
                fake.write_text(f'@echo off\r\necho ran>>"{mark}"\r\necho {{"capabilities":[]}}\r\n')
            else:
                fake = Path(tmp) / "almnc"
                fake.write_text(f"#!/bin/sh\necho ran >> '{mark}'\necho '{{\"capabilities\":[]}}'\n")
                fake.chmod(0o755)
            # Stands in for an installed almnc; it says it cannot run startup alone, so each call returns at once.
            run = subprocess.run(["cargo", "test", "-p", "proxy", "startup"], cwd=REPO, capture_output=True, text=True,
                                 encoding="utf-8", errors="replace", timeout=1800,
                                 env={**os.environ, "ALMUX_ALMNC": str(fake)})
            self.assertEqual(run.returncode, 0, run.stdout[-2000:] + run.stderr[-2000:])
            self.assertFalse(mark.exists(), "a Rust startup test launched the almnc from the environment")


if __name__ == "__main__":
    unittest.main()
