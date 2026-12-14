#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["astropy>=6,<8", "numpy>=1.26,<3", "scipy>=1.12,<2"]
# ///
"""Estimate extra Gaussian blur for a telescope from calibrated stellar FITS images.

Print a telescope fragment on stdout and core-width measurements on stderr.
Choose a region containing well sampled, unsaturated stars. Validate on separate
stars. This fits a single median core per band and cannot reconstruct variable
PSFs, diffraction wings, or detector correlations.
"""
import argparse
import json
import math
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile

import numpy as np
from astropy.io import fits
from scipy.ndimage import gaussian_filter, maximum_filter
from scipy.optimize import least_squares


def fit_core(patch, scatter=0.0):
    """Fit amplitude, background, centroid and Gaussian width on native samples."""
    radius = patch.shape[0] // 2
    if not np.isfinite(patch).all():
        return None
    background = np.median(patch)
    height = patch.max() - background
    if height <= 12 * scatter or patch[radius, radius] < background + 0.70 * height:
        return None
    values = (patch - background) / height
    y, x = np.mgrid[-radius:radius+1, -radius:radius+1]

    def residual(params):
        dx, dy, peak, sigma, sky = params
        d2 = (x - dx)**2 + (y - dy)**2
        return (peak * np.exp(-d2 / max(2 * sigma**2, 1e-12)) + sky - values).ravel()

    fit = least_squares(residual, [0, 0, 1, radius / 4, 0], method="lm", max_nfev=60)
    dx, dy, peak, sigma, _ = fit.x
    if (not fit.success or max(abs(dx), abs(dy)) > 1.4 or
            not 0.6 <= peak <= 1.6 or not 0.43 <= abs(sigma) <= 0.56 * radius or
            np.mean(fit.fun**2) > 0.075**2):
        return None
    return float(abs(sigma) * 2.35482)


def star_widths(data, radius):
    finite = np.isfinite(data)
    if min(data.shape) < 2 * radius + 1 or not finite.any():
        raise ValueError("Empty or too small a calibration region")
    lo, sky, hi = np.percentile(data[finite], [16, 50, 84])
    scatter = (hi - lo) / 2
    smoothed = gaussian_filter(np.where(finite, data, sky), radius * 0.115)
    peaks = finite & (smoothed > sky + 5 * scatter) & (maximum_filter(smoothed, 5) == smoothed)
    ys, xs = np.where(peaks)
    widths = []
    for i in np.argsort(-smoothed[peaks])[:480]:
        x, y = xs[i], ys[i]
        if radius <= x < data.shape[1] - radius and radius <= y < data.shape[0] - radius:
            width = fit_core(data[y-radius:y+radius+1, x-radius:x+radius+1], scatter)
            if width is not None:
                widths.append(width)
    if len(widths) < 8:
        raise ValueError(f"Only {len(widths)} suitable stars. Choose a richer field or adjust --radius")
    return np.array(widths)


def match(kernel, target_pixels, radius):
    """Invert the sampled core width, including undersampling of the reference."""
    y, x = np.array(kernel.shape) // 2
    if min(y, x) < radius:
        raise ValueError("Fit radius exceeds the PSF stamp")

    def width(sigma):
        img = gaussian_filter(kernel, sigma, mode="constant", radius=max(3, math.ceil(5 * sigma))) if sigma else kernel
        return fit_core(img[y-radius:y+radius+1, x-radius:x+radius+1])

    native = width(0)
    if native is None:
        raise ValueError("Cannot fit this PSF core. Check sampling and --radius")
    if native >= target_pixels:
        raise ValueError("Reference is already as broad or broader. Gaussian smoothing cannot sharpen it")
    # A trial blur can push the core beyond the fit radius even when
    # both the native and requested widths fit. Narrow that upper bound.
    lo, hi = 0., target_pixels / 2.35482
    for _ in range(28):
        sigma = (lo + hi) / 2
        measured = width(sigma)
        if measured is not None and abs(measured - target_pixels) < 1e-6:
            return native, sigma
        if measured is None or measured > target_pixels:
            hi = sigma
        else:
            lo = sigma
    raise ValueError("Target is outside the reliable fitting range. Check --radius")


