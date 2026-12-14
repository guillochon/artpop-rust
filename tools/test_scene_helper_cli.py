"""Exercise the bundled galaxy catalog helper as a CLI, including file safety."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "skills/astro-scene-modeling/scripts/galaxy_structure.py"


class SceneHelperCliTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.out = Path(scratch.name) / "components.csv"
        self.scene = json.loads((ROOT / "examples/telescope-field.json").read_text(encoding="utf-8"))
        self.scene["source"].update(magnitude_system="AB", outside="retain_marked")
        self.scene["source"]["geometry"]["pixel_scale_arcsec"] = 0.15

    def invoke(self, *options, scene=None, valid=True):
        proc = subprocess.run(
            [sys.executable, str(SCRIPT), "--out", str(self.out), *options],
            input=json.dumps(self.scene if scene is None else scene),
            text=True, capture_output=True,
        )
        if valid:
            self.assertEqual(proc.returncode, 0, proc.stderr)
            return json.loads(proc.stdout)
        self.assertNotEqual(proc.returncode, 0)
        self.assertNotIn("Traceback", proc.stderr)

    def test_scene_keeps_observing_setup_and_uses_overridden_scale(self):
        updated = self.invoke("--scene", "--pixel-scale", "0.168")
        source = updated.pop("source")
        original = self.scene.pop("source")
        self.assertEqual(updated, self.scene)
        self.assertNotIn("rows", source)
        self.assertEqual(source["geometry"]["pixel_scale_arcsec"], 0.168)
        self.assertEqual(source["magnitude_system"], original["magnitude_system"])
        self.assertEqual(source["outside"], original["outside"])
        self.assertEqual(Path(source["csv"]["path"]), self.out.resolve())
        self.assertGreater(len(self.out.read_text().splitlines()), len(original["rows"]) + 1)

    def test_catalog_keeps_photometry_and_protects_existing_file(self):
        self.scene["source"]["magnitude_system"] = "Vega"
        descriptor = self.invoke()
        self.assertEqual(descriptor["magnitude_system"], "Vega")
        self.assertNotIn("telescope", descriptor)
        self.out.write_text("valuable data")
        self.invoke(valid=False)
        self.assertEqual(self.out.read_text(), "valuable data")

    def test_invalid_requests_do_not_write_partial_files(self):
        self.invoke("--width", "12", valid=False)
        self.invoke("--scene", scene=self.scene["source"], valid=False)
        for table in ["x,y,g,g\n1,2,3,4\n", "x,y,g\n1,2\n", "x,y,g\n1,2,3,4\n"]:
            src = self.out.with_name("input.csv")
            src.write_text(table)
            self.invoke("--input", str(src), "--bands", "g", "--pixel-scale", "0.1", valid=False)
        self.assertFalse(self.out.exists())
