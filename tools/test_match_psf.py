"""Optional FITS calibration helper. Run with numpy, scipy and astropy installed."""
from importlib.util import find_spec, module_from_spec, spec_from_file_location
from pathlib import Path
import unittest

AVAILABLE = all(find_spec(name) for name in ("numpy", "scipy", "astropy"))


@unittest.skipUnless(AVAILABLE, "optional FITS calibration dependencies unavailable")
class MatchPsfTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        script = Path(__file__).resolve().parents[1] / "skills/astro-scene-modeling/scripts/match_psf.py"
        spec = spec_from_file_location("match_psf", script)
        cls.m = module_from_spec(spec)
        spec.loader.exec_module(cls.m)

    def test_recovers_blur_from_noisy_stars_and_rejects_a_cosmic_ray(self):
        import numpy as np
        y, x = np.mgrid[-12:13, -12:13]
        k = np.exp(-0.5 * (x*x + y*y) / 0.74**2)
        blurred = self.m.gaussian_filter(k, 0.55)
        field = np.tile(blurred, (6, 5)) + 0.23
        field += np.random.default_rng(3).normal(scale=0.001, size=field.shape)
        field[20, 20] = 50.
        field[10:15, 10:15] = np.nan
        widths = self.m.star_widths(field, 4)
        self.assertEqual(len(widths), 29)
        native, sigma = self.m.match(k, np.median(widths), 4)
        self.assertAlmostEqual(sigma, 0.55, delta=0.005)
        with self.assertRaisesRegex(ValueError, "cannot sharpen"):
            self.m.match(k, native * 0.9, 4)

    def test_broad_star_within_radius_matches_even_if_trial_is_too_wide(self):
        import numpy as np
        y, x = np.mgrid[-12:13, -12:13]
        kernel = np.exp(-0.5 * (x*x + y*y))
        for sigma in (2.1, 2.2):
            field = np.tile(np.exp(-0.5 * (x*x + y*y) / sigma**2), (6, 5))
            target = np.median(self.m.star_widths(field, 4))
            _, extra = self.m.match(kernel, target, 4)
            self.assertAlmostEqual(extra, np.sqrt(sigma**2 - 1), delta=0.002)

    def test_empty_data_fails_instead_of_guessing(self):
        import numpy as np
        for image in [np.zeros((48, 48)), np.full((48, 48), np.nan), np.ones((4, 4))]:
            with self.assertRaises(ValueError):
                self.m.star_widths(image, 4)