def reference(args, band, directory):
    binary = [args.binary] if Path(args.binary).is_file() else shlex.split(args.binary)
    command = binary + ["--artifact-dir", str(directory)]
    if args.data_dir:
        command += ["--data-dir", args.data_dir]
    if args.offline:
        command += ["--offline"]

    def call(op, **request):
        proc = subprocess.run(command + op.split() + ["--input", "-"], text=True,
                              input=json.dumps({"schema_version": "1", **request}), capture_output=True)
        if proc.returncode:
            raise ValueError(proc.stdout or proc.stderr)
        return json.loads(proc.stdout)["result"]

    result = call("psf build", kind="reference", instrument=args.instrument, filter=band,
                  pixel_scale_arcsec=args.output_scale, detector=args.detector)
    path = directory / "kernel.fits"
    call("artifact export", artifact_id=result["psf_artifact_id"], destination=str(path),
         format="fits", overwrite=True)
    return fits.getdata(path).astype(float), result["pixel_scale_arcsec"]


def calibrate(args):
    sigmas = {}
    grid_scale = None
    with tempfile.TemporaryDirectory() as temp:
        for spec in args.band:
            band, sep, name = spec.partition("=")
            if not sep or not band or band in sigmas:
                raise ValueError("Give each --band once as FILTER=path.fits")
            kernel, scale = reference(args, band, Path(temp))
            if grid_scale is not None and scale != grid_scale:
                raise ValueError("Mixed native scales. Set --output-scale to the common simulation scale")
            grid_scale = scale
            data = fits.getdata(name, ext=args.hdu) if args.hdu is not None else fits.getdata(name)
            if data.ndim != 2:
                raise ValueError("Select a 2D science image with --hdu")
            if args.region:
                x, y, w, h = args.region
                if min(x, y) < 0 or min(w, h) < 1 or x + w > data.shape[1] or y + h > data.shape[0]:
                    raise ValueError("Region outside the image")
                data = data[y:y+h, x:x+w]
            radius = round(args.radius * scale / args.scale)
            if not 2 <= radius <= 32:
                raise ValueError("Observed fit radius must be 2–32 pixels. Check --scale and --radius")
            widths = star_widths(data.astype(float), radius) * args.scale
            q1, median, q3 = np.percentile(widths, [25, 50, 75])
            native, sigma = match(kernel, median / scale, args.radius)
            sigmas[band] = round(sigma, 4)
            print(f"{band}  {widths.size} peaks  observed FWHM {median:.4f}″ "
                  f"(IQR {q1:.4f}–{q3:.4f}″)  reference {native * scale:.4f}″  "
                  f"simulation scale {scale:g}″/px  added σ {sigma:.4f} px", file=sys.stderr)
    result = {"instrument": args.instrument, "filters": list(sigmas), "blur_sigma_pixels": sigmas}
    if args.detector:
        result["detector"] = args.detector
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--instrument", required=True)
    p.add_argument("--band", action="append", required=True, metavar="FILTER=FITS")
    p.add_argument("--detector")
    p.add_argument("--scale", type=float, required=True, help="Observed arcsec/pixel")
    p.add_argument("--output-scale", type=float, help="Simulation arcsec/pixel (default native per band)")
    p.add_argument("--hdu", type=int, help="Zero-based FITS extension")
    p.add_argument("--region", type=int, nargs=4, metavar=("X", "Y", "WIDTH", "HEIGHT"),
                   help="Training rectangle from zero-based FITS array indices")
    p.add_argument("--radius", type=int, default=4, help="Fit half-width in simulation pixels")
    p.add_argument("--binary", default="artpop-rust")
    p.add_argument("--offline", action="store_true")
    p.add_argument("--data-dir")
    args = p.parse_args()
    if not math.isfinite(args.scale) or args.scale <= 0 or not 2 <= args.radius <= 32:
        p.error("Use a positive observed scale and a radius in [2, 32]")
    if args.output_scale is not None and not (math.isfinite(args.output_scale) and args.output_scale > 0):
        p.error("Use a positive --output-scale")
    try:
        print(json.dumps(calibrate(args), indent=2))
    except (ValueError, OSError, IndexError) as error:
        p.error(str(error))


if __name__ == "__main__":
    main()
