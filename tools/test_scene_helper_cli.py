"""Exercise the bundled galaxy catalog helper as a CLI, including file safety."""
import csv
import json
import math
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
        self.scene = json.loads((ROOT / "examples/simulations/deep-field-with-background-galaxies.json").read_text(encoding="utf-8"))
        self.scene["catalog"].update(magnitude_system="AB", outside="retain_marked")
        self.scene["catalog"]["geometry"]["pixel_scale_arcsec"] = 0.15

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

    def test_scene_budget_never_publishes_a_partial_catalog(self):
        self.out.write_text("previous catalog")
        self.invoke("--scene", "--max-total-components", str(len(self.scene["catalog"]["sources"])), valid=False)
        self.assertEqual(self.out.read_text(), "previous catalog")

    def test_scene_keeps_observing_setup_and_uses_overridden_scale(self):
        updated = self.invoke("--scene", "--pixel-scale", "0.168")
        source = updated.pop("catalog")
        original = self.scene.pop("catalog")
        self.assertEqual(updated, self.scene)
        self.assertNotIn("sources", source)
        self.assertEqual(source["geometry"]["pixel_scale_arcsec"], 0.168)
        self.assertEqual(source["magnitude_system"], original["magnitude_system"])
        self.assertEqual(source["outside"], original["outside"])
        self.assertEqual(Path(source["csv"]["path"]), self.out.resolve())
        self.assertGreater(len(self.out.read_text().splitlines()), len(original["sources"]) + 1)

    def test_empty_filter_list_preserves_observation_order(self):
        self.scene["telescope"]["filters"] = []
        self.scene["observations"] = [{"bandpass": b} for b in ("g", "r", "i")]
        for row in self.scene["catalog"]["sources"]:
            row["apparent_magnitudes"] = dict(reversed(row["apparent_magnitudes"].items()))
        self.invoke()
        with self.out.open() as f:
            self.assertEqual(next(csv.reader(f))[-3:], ["g", "r", "i"])

    def test_catalog_keeps_photometry_and_protects_existing_file(self):
        self.scene["catalog"]["magnitude_system"] = "Vega"
        descriptor = self.invoke()
        self.assertEqual(descriptor["magnitude_system"], "Vega")
        self.assertNotIn("telescope", descriptor)
        self.out.write_text("valuable data")
        self.invoke(valid=False)
        self.assertEqual(self.out.read_text(), "valuable data")

    def test_serialized_flux_and_component_budget_for_all_morphologies(self):
        bands = ["g", "r", "i"]
        target = self.scene["catalog"]["sources"][0]
        kinds = ["spiral", "elliptical", "irregular", "disk", "smooth", "auto"]
        # Separate centers so a redistribution between unrelated galaxies
        # cannot be hidden by conservation of the catalog total.
        rows = [dict(target, x_pixel=i * 10000, morphology=kind) for i, kind in enumerate(kinds)]
        self.scene["catalog"]["sources"] = rows
        flags = ["--seed", "79", "--max-components", "40"]
        self.invoke(*flags)
        with self.out.open(newline="") as stream:
            components = list(csv.DictReader(stream))
        for i, kind in enumerate(kinds):
            group = [c for c in components if round(float(c["x_pixel"]) / 10000) == i]
            self.assertTrue(1 <= len(group) <= 40, kind)
            for band in bands:
                flux = math.fsum(10 ** (-0.4 * (float(c[band]) - target["apparent_magnitudes"][band])) for c in group)
                self.assertAlmostEqual(flux, 1.0, delta=1e-10, msg=f"{kind} {band}")
        first = self.out.read_bytes()
        self.out = self.out.with_name("replay.csv")
        self.invoke(*flags)
        self.assertEqual(first, self.out.read_bytes())

    def test_invalid_requests_do_not_write_partial_files(self):
        self.invoke("--width", "12", valid=False)
        self.invoke("--scene", scene=self.scene["catalog"], valid=False)
        for table in ["x,y,g,g\n1,2,3,4\n", "x,y,g\n1,2\n", "x,y,g\n1,2,3,4\n"]:
            src = self.out.with_name("input.csv")
            src.write_text(table)
            self.invoke("--input", str(src), "--bands", "g", "--pixel-scale", "0.1", valid=False)
        self.assertFalse(self.out.exists())
