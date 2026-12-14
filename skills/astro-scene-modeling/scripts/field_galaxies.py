#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["skypy==0.5.5", "speclite==1.0.0", "astropy>=6,<8", "numpy>=2,<3"]
# ///
"""Draw an illustrative redshifted field and print a source.catalog request.

Use uv run field_galaxies.py --help. No MIST files or separate template
downloads are needed. See the companion skill for calibration limits.
"""
import argparse
import json
from pathlib import Path
import sys

import numpy as np
from astropy import units as u
from astropy.cosmology import Planck18
from skypy.galaxies import schechter_lf, spectrum
from speclite import filters


# Two evolving B-band luminosity functions and kcorrect mixture parameters
# from https://skypy.readthedocs.io/en/stable/examples/galaxies/plot_photometry.html
# The population labels describe SED distributions, not per-object classifications.
POPULATIONS = [
    (False, -20.40492365, -0.9408582, 0.00370253, -9.73858, -1.3,
     [2.079, 3.524, 1.917, 1.992, 2.536], [2.265, 3.862, 1.921, 1.685, 2.480],
     [3.47e9, 3.31e6, 2.13e9, 1.64e10, 1.01e9]),
    (True, -20.37196157, -0.70798041, 0.0035097, -1.41649, -0.5,
     [2.461, 2.358, 2.568, 2.268, 2.402], [2.410, 2.340, 2.200, 2.540, 2.464],
     [3.84e9, 1.57e6, 3.91e8, 4.66e10, 3.03e7]),
]


def bandpasses(specs):
    """Return names and speclite responses, including local effective areas."""
    bands = {}
    for spec in specs:
        name, _, curve = spec.partition("=")
        if not name.isidentifier() or not curve or name in bands or name in COLUMNS:
            raise ValueError(f"expected a unique NAME=FILTER, got {spec!r}")
        if curve.endswith(".csv"):
            # Same format as fetch_roman_kit.py. Only relative response matters.
            data = np.genfromtxt(curve, delimiter=",", names=True)
            wave, trans = data["wave"], data["trans"]
            if not np.isfinite(wave).all() or not np.isfinite(trans).all() or np.any(trans < 0):
                raise ValueError(f"{curve} needs finite wavelengths and nonnegative responses")
            response = filters.FilterResponse(
                wave * u.um, trans, dict(group_name="custom", band_name=f"band{len(bands)}")
            )
        else:
            response = filters.load_filter(curve)
        bands[name] = response.name
    return bands


COLUMNS = ["type", "x_pixel", "y_pixel", "half_light_radius_arcsec", "sersic_index", "axis_ratio", "position_angle_deg", "redshift", "red_population"]


def draw(args, bands):
    # SkyPy uses numpy's legacy random stream. Seed once for both populations.
    np.random.seed(args.seed)
    area = (args.width * args.height * args.pixel_scale**2) * u.arcsec**2
    z_grid = np.linspace(args.z_min, args.z_max, 150)
    for red, intercept, slope, density, scale, alpha, a0, a1, weights in POPULATIONS:
        # Draw 3 mag deeper in M_B + distance modulus before applying the
        # observed-band cut. Very red objects can still be incomplete.
        z, mb = schechter_lf(z_grid, intercept + slope * z_grid,
                             density * np.exp(z_grid / scale), alpha,
                             args.limit + 3, area, Planck18)
        if not len(z):
            continue
        coeff = spectrum.dirichlet_coefficients(z, a0, a1, weight=weights)
        mass = spectrum.kcorrect.stellar_mass(coeff, mb, "bessell-B")
        mags = spectrum.kcorrect.apparent_magnitudes(
            coeff, z, list(bands.values()), Planck18, stellar_mass=mass
        ).reshape(len(z), len(bands))
        if not np.isfinite(mags).all():
            raise ValueError("nonfinite synthetic photometry, check filter coverage")
        keep = mags[:, 0] <= args.limit
        z, mass, mags = z[keep], mass[keep], mags[keep]
        count = len(z)
        if not count:
            continue
        # Illustrative size and morphology priors. Mass slopes and redshift
        # evolution follow van der Wel et al. 2014 (arXiv:1404.2844).
        ratio = mass / 5e10
        if red:
            size = 4.0 * ratio**0.75 * (1 + z)**-1.48
            size *= np.minimum(mass / 2e10, 1)**(0.22 - 0.75)
            n = np.random.uniform(2.5, 4.5, count)
            q = np.random.uniform(0.55, 1, count)
        else:
            size = 6.0 * ratio**0.22 * (1 + z)**-0.75
            n = np.random.uniform(0.7, 1.5, count)
            q = np.sqrt(0.2**2 + 0.96 * np.random.random(count)**2)
        size *= 10**np.random.normal(0, 0.17, count)
        angular = size * Planck18.arcsec_per_kpc_proper(z).value
        yield np.column_stack([
            np.random.uniform(-0.5, args.width - 0.5, count),
            np.random.uniform(-0.5, args.height - 0.5, count),
            angular, n, q, np.random.uniform(0, 180, count), z, np.full(count, red), mags,
        ])


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--out", type=Path, default=Path("field.csv"), help="New numeric catalog file")
    p.add_argument("--width", type=int, default=1024)
    p.add_argument("--height", type=int, default=768)
    p.add_argument("--pixel-scale", type=float, default=0.2, help="Arcsec per pixel")
    p.add_argument("--seed", type=int, default=42)
    p.add_argument("--limit", type=float, default=26, help="Faint AB limit of the first band (default LSST_i)")
    p.add_argument("--z-min", type=float, default=0.02)
    p.add_argument("--z-max", type=float, default=2)
    p.add_argument("--band", action="append", help="Repeat NAME=speclite-filter or NAME=file.csv (wave in microns, trans)")
    args = p.parse_args()
    if min(args.width, args.height) <= 0 or not 0 < args.pixel_scale < np.inf:
        p.error("use positive dimensions and a finite positive pixel scale")
    if not 0 < args.z_min < args.z_max <= 2 or not 0 < args.limit <= 30:
        p.error("require 0 < z-min < z-max <= 2 and 0 < limit <= 30 AB")
    try:
        bands = bandpasses(args.band or ["LSST_i=lsst2023-i", "LSST_r=lsst2023-r", "LSST_g=lsst2023-g"])
        parts = list(draw(args, bands))
        if not parts:
            p.error("no galaxies sampled, try a larger field or a fainter limit")
        with args.out.open("x", encoding="utf-8") as f:
            f.write(",".join([*COLUMNS, *bands]) + "\n")
            for data in parts:
                np.savetxt(f, data, delimiter=",", fmt="sersic," + ",".join(["%.12g"] * data.shape[1]))
    except (ValueError, OSError) as e:
        p.error(str(e))
    print(f"Wrote {sum(map(len, parts))} galaxies to {args.out} (seed {args.seed})", file=sys.stderr)
    print(json.dumps({
        "schema_version": "1",
        "geometry": {"width": args.width, "height": args.height, "pixel_scale_arcsec": args.pixel_scale},
        "csv": {"path": str(args.out.resolve()), "magnitude_columns": {b: b for b in bands}},
    }, indent=2))


if __name__ == "__main__":
    main()
