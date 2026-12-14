"""Offline cache and integrity checks for original Roman products."""
import hashlib
from importlib.util import module_from_spec, spec_from_file_location
import io
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch


class RomanKitTests(unittest.TestCase):
    def test_checks_download_and_existing_cache_before_use(self):
        script = Path(__file__).resolve().parents[1] / "skills/observatory-roman-wfi/scripts/fetch_roman_kit.py"
        spec = spec_from_file_location("roman_kit", script)
        kit = module_from_spec(spec)
        spec.loader.exec_module(kit)
        with tempfile.TemporaryDirectory() as directory:
            dest = Path(directory) / "test.ecsv"
            kit.SHA256[dest.name] = hashlib.sha256(b"expected").hexdigest()
            dest.write_bytes(b"damaged")
            with patch.object(kit.urllib.request, "urlopen", return_value=io.BytesIO(b"wrong")):
                with self.assertRaisesRegex(ValueError, "SHA-256"):
                    kit.download("fake", str(dest))
            self.assertEqual(dest.read_bytes(), b"damaged")
            with patch.object(kit.urllib.request, "urlopen", return_value=io.BytesIO(b"expected")) as fetch:
                kit.download("fake", str(dest))
                kit.download("fake", str(dest))
                fetch.assert_called_once()
            self.assertEqual(dest.read_bytes(), b"expected")
