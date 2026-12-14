#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Seeded galaxy morphology generator for native ``artpop-rust`` ``simulate`` catalogs.

Turns simple observed galaxy catalog rows (``type, x_pixel, y_pixel, half_light_radius_arcsec, axis_ratio, sersic_index, position_angle_deg, apparent_magnitudes``,
plus ``pixel_scale_arcsec`` and ordered blue-to-red bands) into physically interpretable
multi-component ``simulate`` CSV rows:

- **Disk + bulge** (with optional central bar and nuclear star cluster),
- **Asymmetric logarithmic spiral arms** with feathery spurs and correlated blue
  star-forming OB/HII complexes,
- **Patchy dust lanes** (patchy arm extinction and reddening modulation, concave-edge
  dark-lane contrast, and bifurcated midplanes for nearly edge-on disks),
- **Early-type spheroids** (core + outer halo color gradients, optional S0 disk and GC halo),
- **Irregular clumpy galaxies** and occasional **irregular companions**,
- **Pass-through** for point sources (``half_light_radius_arcsec == 0``) and tiny unresolved objects.

Integrated flux is conserved to floating-point precision in every band for every input source. Component
counts are smoothly bounded by apparent pixel size (``half_light_radius_arcsec / pixel_scale_arcsec``)
and deterministic from the seed. Zero external dependencies (Python 3.11+ stdlib only).

CLI examples
------------
Expand an inline JSON galaxy and write a native ``simulate`` CSV:

    python3 galaxy_structure.py \\
      --json '{"type":"sersic","x_pixel":512,"y_pixel":454,"half_light_radius_arcsec":6.3,"axis_ratio":0.74,"sersic_index":1.0,"position_angle_deg":29,"apparent_magnitudes":{"F438W":14.5,"F555W":14.0,"F814W":13.5}}' \\
      --pixel-scale 0.04 --bands F438W,F555W,F814W --seed 42 --out spiral.csv

Expand an existing ``simulate`` or ``source.catalog`` JSON file (or ``field_galaxies.py`` CSV):

    python3 galaxy_structure.py \\
      --input scene.json --pixel-scale 0.031 --bands F090W,F200W,F444W \\
      --seed 42 --out rich_scene.csv > rich_source.json

Pipe CSV directly to stdout (omit ``--out`` or pass ``--out -``):

    cat rows.json | python3 galaxy_structure.py --input - --pixel-scale 0.2 --bands g,r,i > out.csv

Python API
----------
    from galaxy_structure import expand_catalog, expand_galaxy, integrated_mags, write_scene_csv

    components = expand_galaxy(row, pixel_scale_arcsec=0.04, bands=["F438W", "F555W", "F814W"], seed=42)
    all_rows = expand_catalog(rows, pixel_scale_arcsec=0.04, bands=["F438W", "F555W", "F814W"], seed=42)
    write_scene_csv(all_rows, ["F438W", "F555W", "F814W"], "scene.csv")
"""
from __future__ import annotations

import argparse
import csv
from dataclasses import dataclass
import hashlib
import json
import math
from pathlib import Path
import random
import sys
from typing import Any, Mapping, Sequence, TextIO

BASE_COLUMNS: tuple[str, ...] = ("type", "x_pixel", "y_pixel", "half_light_radius_arcsec", "sersic_index", "axis_ratio", "position_angle_deg")
MORPHOLOGIES: tuple[str, ...] = ("auto", "spiral", "disk", "elliptical", "irregular", "smooth")

_LN10 = math.log(10.0)
_TWO_PI = 2.0 * math.pi


@dataclass
class _Component:
    x: float
    y: float
    half_light_radius_arcsec: float
    n: float
    q: float
    theta_deg: float
    weight: float
    color_delta: float = 0.0
    dust_av: float = 0.0


def _require_finite(name: str, value: Any) -> float:
    try:
        v = float(value)
    except (TypeError, ValueError) as exc:
        raise ValueError(f"{name} must be a finite number, got {value!r}") from exc
    if not math.isfinite(v):
        raise ValueError(f"{name} must be finite, got {value!r}")
    return v


def _validate_bands(bands: Sequence[str]) -> list[str]:
    cleaned: list[str] = []
    seen: set[str] = set()
    for raw in bands:
        b = str(raw).strip()
        if not b:
            raise ValueError("Band names must be non-empty.")
        if any(ch in b for ch in ',\n\r"'):
            raise ValueError(f"Band name {b!r} cannot be used as a CSV column.")
        if b in seen:
            raise ValueError(f"Duplicate band name: {b!r}")
        if b in BASE_COLUMNS:
            raise ValueError(f"Band name {b!r} collides with a geometry column.")
        seen.add(b)
        cleaned.append(b)
    if not cleaned:
        raise ValueError("Provide at least one band (ordered blue to red).")
    return cleaned


def _validate_pixel_scale(pixel_scale_arcsec: float) -> float:
    ps = _require_finite("pixel_scale_arcsec", pixel_scale_arcsec)
    if ps <= 0.0:
        raise ValueError(f"pixel_scale_arcsec must be positive, got {ps!r}")
    return ps


def _normalize_row(row: Mapping[str, Any], bands: Sequence[str], index: int = 0) -> dict[str, Any]:
    if not isinstance(row, Mapping):
        raise ValueError(f"Row {index} must be a mapping/object.")
    x = _require_finite(f"row[{index}].x_pixel", row.get("x_pixel"))
    y = _require_finite(f"row[{index}].y_pixel", row.get("y_pixel"))
    r_eff = _require_finite(f"row[{index}].half_light_radius_arcsec", row.get("half_light_radius_arcsec", 0.0))
    kind = row.get("type")
    if kind not in ("sersic", "point_source") or (kind == "sersic") != (r_eff > 0):
        raise ValueError(f"row[{index}] requires type sersic with positive radius or point_source without an extended profile.")
    if r_eff < 0.0:
        raise ValueError(f"row[{index}].half_light_radius_arcsec must be >= 0, got {r_eff!r}")
    n = _require_finite(f"row[{index}].sersic_index", row.get("sersic_index", 1.0))
    q = _require_finite(f"row[{index}].axis_ratio", row.get("axis_ratio", 1.0))
    theta_deg = _require_finite(f"row[{index}].position_angle_deg", row.get("position_angle_deg", 0.0))
    if r_eff > 0.0:
        if n <= 0.0:
            raise ValueError(f"row[{index}].sersic_index must be positive for extended sources, got {n!r}")
        if not (0.05 <= q <= 1.0):
            raise ValueError(f"row[{index}].axis_ratio must lie in [0.05, 1], got {q!r}")
    else:
        if n <= 0.0:
            n = 1.0
        if not (0.0 < q <= 1.0):
            q = 1.0

    raw_mags = row.get("apparent_magnitudes")
    if not isinstance(raw_mags, Mapping):
        raise ValueError(f"row[{index}].apparent_magnitudes must be an object mapping band names to apparent magnitudes.")
    mags: dict[str, float] = {}
    for b in bands:
        if b not in raw_mags:
            raise ValueError(f"row[{index}].apparent_magnitudes is missing band {b!r}.")
        mags[b] = _require_finite(f"row[{index}].apparent_magnitudes[{b!r}]", raw_mags[b])

    out: dict[str, Any] = {
        "type": kind,
        "x_pixel": x,
        "y_pixel": y,
        "half_light_radius_arcsec": r_eff,
        "sersic_index": n,
        "axis_ratio": q,
        "position_angle_deg": theta_deg,
        "apparent_magnitudes": mags,
    }
    for opt in ("morphology", "seed", "arms", "winding", "bulge_frac", "bar", "dust", "companions"):
        if opt in row and row[opt] is not None:
            out[opt] = row[opt]
    return out


def _row_seed(master_seed: int, row_index: int, explicit_seed: Any = None) -> int:
    if explicit_seed is not None:
        return int(explicit_seed)
    payload = f"artpop-galaxy-structure-v1:{int(master_seed)}:{int(row_index)}".encode("ascii")
    return int.from_bytes(hashlib.blake2b(payload, digest_size=8).digest(), "little")


def _wrap_angle_180(deg: float) -> float:
    return (deg + 90.0) % 180.0 - 90.0


def _disk_to_sky(
    u: float,
    v_disk: float,
    x0: float,
    y0: float,
    q: float,
    cos_t: float,
    sin_t: float,
) -> tuple[float, float]:
    v = v_disk * q
    return x0 + cos_t * u - sin_t * v, y0 + sin_t * u + cos_t * v


def _project_ellipse(
    a_disk: float,
    q_disk: float,
    alpha_rad: float,
    q_inc: float,
    cos_t: float,
    sin_t: float,
) -> tuple[float, float, float]:
    """Project a disk-plane ellipse ``(a_disk, q_disk, alpha_rad)`` onto the sky."""
    ca = math.cos(alpha_rad)
    sa = math.sin(alpha_rad)
    b_disk = a_disk * q_disk
    # Columns of T = R(theta) diag(1, q_inc) R(alpha) diag(a_disk, b_disk)
    u1, v1 = ca * a_disk, q_inc * sa * a_disk
    u2, v2 = -sa * b_disk, q_inc * ca * b_disk
    t00 = cos_t * u1 - sin_t * v1
    t10 = sin_t * u1 + cos_t * v1
    t01 = cos_t * u2 - sin_t * v2
    t11 = sin_t * u2 + cos_t * v2
    cxx = t00 * t00 + t01 * t01
    cyy = t10 * t10 + t11 * t11
    cxy = t00 * t10 + t01 * t11
    tr = cxx + cyy
    diff = cxx - cyy
    disc = math.hypot(diff, 2.0 * cxy)
    lam1 = max(1e-18, 0.5 * (tr + disc))
    lam2 = max(1e-18, 0.5 * (tr - disc))
    a_sky = math.sqrt(lam1)
    q_sky = min(1.0, max(0.06, math.sqrt(lam2 / lam1)))
    theta_sky = _wrap_angle_180(math.degrees(0.5 * math.atan2(2.0 * cxy, diff)))
    return a_sky, q_sky, theta_sky


def _clamp(val: float, lo: float, hi: float) -> float:
    return lo if val < lo else (hi if val > hi else val)


def _galaxy_color_index(mags: Mapping[str, float], bands: Sequence[str]) -> float:
    """Blue-minus-red AB color (positive = redder; 0.0 for single-band catalogs)."""
    if len(bands) < 2:
        return 0.0
    return float(mags[bands[0]] - mags[bands[-1]])


def classify_morphology(
    row: Mapping[str, Any],
    *,
    pixel_scale_arcsec: float,
    bands: Sequence[str],
    rng: random.Random,
    min_r_eff_px: float = 1.5,
) -> str:
    """Classify an observed galaxy row into ``spiral``, ``elliptical``, ``irregular``, ``disk``, or ``smooth``."""
    r_eff = float(row.get("half_light_radius_arcsec", 0.0))
    if r_eff <= 0.0 or (r_eff / pixel_scale_arcsec) < min_r_eff_px:
        return "smooth"
    n = float(row.get("sersic_index", 1.0))
    q = float(row.get("axis_ratio", 1.0))
    color = _galaxy_color_index(row["apparent_magnitudes"], bands)
    if n >= 2.45:
        return "elliptical"
    if n >= 2.15 and color > 1.35 and q > 0.55:
        return "elliptical"
    if n < 0.65:
        return "irregular"
    if n < 1.15 and color < 0.35 and rng.random() < 0.18:
        return "irregular"
    if n >= 1.95 and color > 1.20 and rng.random() < 0.35:
        return "disk"
    return "spiral"


def integrated_mags(rows: Sequence[Mapping[str, Any]], bands: Sequence[str]) -> dict[str, float]:
    """Compute exact integrated apparent magnitudes per band across component rows."""
    band_list = _validate_bands(bands)
    if not rows:
        raise ValueError("Cannot compute integrated magnitudes of an empty component list.")
    out: dict[str, float] = {}
    for b in band_list:
        ms = [float(r["apparent_magnitudes"][b]) if "apparent_magnitudes" in r else float(r[b]) for r in rows]
        m_min = min(ms)
        total = math.fsum(10.0 ** (-0.4 * (m - m_min)) for m in ms)
        out[b] = m_min - 2.5 * math.log10(total)
    return out


def _finalize_components(
    components: Sequence[_Component],
    target_mags: Mapping[str, float],
    bands: Sequence[str],
    max_components: int,
) -> list[dict[str, Any]]:
    """Enforce component cap and normalize flux **exactly** in every band."""
    if not components:
        raise ValueError("Component list must not be empty.")
    kept = list(components)
    if len(kept) > max_components:
        # Preserve the highest-weight structural components when trimming to cap.
        indexed = sorted(range(len(kept)), key=lambda i: kept[i].weight, reverse=True)[:max_components]
        indexed.sort()
        kept = [kept[i] for i in indexed]

    n_bands = len(bands)
    per_band_mags: list[list[float]] = []
    for k, band in enumerate(bands):
        u = 0.0 if n_bands == 1 else -1.0 + 2.0 * k / (n_bands - 1)
        # Cardelli-like monotonic extinction weight peaking in the bluest band.
        dust_k = 0.0 if n_bands == 1 else ((1.0 - u) * 0.5) ** 1.15
        log_vals = [
            math.log(max(c.weight, 1e-30)) + _LN10 * (0.2 * c.color_delta * u - 0.4 * max(0.0, c.dust_av) * dust_k)
            for c in kept
        ]
        m_max = max(log_vals)
        raw = [math.exp(lv - m_max) for lv in log_vals]
        total = math.fsum(raw)
        log_total = math.log(total)
        target_m = float(target_mags[band])
        per_band_mags.append([target_m - 2.5 * ((lv - m_max - log_total) / _LN10) for lv in log_vals])

    out: list[dict[str, Any]] = []
    for i, c in enumerate(kept):
        r_eff = max(0.0, float(c.half_light_radius_arcsec))
        n_val = max(0.3, float(c.n)) if r_eff > 0.0 else 1.0
        q_val = _clamp(float(c.q), 0.05, 1.0) if r_eff > 0.0 else 1.0
        theta_val = _wrap_angle_180(float(c.theta_deg)) if r_eff > 0.0 else 0.0
        out.append({
            "x_pixel": float(c.x),
            "y_pixel": float(c.y),
            "half_light_radius_arcsec": r_eff,
            "sersic_index": n_val,
            "axis_ratio": q_val,
            "position_angle_deg": theta_val,
            "apparent_magnitudes": {bands[k]: per_band_mags[k][i] for k in range(n_bands)},
        })
    return out


def _add_irregular_companion(
    comps: list[_Component],
    *,
    x0: float,
    y0: float,
    r_eff: float,
    pixel_scale: float,
    total_weight: float,
    budget: int,
    rng: random.Random,
    red_biased: bool = False,
) -> None:
    """Append a compact off-center irregular/dwarf satellite companion."""
    if budget <= 0 or total_weight <= 0.0:
        return
    dist = r_eff * rng.uniform(1.45, 2.25)
    ang = rng.uniform(0.0, _TWO_PI)
    cx = x0 + (dist / pixel_scale) * math.cos(ang)
    cy = y0 + (dist / pixel_scale) * math.sin(ang)
    r_comp = max(0.65 * pixel_scale, r_eff * rng.uniform(0.14, 0.25))
    q_comp = rng.uniform(0.48, 0.88)
    pa_comp = rng.uniform(-90.0, 90.0)
    base_color = rng.uniform(0.10, 0.35) if red_biased else rng.uniform(-0.45, 0.05)
    n_knots = min(max(0, budget - 1), rng.randint(1, 3))
    env_frac = 0.68 if n_knots > 0 else 1.0
    comps.append(_Component(cx, cy, r_comp, 1.0 if red_biased else 0.8, q_comp, pa_comp, total_weight * env_frac, base_color))
    if n_knots > 0:
        rem = total_weight * (1.0 - env_frac)
        raw_w = [rng.uniform(0.5, 1.4) for _ in range(n_knots)]
        sw = sum(raw_w)
        r_comp_px = r_comp / pixel_scale
        for kw in raw_w:
            dx = rng.gauss(0.0, 0.45 * r_comp_px)
            dy = rng.gauss(0.0, 0.45 * r_comp_px)
            rk = max(0.48 * pixel_scale, r_comp * rng.uniform(0.24, 0.48))
            col = base_color + (rng.uniform(-0.15, 0.12) if red_biased else rng.uniform(-0.65, -0.20))
            comps.append(_Component(cx + dx, cy + dy, rk, 0.5, rng.uniform(0.55, 0.95), rng.uniform(-90.0, 90.0), rem * kw / sw, col))


def _spiral_budget(r_eff_px: float, detail: float, max_components: int) -> int:
    if r_eff_px < 3.5:
        raw = int(round(detail * (3.0 + 1.0 * (r_eff_px - 1.5))))
        return int(_clamp(raw, 2, min(8, max_components)))
    raw = int(round(detail * (8.0 + 6.2 * (r_eff_px ** 0.85))))
    return int(_clamp(raw, 8, max_components))


def _build_spiral(
    row: Mapping[str, Any],
    *,
    pixel_scale: float,
    bands: Sequence[str],
    r_eff_px: float,
    detail: float,
    max_components: int,
    rng: random.Random,
    dust: bool,
    companions: bool,
    resolved_stars: bool,
) -> list[_Component]:
    x0 = float(row["x_pixel"])
    y0 = float(row["y_pixel"])
    r_eff = float(row["half_light_radius_arcsec"])
    n_in = float(row["sersic_index"])
    q = float(row["axis_ratio"])
    theta_deg = float(row["position_angle_deg"])
    cos_t = math.cos(math.radians(theta_deg))
    sin_t = math.sin(math.radians(theta_deg))
    color = _galaxy_color_index(row["apparent_magnitudes"], bands)

    budget = _spiral_budget(r_eff_px, detail, max_components)
    comps: list[_Component] = []

    # Bulge-to-total fraction driven by input Sersic index n and gently by observed color.
    if "bulge_frac" in row:
        bt = _clamp(float(row["bulge_frac"]), 0.0, 0.65)
    else:
        bt_n = 0.08 + 0.24 * _clamp((n_in - 0.7) / 1.5, 0.0, 1.0)
        bt_col = 0.04 * _clamp((color - 0.8) / 1.2, -1.0, 1.0) if len(bands) >= 2 else 0.0
        bt = _clamp(bt_n + bt_col + rng.uniform(-0.03, 0.03), 0.04, 0.48)

    is_edge_on = q < 0.30 and r_eff_px >= 4.5
    use_dust = bool(row.get("dust", dust))
    use_comp = bool(row.get("companions", companions))
    has_companion = use_comp and r_eff_px >= 12.0 and budget >= 28 and rng.random() < 0.16
    w_comp = rng.uniform(0.02, 0.045) if has_companion else 0.0
    comp_slots = min(4, max(2, budget // 35)) if has_companion else 0

    # Central bulge (rounder, older/redder than disk).
    r_bulge = max(0.55 * pixel_scale, r_eff * (0.16 + 0.15 * bt) * rng.uniform(0.90, 1.12))
    n_bulge = 2.0 if bt < 0.22 else 3.0
    q_bulge = _clamp(q + (1.0 - q) * (0.64 if is_edge_on else 0.48), 0.48, 0.96)
    pa_bulge = theta_deg + rng.uniform(-10.0, 10.0)
    bulge_color = rng.uniform(0.55, 0.80)
    has_nsc = resolved_stars and r_eff_px >= 20.0 and budget >= 40
    if bt > 0.0:
        if has_nsc:
            nsc_frac = rng.uniform(0.025, 0.055)
            comps.append(_Component(x0, y0, r_bulge, n_bulge, q_bulge, pa_bulge, bt * (1.0 - nsc_frac), bulge_color))
            r_nsc = max(0.45 * pixel_scale, min(1.8 * pixel_scale, 0.018 * r_eff))
            comps.append(_Component(
                x0 + rng.gauss(0.0, 0.12), y0 + rng.gauss(0.0, 0.12),
                r_nsc, 1.5, rng.uniform(0.78, 0.95), rng.uniform(-90.0, 90.0),
                bt * nsc_frac, bulge_color - rng.uniform(0.30, 0.50),
            ))
        else:
            comps.append(_Component(x0, y0, r_bulge, n_bulge, q_bulge, pa_bulge, bt, bulge_color))

    # Nearly edge-on disk: bifurcated bright disk slabs around a dark equatorial dust lane.
    if is_edge_on:
        w_rem = max(0.05, 1.0 - bt - w_comp)
        if use_dust and budget >= 5:
            slab_w = 0.64 * w_rem
            env_w = 0.12 * w_rem
            sf_w = 0.24 * w_rem
            # Vertical offset along minor axis carves a genuine dark equatorial dust lane.
            v_off_px = max(0.90, 0.16 * q * r_eff_px)
            q_slab = _clamp(0.54 * q, 0.06, 0.22)
            r_slab = r_eff * rng.uniform(0.96, 1.08)
            for sign in (-1.0, 1.0):
                sx = x0 - sin_t * (sign * v_off_px)
                sy = y0 + cos_t * (sign * v_off_px)
                asym = 1.0 + 0.08 * sign * rng.uniform(-1.0, 1.0)
                comps.append(_Component(sx, sy, r_slab, 1.0, q_slab, theta_deg, 0.5 * slab_w * asym, rng.uniform(0.14, 0.28)))
            # Faint thick warm-reddish halo so the midplane valley stays dark and dusty, not glowing.
            comps.append(_Component(
                x0, y0, r_eff * 1.12, 1.0, _clamp(1.45 * q, 0.14, 0.55), theta_deg,
                env_w, rng.uniform(0.35, 0.55), dust_av=rng.uniform(0.35, 0.65),
            ))
        else:
            sf_w = 0.24 * w_rem
            comps.append(_Component(x0, y0, r_eff * 1.05, 1.0, q, theta_deg, 0.76 * w_rem, rng.uniform(0.15, 0.28)))

        # Blue star-forming ridges and knots along the bright upper/lower lanes above & below the dust lane.
        n_knots = max(1, budget - len(comps) - comp_slots)
        raw_w = [rng.lognormvariate(0.0, 0.55) for _ in range(n_knots)]
        sw = sum(raw_w)
        v_band_px = max(0.9, 0.18 * q * r_eff_px)
        for j, kw in enumerate(raw_w):
            side = rng.choice((-1.0, 1.0))
            frac = (j + rng.random()) / n_knots
            u_px = rng.choice((-1.0, 1.0)) * (0.22 + 1.85 * (frac ** 1.15)) * r_eff_px
            v_px = side * v_band_px * rng.uniform(0.85, 1.65) + rng.gauss(0.0, 0.28 * v_band_px)
            kx = x0 + cos_t * u_px - sin_t * v_px
            ky = y0 + sin_t * u_px + cos_t * v_px
            rk = max(0.55 * pixel_scale, r_eff * rng.uniform(0.045, 0.14))
            qk = _clamp(q * rng.uniform(0.95, 1.75), 0.12, 0.72)
            col = rng.uniform(-1.15, -0.50)
            comps.append(_Component(kx, ky, rk, 0.5, qk, theta_deg + rng.uniform(-5.0, 5.0), sf_w * kw / sw, col))

        if has_companion:
            _add_irregular_companion(
                comps, x0=x0, y0=y0, r_eff=r_eff, pixel_scale=pixel_scale,
                total_weight=w_comp, budget=comp_slots, rng=rng,
            )
        return comps

    # Optional central bar (for non-edge-on spirals large enough to show one).
    if "bar" in row:
        has_bar = bool(row["bar"])
    else:
        has_bar = r_eff_px >= 8.0 and budget >= 24 and rng.random() < 0.45
    w_bar = rng.uniform(0.05, 0.095) * (1.0 - bt) if has_bar else 0.0
    alpha_bar = rng.uniform(-0.95, 0.95)
    if has_bar:
        a_bar_sky, q_bar_sky, pa_bar_sky = _project_ellipse(
            r_eff * rng.uniform(0.28, 0.42),
            rng.uniform(0.30, 0.44),
            alpha_bar,
            q,
            cos_t,
            sin_t,
        )
        comps.append(_Component(
            x0 + rng.gauss(0.0, 0.012 * r_eff_px),
            y0 + rng.gauss(0.0, 0.012 * r_eff_px),
            max(0.6 * pixel_scale, a_bar_sky),
            0.7,
            q_bar_sky,
            pa_bar_sky,
            w_bar,
            rng.uniform(0.36, 0.56),
        ))

    w_disk_tot = max(0.05, 1.0 - bt - w_bar - w_comp)

    # Small marginally resolved spiral (1.5 <= r_eff_px < 3.5): disk + bulge + 1-4 blue knots.
    if r_eff_px < 3.5:
        n_knots = max(1, budget - len(comps))
        w_smooth = 0.72 * w_disk_tot
        w_knots = 0.28 * w_disk_tot
        comps.append(_Component(x0, y0, r_eff * rng.uniform(1.04, 1.15), 1.0, q, theta_deg, w_smooth, rng.uniform(0.18, 0.30)))
        base_phi = rng.uniform(0.0, _TWO_PI)
        raw_w = [rng.uniform(0.5, 1.4) for _ in range(n_knots)]
        sw = sum(raw_w)
        for j, kw in enumerate(raw_w):
            phi = base_phi + j * (_TWO_PI / n_knots) + rng.uniform(-0.42, 0.42)
            rad_px = r_eff_px * rng.uniform(0.45, 1.15)
            kx, ky = _disk_to_sky(rad_px * math.cos(phi), rad_px * math.sin(phi), x0, y0, q, cos_t, sin_t)
            rk = max(0.5 * pixel_scale, r_eff * rng.uniform(0.22, 0.38))
            a_s, q_s, pa_s = _project_ellipse(rk, rng.uniform(0.55, 0.90), phi + 1.3, q, cos_t, sin_t)
            comps.append(_Component(kx, ky, a_s, 0.5, q_s, pa_s, w_knots * kw / sw, rng.uniform(-0.95, -0.45)))
        return comps

    # Smooth underlying old exponential disk (warm, moderate brightness so dark inter-arm lanes read clearly).
    w_smooth = w_disk_tot * rng.uniform(0.36, 0.46)
    comps.append(_Component(
        x0, y0, r_eff * rng.uniform(1.04, 1.16), 1.0, q, theta_deg, w_smooth, rng.uniform(0.26, 0.40),
    ))

    # Allocate remaining budget across diffuse arm clouds, OB clumps, and subtle sparkle stars.
    rem_slots = max(4, budget - len(comps) - comp_slots)
    want_stars = resolved_stars and r_eff_px >= 24.0 and rem_slots >= 50

    n_stars = int(rem_slots * 0.18) if want_stars else 0
    n_clumps = max(2, int((rem_slots - n_stars) * 0.42))
    n_arm_patches = max(4, rem_slots - n_stars - n_clumps)

    w_struct = w_disk_tot - w_smooth
    w_stars = w_struct * (0.022 if n_stars > 0 else 0.0)
    w_clumps = (w_struct - w_stars) * rng.uniform(0.34, 0.44)
    w_arms = w_struct - w_stars - w_clumps

    # Asymmetric logarithmic spiral arms + optional feathery spurs.
    chirality = float(row["winding"]) if "winding" in row else rng.choice((-1.0, 1.0))
    chirality = 1.0 if chirality >= 0.0 else -1.0
    if "arms" in row:
        n_primary = int(_clamp(int(row["arms"]), 1, 5))
    else:
        n_primary = 2 if (has_bar or rng.random() < 0.74) else 3
    k_wind = rng.uniform(2.0, 3.0)
    r_core = 0.24 * r_eff_px
    r_ref = 0.65 * r_eff_px
    r_start = (0.36 if has_bar else 0.28) * r_eff_px
    phi0 = (alpha_bar + rng.uniform(-0.16, 0.16)) if has_bar else rng.uniform(0.0, _TWO_PI)

    # Scale radial extent smoothly with apparent size so small deep-field galaxies stay compact & coherent.
    extent_scale = 1.85 + 0.90 * _clamp((r_eff_px - 4.0) / 50.0, 0.0, 1.0)

    # Each arm: (phi_offset, k_arm, r_min, r_max, weight, a1, k1, p1, a2, k2, p2)
    arm_specs: list[tuple[float, ...]] = []
    prim_weights = [rng.uniform(0.65, 1.35) for _ in range(n_primary)]
    if n_primary == 2:
        dom = rng.uniform(0.54, 0.64)
        prim_weights = [dom, 1.0 - dom] if rng.random() < 0.5 else [1.0 - dom, dom]
    for a in range(n_primary):
        phase_jit = 0.0 if a == 0 else rng.uniform(-0.24, 0.24)
        phi_a = phi0 + a * (_TWO_PI / n_primary) + phase_jit
        k_a = k_wind * rng.uniform(0.93, 1.07)
        r_max_a = r_eff_px * extent_scale * rng.uniform(0.90, 1.12)
        arm_specs.append((
            phi_a, k_a, r_start, r_max_a, prim_weights[a],
            rng.uniform(0.08, 0.20), rng.uniform(2.2, 4.0), rng.uniform(0.0, _TWO_PI),
            rng.uniform(0.04, 0.10), rng.uniform(5.0, 7.6), rng.uniform(0.0, _TWO_PI),
        ))

    # Add 1-2 weaker secondary spurs branching off primary arms for larger spirals.
    if r_eff_px >= 10.0 and n_arm_patches >= 18:
        n_spurs = 1 if r_eff_px < 28.0 else 2
        prim_sum = sum(s[4] for s in arm_specs)
        for sp in range(n_spurs):
            parent = arm_specs[sp % n_primary]
            r_br = r_eff_px * rng.uniform(0.75, 1.35)
            phi_br = (
                parent[0]
                + chirality * parent[1] * math.log((r_br + r_core) / r_ref)
                + parent[5] * math.sin(parent[6] * (r_br / r_eff_px) + parent[7])
            )
            k_sp = parent[1] * rng.uniform(0.68, 0.84)
            phi_sp = phi_br - chirality * k_sp * math.log((r_br + r_core) / r_ref) + chirality * rng.uniform(0.14, 0.28)
            arm_specs.append((
                phi_sp, k_sp, r_br, r_eff_px * extent_scale * rng.uniform(0.85, 1.02), 0.17 * prim_sum / n_spurs,
                rng.uniform(0.07, 0.14), rng.uniform(3.0, 4.8), rng.uniform(0.0, _TWO_PI),
                0.0, 1.0, 0.0,
            ))

    total_arm_w = sum(s[4] for s in arm_specs)

    def _arm_point(spec: tuple[float, ...], r_px: float) -> tuple[float, float, float, float]:
        phi_a, k_a, _, _, _, a1, k1, p1, a2, k2, p2 = spec
        rn = r_px / r_eff_px
        phi = (
            phi_a
            + chirality * k_a * math.log((r_px + r_core) / r_ref)
            + a1 * math.sin(k1 * rn + p1)
            + a2 * math.sin(k2 * rn + p2)
        )
        dphi_dr = (
            chirality * k_a / (r_px + r_core)
            + (a1 * k1 / r_eff_px) * math.cos(k1 * rn + p1)
            + (a2 * k2 / r_eff_px) * math.cos(k2 * rn + p2)
        )
        cp, sp_ = math.cos(phi), math.sin(phi)
        tx = cp - r_px * dphi_dr * sp_
        ty = sp_ + r_px * dphi_dr * cp
        alpha_tan = math.atan2(ty, tx)
        return r_px * cp, r_px * sp_, phi, alpha_tan

    # Spatially correlated patchy dust-cloud optical depth field (dims & gently reddens dusty rifts).
    dust_waves = [
        (rng.uniform(2.8, 5.5), rng.randint(2, 5), rng.uniform(0.0, _TWO_PI), rng.uniform(0.45, 0.85))
        for _ in range(3)
    ]

    def _dust_tau(r_px: float, phi: float, concave_shift: float = 0.0) -> float:
        if not use_dust:
            return 0.0
        rn = r_px / r_eff_px
        val = 0.0
        for kr, m_az, ph, amp in dust_waves:
            val += amp * math.sin(kr * rn + chirality * m_az * phi + ph)
        # Localized patchy dust clouds + stronger extinction on the concave inner side of arms.
        patch_tau = max(0.0, val - 0.30) * math.exp(-0.30 * rn)
        lane_tau = max(0.0, -concave_shift) * 1.4 * math.exp(-0.40 * rn)
        return patch_tau + lane_tau

    # 1) Stratified diffuse spiral-arm clouds for continuous, feathery arms (no accidental holes).
    arm_items: list[_Component] = []
    arm_counts: list[int] = []
    assigned = 0
    for idx_a, spec in enumerate(arm_specs):
        if idx_a == len(arm_specs) - 1:
            cnt = max(1, n_arm_patches - assigned)
        else:
            cnt = max(1, int(round(n_arm_patches * (spec[4] / total_arm_w))))
            cnt = min(cnt, max(1, n_arm_patches - assigned - (len(arm_specs) - 1 - idx_a)))
        arm_counts.append(cnt)
        assigned += cnt

    # Slightly larger relative patches when apparent size is small so small spirals stay smooth.
    size_boost = 1.0 + 0.55 * _clamp((18.0 - r_eff_px) / 14.0, 0.0, 1.0)
    for spec, cnt in zip(arm_specs, arm_counts):
        r_min, r_max, arm_w = spec[2], spec[3], spec[4]
        for j in range(cnt):
            # Stratified quantile along arm with smooth concentration in the inner/mid disk.
            u_q = (j + rng.uniform(0.15, 0.85)) / cnt
            r_px = r_min + (r_max - r_min) * (u_q ** 1.25)
            u_d, v_d, phi, alpha_tan = _arm_point(spec, r_px)
            # Transverse scatter (signed normal shift: negative = concave inner dust-lane side).
            nx = -math.sin(alpha_tan) * chirality
            ny = math.cos(alpha_tan) * chirality
            t_sigma = (0.065 + 0.048 * (r_px / r_eff_px)) * r_eff_px
            trans_n = rng.gauss(0.15 * t_sigma, t_sigma)
            along = rng.gauss(0.0, 0.45 * t_sigma)
            u_d += trans_n * nx + along * math.cos(alpha_tan)
            v_d += trans_n * ny + along * math.sin(alpha_tan)
            px, py = _disk_to_sky(u_d, v_d, x0, y0, q, cos_t, sin_t)
            rn = r_px / r_eff_px
            a_patch = max(0.85 * pixel_scale, r_eff * size_boost * rng.uniform(0.10, 0.21) * (0.78 + 0.26 * rn))
            q_patch = rng.uniform(0.48, 0.84)
            a_s, q_s, pa_s = _project_ellipse(a_patch, q_patch, alpha_tan + rng.gauss(0.0, 0.18), q, cos_t, sin_t)
            # Smooth inner ramp so arms feather out from bulge/bar ends with no sharp hook.
            inner_ramp = 1.0 - math.exp(-(((r_px - r_min) / (0.28 * r_eff_px)) + 0.25) ** 2)
            concave_norm = trans_n / max(t_sigma, 1e-6)
            tau = _dust_tau(r_px, phi, concave_shift=concave_norm)
            w_item = arm_w * inner_ramp * math.exp(-0.82 * rn - 1.35 * tau) * rng.lognormvariate(0.0, 0.28)
            col = rng.gauss(-0.42 - 0.06 * min(rn, 2.0), 0.12)
            arm_items.append(_Component(px, py, a_s, 0.5, q_s, pa_s, w_item, col, dust_av=0.35 * tau))

    sw = sum(c.weight for c in arm_items) or 1.0
    for c in arm_items:
        c.weight = w_arms * (c.weight / sw)
    comps.extend(arm_items)

    # 2) Correlated blue star-forming OB / HII complexes along the outer/bright arm crests.
    arm_cdf: list[float] = []
    acc = 0.0
    for s in arm_specs:
        acc += s[4] / total_arm_w
        arm_cdf.append(acc)

    def _pick_arm() -> tuple[float, ...]:
        t = rng.random()
        for idx, c in enumerate(arm_cdf):
            if t <= c:
                return arm_specs[idx]
        return arm_specs[-1]

    clump_items: list[_Component] = []
    complex_centers: list[tuple[float, float, float, float, float]] = []
    avg_sub = 1.0 if n_clumps < 8 else (2.0 if n_clumps < 45 else 2.4)
    n_complexes = max(1, int(round(n_clumps / avg_sub)))
    remaining_clumps = n_clumps
    for idx_c in range(n_complexes):
        if remaining_clumps <= 0:
            break
        spec = _pick_arm()
        r_min, r_max = spec[2], spec[3] * 0.92
        u_q = (idx_c + rng.uniform(0.15, 0.85)) / n_complexes
        r_px = r_min + (r_max - r_min) * (u_q ** 1.15)
        u_c, v_c, phi, alpha_tan = _arm_point(spec, r_px)
        # Offset slightly toward convex/outer star-forming ridge (leaving concave side darker/dusty).
        nx = -math.sin(alpha_tan) * chirality
        ny = math.cos(alpha_tan) * chirality
        crest_jit = (0.035 + 0.035 * (r_px / r_eff_px)) * r_eff_px
        ridge_bias = (0.045 * r_eff_px) if use_dust else 0.0
        u_c += ridge_bias * nx + rng.gauss(0.0, crest_jit)
        v_c += ridge_bias * ny + rng.gauss(0.0, crest_jit)
        tau = _dust_tau(r_px, phi)
        col_c = rng.uniform(-1.38, -0.82)
        inner_ramp = 1.0 - math.exp(-(((r_px - r_min) / (0.25 * r_eff_px)) + 0.20) ** 2)
        lum_c = inner_ramp * rng.lognormvariate(0.0, 0.62) * math.exp(-0.60 * (r_px / r_eff_px) - 1.25 * tau)
        spread_c = r_eff_px * rng.uniform(0.025, 0.062)
        if idx_c == n_complexes - 1:
            n_sub = remaining_clumps
        else:
            n_sub = min(remaining_clumps, max(1, int(round(rng.lognormvariate(math.log(avg_sub), 0.42)))))
        remaining_clumps -= n_sub
        complex_centers.append((u_c, v_c, spread_c, col_c, lum_c))
        for _ in range(n_sub):
            uk = u_c + rng.gauss(0.0, spread_c)
            vk = v_c + rng.gauss(0.0, spread_c)
            kx, ky = _disk_to_sky(uk, vk, x0, y0, q, cos_t, sin_t)
            rk = max(0.50 * pixel_scale, r_eff * rng.uniform(0.013, 0.056) * (0.9 + 0.35 * (size_boost - 1.0)))
            a_s, q_s, pa_s = _project_ellipse(rk, rng.uniform(0.52, 0.94), alpha_tan + rng.uniform(-0.8, 0.8), q, cos_t, sin_t)
            w_k = lum_c * rng.expovariate(1.0)
            col_k = col_c + rng.gauss(0.0, 0.14)
            clump_items.append(_Component(kx, ky, a_s, 0.5, q_s, pa_s, w_k, col_k, dust_av=0.25 * tau))

    sw_c = sum(c.weight for c in clump_items) or 1.0
    for c in clump_items:
        c.weight = w_clumps * (c.weight / sw_c)
    comps.extend(clump_items)

    # 3) Bounded sparkle of unresolved OB stars inside bright complexes + faint compact halo clusters.
    if n_stars > 0 and complex_centers:
        star_items: list[_Component] = []
        n_red_cl = max(1, n_stars // 8)
        n_ob_stars = n_stars - n_red_cl
        c_tot = sum(cc[4] for cc in complex_centers) or 1.0
        c_cdf: list[float] = []
        acc_c = 0.0
        for cc in complex_centers:
            acc_c += cc[4] / c_tot
            c_cdf.append(acc_c)
        ob_raw: list[_Component] = []
        for _ in range(n_ob_stars):
            t = rng.random()
            chosen = complex_centers[-1]
            for idx_cc, cv in enumerate(c_cdf):
                if t <= cv:
                    chosen = complex_centers[idx_cc]
                    break
            u_c, v_c, spread_c, col_c, _ = chosen
            sx, sy = _disk_to_sky(
                u_c + rng.gauss(0.0, 0.85 * spread_c),
                v_c + rng.gauss(0.0, 0.85 * spread_c),
                x0, y0, q, cos_t, sin_t,
            )
            ob_raw.append(_Component(
                sx, sy, 0.0, 1.0, 1.0, 0.0,
                rng.lognormvariate(0.0, 0.55),
                col_c + rng.gauss(0.0, 0.14),
            ))
        sw_ob = sum(c.weight for c in ob_raw) or 1.0
        for c in ob_raw:
            c.weight = (0.82 * w_stars) * (c.weight / sw_ob)
        star_items.extend(ob_raw)

        red_raw: list[_Component] = []
        for _ in range(n_red_cl):
            rad = r_eff_px * min(2.2, rng.gammavariate(1.5, 0.55))
            ang = rng.uniform(0.0, _TWO_PI)
            sx, sy = _disk_to_sky(rad * math.cos(ang), rad * math.sin(ang), x0, y0, q, cos_t, sin_t)
            red_raw.append(_Component(
                sx, sy, 0.0, 1.0, 1.0, 0.0,
                rng.lognormvariate(0.0, 0.45),
                rng.uniform(0.30, 0.65),
            ))
        sw_rc = sum(c.weight for c in red_raw) or 1.0
        for c in red_raw:
            c.weight = (0.18 * w_stars) * (c.weight / sw_rc)
        star_items.extend(red_raw)
        comps.extend(star_items)

    if has_companion:
        _add_irregular_companion(
            comps, x0=x0, y0=y0, r_eff=r_eff, pixel_scale=pixel_scale,
            total_weight=w_comp, budget=comp_slots, rng=rng,
        )
    return comps


def _build_elliptical(
    row: Mapping[str, Any],
    *,
    pixel_scale: float,
    r_eff_px: float,
    detail: float,
    max_components: int,
    rng: random.Random,
    dust: bool,
    companions: bool,
    resolved_stars: bool,
) -> list[_Component]:
    x0 = float(row["x_pixel"])
    y0 = float(row["y_pixel"])
    r_eff = float(row["half_light_radius_arcsec"])
    n_in = float(row["sersic_index"])
    q = float(row["axis_ratio"])
    theta_deg = float(row["position_angle_deg"])

    comps: list[_Component] = []
    use_comp = bool(row.get("companions", companions))
    has_comp = use_comp and r_eff_px >= 12.0 and max_components >= 6 and rng.random() < 0.14
    w_comp = rng.uniform(0.015, 0.035) if has_comp else 0.0
    comp_slots = 3 if has_comp else 0

    is_s0 = n_in < 3.1 and q < 0.76 and r_eff_px >= 3.5 and max_components >= 4
    w_s0 = rng.uniform(0.14, 0.24) if is_s0 else 0.0

    want_gcs = resolved_stars and r_eff_px >= 18.0 and max_components >= 10
    n_gcs = min(max(0, max_components - 4 - comp_slots), int(round(detail * min(55.0, 0.45 * r_eff_px)))) if want_gcs else 0
    w_gcs = rng.uniform(0.004, 0.009) if n_gcs > 0 else 0.0

    w_main = max(0.2, 1.0 - w_comp - w_s0 - w_gcs)
    core_frac = rng.uniform(0.46, 0.56)

    # Inner redder metal-rich core + outer slightly bluer stellar halo (isophote twist).
    n_core = _clamp(round(n_in + 0.3), 2.0, 4.0)
    n_halo = _clamp(round(n_in - 1.0), 1.0, 3.0)
    r_core = max(0.55 * pixel_scale, r_eff * rng.uniform(0.62, 0.78))
    r_halo = r_eff * rng.uniform(1.32, 1.62)
    q_core = _clamp(q + (1.0 - q) * rng.uniform(0.08, 0.22), 0.25, 0.98)
    q_halo = _clamp(q * rng.uniform(0.90, 1.04), 0.20, 0.98)
    twist = rng.uniform(-9.0, 9.0)
    comps.append(_Component(x0, y0, r_core, n_core, q_core, theta_deg, w_main * core_frac, rng.uniform(0.12, 0.24)))
    comps.append(_Component(x0, y0, r_halo, n_halo, q_halo, theta_deg + twist, w_main * (1.0 - core_frac), rng.uniform(-0.18, -0.08)))

    if is_s0:
        dust_av = rng.uniform(0.20, 0.45) if (bool(row.get("dust", dust)) and q < 0.50) else 0.0
        comps.append(_Component(
            x0, y0, r_eff * rng.uniform(1.05, 1.25), 1.0,
            _clamp(q * rng.uniform(0.75, 0.90), 0.14, 0.75), theta_deg,
            w_s0, rng.uniform(-0.08, 0.10), dust_av=dust_av,
        ))

    if n_gcs > 0:
        cos_t = math.cos(math.radians(theta_deg))
        sin_t = math.sin(math.radians(theta_deg))
        gc_items: list[_Component] = []
        for _ in range(n_gcs):
            rad = r_eff_px * min(3.0, rng.gammavariate(1.5, 0.75))
            ang = rng.uniform(0.0, _TWO_PI)
            gx, gy = _disk_to_sky(rad * math.cos(ang), rad * math.sin(ang), x0, y0, max(0.55, q), cos_t, sin_t)
            metal_poor = rng.random() < 0.55
            col = rng.uniform(-0.32, -0.08) if metal_poor else rng.uniform(0.05, 0.26)
            gc_items.append(_Component(gx, gy, 0.0, 1.0, 1.0, 0.0, rng.lognormvariate(0.0, 0.50), col))
        sw_g = sum(c.weight for c in gc_items) or 1.0
        for c in gc_items:
            c.weight = w_gcs * (c.weight / sw_g)
        comps.extend(gc_items)

    if has_comp:
        _add_irregular_companion(
            comps, x0=x0, y0=y0, r_eff=r_eff, pixel_scale=pixel_scale,
            total_weight=w_comp, budget=comp_slots, rng=rng, red_biased=True,
        )
    return comps


def _build_irregular(
    row: Mapping[str, Any],
    *,
    pixel_scale: float,
    r_eff_px: float,
    detail: float,
    max_components: int,
    rng: random.Random,
    dust: bool,
    companions: bool,
    resolved_stars: bool,
) -> list[_Component]:
    x0 = float(row["x_pixel"])
    y0 = float(row["y_pixel"])
    r_eff = float(row["half_light_radius_arcsec"])
    q = float(row["axis_ratio"])
    theta_deg = float(row["position_angle_deg"])
    cos_t = math.cos(math.radians(theta_deg))
    sin_t = math.sin(math.radians(theta_deg))

    budget = int(_clamp(round(0.65 * _spiral_budget(r_eff_px, detail, max_components)), 3, max_components))
    comps: list[_Component] = []

    use_dust = bool(row.get("dust", dust))
    use_comp = bool(row.get("companions", companions))
    has_comp = use_comp and r_eff_px >= 12.0 and budget >= 16 and rng.random() < 0.18
    w_comp = rng.uniform(0.025, 0.05) if has_comp else 0.0
    comp_slots = min(4, max(2, budget // 20)) if has_comp else 0

    # Two offset lopsided diffuse envelopes to break symmetry.
    w_env = (1.0 - w_comp) * rng.uniform(0.46, 0.56)
    comps.append(_Component(x0, y0, r_eff * rng.uniform(0.95, 1.15), 1.0, q, theta_deg, w_env * 0.68, rng.uniform(0.20, 0.36)))
    ang_off = rng.uniform(0.0, _TWO_PI)
    d_off = r_eff_px * rng.uniform(0.22, 0.42)
    ox, oy = _disk_to_sky(d_off * math.cos(ang_off), d_off * math.sin(ang_off), x0, y0, q, cos_t, sin_t)
    comps.append(_Component(
        ox, oy, max(0.6 * pixel_scale, r_eff * rng.uniform(0.50, 0.76)), 0.5,
        _clamp(q * rng.uniform(0.75, 1.25), 0.35, 0.95), theta_deg + rng.uniform(-40.0, 40.0),
        w_env * 0.32, rng.uniform(-0.18, 0.05),
    ))

    rem_slots = max(1, budget - len(comps) - comp_slots)
    n_stars = int(rem_slots * 0.16) if (resolved_stars and r_eff_px >= 20.0 and rem_slots >= 22) else 0
    n_clumps = max(1, rem_slots - n_stars)

    w_rem = max(0.05, 1.0 - w_comp - w_env)
    w_stars = w_rem * (0.025 if n_stars > 0 else 0.0)
    w_clumps = w_rem - w_stars

    # 2-4 asymmetric starburst complexes with patchy internal dust modulation.
    n_hubs = min(n_clumps, rng.randint(2, 4))
    hubs: list[tuple[float, float, float, float]] = []
    for _ in range(n_hubs):
        rad = r_eff_px * rng.uniform(0.12, 1.15)
        ang = rng.uniform(0.0, _TWO_PI)
        hubs.append((rad * math.cos(ang), rad * math.sin(ang), r_eff_px * rng.uniform(0.14, 0.30), rng.uniform(-1.20, -0.55)))

    # Patchy dust pockets suppress/redden clumps that fall inside them (dark rifts, not glowing blobs).
    dust_pockets = [
        (r_eff_px * rng.uniform(-0.8, 0.8), r_eff_px * rng.uniform(-0.8, 0.8), r_eff_px * rng.uniform(0.18, 0.35))
        for _ in range(2 if use_dust else 0)
    ]

    clump_items: list[_Component] = []
    for i in range(n_clumps):
        hu, hv, hs, hcol = hubs[i % n_hubs] if i < n_hubs else hubs[rng.randrange(n_hubs)]
        ku = hu + rng.gauss(0.0, hs)
        kv = hv + rng.gauss(0.0, hs)
        tau = 0.0
        for du, dv, dr in dust_pockets:
            d2 = ((ku - du) ** 2 + (kv - dv) ** 2) / max(dr * dr, 1e-6)
            tau += 1.2 * math.exp(-0.5 * d2)
        kx, ky = _disk_to_sky(ku, kv, x0, y0, q, cos_t, sin_t)
        rk = max(0.55 * pixel_scale, r_eff * rng.uniform(0.06, 0.19))
        clump_items.append(_Component(
            kx, ky, rk, 0.5, rng.uniform(0.45, 0.95), rng.uniform(-90.0, 90.0),
            rng.lognormvariate(0.0, 0.60) * math.exp(-1.1 * tau), hcol + rng.gauss(0.0, 0.15),
            dust_av=0.35 * tau,
        ))
    sw_c = sum(c.weight for c in clump_items) or 1.0
    for c in clump_items:
        c.weight = w_clumps * (c.weight / sw_c)
    comps.extend(clump_items)

    if n_stars > 0:
        star_items: list[_Component] = []
        for _ in range(n_stars):
            hu, hv, hs, hcol = hubs[rng.randrange(n_hubs)]
            sx, sy = _disk_to_sky(hu + rng.gauss(0.0, 0.85 * hs), hv + rng.gauss(0.0, 0.85 * hs), x0, y0, q, cos_t, sin_t)
            star_items.append(_Component(sx, sy, 0.0, 1.0, 1.0, 0.0, rng.lognormvariate(0.0, 0.5), hcol + rng.gauss(0.0, 0.14)))
        sw_s = sum(c.weight for c in star_items) or 1.0
        for c in star_items:
            c.weight = w_stars * (c.weight / sw_s)
        comps.extend(star_items)

    if has_comp:
        _add_irregular_companion(
            comps, x0=x0, y0=y0, r_eff=r_eff, pixel_scale=pixel_scale,
            total_weight=w_comp, budget=comp_slots, rng=rng,
        )
    return comps


def _build_disk(
    row: Mapping[str, Any],
    *,
    pixel_scale: float,
    r_eff_px: float,
    rng: random.Random,
    dust: bool,
) -> list[_Component]:
    x0 = float(row["x_pixel"])
    y0 = float(row["y_pixel"])
    r_eff = float(row["half_light_radius_arcsec"])
    n_in = float(row["sersic_index"])
    q = float(row["axis_ratio"])
    theta_deg = float(row["position_angle_deg"])
    cos_t = math.cos(math.radians(theta_deg))
    sin_t = math.sin(math.radians(theta_deg))

    bt = _clamp(float(row.get("bulge_frac", 0.16 + 0.22 * _clamp((n_in - 0.8) / 1.5, 0.0, 1.0))), 0.05, 0.55)
    r_bulge = max(0.55 * pixel_scale, r_eff * (0.18 + 0.18 * bt))
    q_bulge = _clamp(q + (1.0 - q) * 0.55, 0.45, 0.96)
    comps: list[_Component] = [
        _Component(x0, y0, r_bulge, 2.0 if bt < 0.25 else 3.0, q_bulge, theta_deg + rng.uniform(-8.0, 8.0), bt, rng.uniform(0.32, 0.54)),
    ]
    w_disk = 1.0 - bt
    if bool(row.get("dust", dust)) and q < 0.30 and r_eff_px >= 4.5:
        v_off_px = max(0.85, 0.14 * q * r_eff_px)
        q_slab = _clamp(0.58 * q, 0.06, 0.24)
        for sign in (-1.0, 1.0):
            comps.append(_Component(
                x0 - sin_t * (sign * v_off_px), y0 + cos_t * (sign * v_off_px),
                r_eff * 1.10, 1.0, q_slab, theta_deg, 0.38 * w_disk, rng.uniform(-0.12, -0.02),
            ))
        comps.append(_Component(
            x0, y0, r_eff * 1.14, 1.0, _clamp(1.35 * q, 0.12, 0.55), theta_deg,
            0.24 * w_disk, rng.uniform(0.35, 0.58), dust_av=rng.uniform(0.45, 0.85),
        ))
    else:
        comps.append(_Component(x0, y0, r_eff * 1.12, 1.0, q, theta_deg, w_disk, rng.uniform(-0.18, -0.06)))
    return comps


def _expand_normalized(
    norm: Mapping[str, Any],
    *,
    ps: float,
    band_list: Sequence[str],
    rng: random.Random,
    detail_v: float,
    min_px: float,
    cap: int,
    morph: str,
    dust: bool,
    companions: bool,
    resolved_stars: bool,
) -> list[dict[str, Any]]:
    r_eff = norm["half_light_radius_arcsec"]
    r_eff_px = r_eff / ps
    if r_eff <= 0.0 or r_eff_px < min_px or cap == 1 or morph == "smooth":
        return [{
            "x_pixel": norm["x_pixel"],
            "y_pixel": norm["y_pixel"],
            "half_light_radius_arcsec": norm["half_light_radius_arcsec"],
            "sersic_index": norm["sersic_index"],
            "axis_ratio": norm["axis_ratio"],
            "position_angle_deg": norm["position_angle_deg"],
            "apparent_magnitudes": dict(norm["apparent_magnitudes"]),
        }]

    if morph == "auto":
        morph = classify_morphology(norm, pixel_scale_arcsec=ps, bands=band_list, rng=rng, min_r_eff_px=min_px)

    if morph == "smooth":
        comps = [_Component(norm["x_pixel"], norm["y_pixel"], r_eff, norm["sersic_index"], norm["axis_ratio"], norm["position_angle_deg"], 1.0)]
    elif morph == "spiral":
        comps = _build_spiral(
            norm, pixel_scale=ps, bands=band_list, r_eff_px=r_eff_px, detail=detail_v,
            max_components=cap, rng=rng, dust=dust, companions=companions, resolved_stars=resolved_stars,
        )
    elif morph == "elliptical":
        comps = _build_elliptical(
            norm, pixel_scale=ps, r_eff_px=r_eff_px, detail=detail_v,
            max_components=cap, rng=rng, dust=dust, companions=companions, resolved_stars=resolved_stars,
        )
    elif morph == "irregular":
        comps = _build_irregular(
            norm, pixel_scale=ps, r_eff_px=r_eff_px, detail=detail_v,
            max_components=cap, rng=rng, dust=dust, companions=companions, resolved_stars=resolved_stars,
        )
    elif morph == "disk":
        comps = _build_disk(norm, pixel_scale=ps, r_eff_px=r_eff_px, rng=rng, dust=dust)
    else:
        raise ValueError(f"Unsupported morphology {morph!r}")

    return _finalize_components(comps, norm["apparent_magnitudes"], band_list, cap)


def expand_galaxy(
    row: Mapping[str, Any],
    *,
    pixel_scale_arcsec: float,
    bands: Sequence[str],
    seed: int = 42,
    detail: float = 1.0,
    min_r_eff_px: float = 1.5,
    max_components: int = 800,
    morphology: str | None = None,
    dust: bool = True,
    companions: bool = True,
    resolved_stars: bool = True,
) -> list[dict[str, Any]]:
    """Expand a single observed galaxy catalog row into flux-conserving ``simulate`` rows."""
    ps = _validate_pixel_scale(pixel_scale_arcsec)
    band_list = _validate_bands(bands)
    detail_v = _require_finite("detail", detail)
    if detail_v <= 0.0:
        raise ValueError(f"detail must be positive, got {detail!r}")
    min_px = _require_finite("min_r_eff_px", min_r_eff_px)
    if min_px < 0.0:
        raise ValueError(f"min_r_eff_px must be nonnegative, got {min_r_eff_px!r}")
    if int(max_components) < 1:
        raise ValueError(f"max_components must be >= 1, got {max_components!r}")
    cap = int(max_components)

    norm = _normalize_row(row, band_list, index=0)
    raw_morph = norm.get("morphology", "auto") if morphology is None else morphology
    morph = str(raw_morph).strip().lower()
    if morph not in MORPHOLOGIES:
        raise ValueError(f"Unknown morphology {morph!r}; expected one of {', '.join(MORPHOLOGIES)}.")

    rng = random.Random(_row_seed(seed, 0, norm.get("seed")))
    return _expand_normalized(
        norm,
        ps=ps,
        band_list=band_list,
        rng=rng,
        detail_v=detail_v,
        min_px=min_px,
        cap=cap,
        morph=morph,
        dust=dust,
        companions=companions,
        resolved_stars=resolved_stars,
    )


def expand_catalog(
    rows: Sequence[Mapping[str, Any]],
    *,
    pixel_scale_arcsec: float,
    bands: Sequence[str],
    seed: int = 42,
    detail: float = 1.0,
    min_r_eff_px: float = 1.5,
    max_components_per_galaxy: int = 800,
    max_total_components: int = 100_000,
    morphology: str = "auto",
    dust: bool = True,
    companions: bool = True,
    resolved_stars: bool = True,
) -> list[dict[str, Any]]:
    """Expand a sequence of observed catalog rows into a flat list of ``simulate`` rows."""
    ps = _validate_pixel_scale(pixel_scale_arcsec)
    band_list = _validate_bands(bands)
    detail_v = _require_finite("detail", detail)
    if detail_v <= 0.0:
        raise ValueError(f"detail must be positive, got {detail!r}")
    min_px = _require_finite("min_r_eff_px", min_r_eff_px)
    if min_px < 0.0:
        raise ValueError(f"min_r_eff_px must be nonnegative, got {min_r_eff_px!r}")
    if int(max_components_per_galaxy) < 1:
        raise ValueError(f"max_components_per_galaxy must be >= 1, got {max_components_per_galaxy!r}")
    cap = int(max_components_per_galaxy)
    if max_total_components < max(1, len(rows)):
        raise ValueError('Total component budget must allow at least one component per input row.')
    if not rows:
        raise ValueError("Provide at least one input catalog row.")
    default_morph = str(morphology).strip().lower()
    if default_morph not in MORPHOLOGIES:
        raise ValueError(f"Unknown morphology {default_morph!r}; expected one of {', '.join(MORPHOLOGIES)}.")

    expanded: list[dict[str, Any]] = []
    for idx, raw in enumerate(rows):
        norm = _normalize_row(raw, band_list, index=idx)
        row_morph = str(norm.get("morphology", default_morph)).strip().lower()
        if row_morph not in MORPHOLOGIES:
            raise ValueError(f"row[{idx}].morphology={row_morph!r} is invalid; expected one of {', '.join(MORPHOLOGIES)}.")
        rng = random.Random(_row_seed(seed, idx, norm.get("seed")))
        components = _expand_normalized(
            norm,
            ps=ps,
            band_list=band_list,
            rng=rng,
            detail_v=detail_v,
            min_px=min_px,
            cap=cap,
            morph=row_morph,
            dust=dust,
            companions=companions,
            resolved_stars=resolved_stars,
        )
        if len(expanded) + len(components) > max_total_components:
            raise ValueError(f"Scene exceeds {max_total_components} components. Reduce detail or adjust --max-total-components.")
        expanded.extend(components)
    return expanded


def write_scene_csv(
    rows: Sequence[Mapping[str, Any]],
    bands: Sequence[str],
    out: Path | str | TextIO,
) -> int:
    """Write native ``artpop-rust`` ``simulate`` CSV rows. Returns rows written."""
    band_list = _validate_bands(bands)

    def _emit(fh: TextIO) -> int:
        fh.write(",".join([*BASE_COLUMNS, *band_list]) + "\n")
        for r in rows:
            mags = r["apparent_magnitudes"]
            vals = [
                "sersic" if r["half_light_radius_arcsec"] > 0 else "point_source",
                f"{float(r['x_pixel']):.9g}",
                f"{float(r['y_pixel']):.9g}",
                f"{float(r['half_light_radius_arcsec']):.9g}",
                f"{float(r['sersic_index']):.9g}",
                f"{float(r['axis_ratio']):.9g}",
                f"{float(r['position_angle_deg']):.9g}",
                *(f"{float(mags[b]):.12g}" for b in band_list),
            ]
            fh.write(",".join(vals) + "\n")
        return len(rows)

    if isinstance(out, (str, Path)):
        path = Path(out)
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("x", encoding="utf-8", newline="\n") as fh:
            return _emit(fh)
    return _emit(out)


def load_input_catalog(
    payload: Any,
    *,
    bands: Sequence[str] | None = None,
    pixel_scale_arcsec: float | None = None,
) -> tuple[list[dict[str, Any]], list[str], float, dict[str, Any] | None]:
    """Extract ``(rows, ordered_bands, pixel_scale_arcsec, geometry)`` from supported JSON payloads.

    Accepted JSON shapes:
    - a single row dict ``{"type":"sersic","x_pixel": ..., "y_pixel": ..., "apparent_magnitudes": {...}, ...}``,
    - a list of row dicts ``[{...}, ...]``,
    - a ``source.catalog`` / catalog wrapper ``{"sources": [...], "geometry": {...}, "pixel_scale_arcsec": ..., "bands": [...]}``,
    - a full ``simulate`` request ``{"catalog": {"sources": [...], "geometry": {...}}, "telescope": {"filters": [...]}, ...}``.
    """
    geometry: dict[str, Any] | None = None
    inferred_ps: float | None = None
    inferred_bands: list[str] | None = None
    raw_rows: Any

    if isinstance(payload, list):
        raw_rows = payload
    elif isinstance(payload, Mapping):
        if "catalog" in payload and isinstance(payload["catalog"], Mapping):
            src = payload["catalog"]
            if "sources" not in src:
                raise ValueError("Input simulate JSON has no inline catalog.sources.")
            raw_rows = src["sources"]
            if isinstance(src.get("geometry"), Mapping):
                geometry = dict(src["geometry"])
                if "pixel_scale_arcsec" in geometry:
                    inferred_ps = geometry["pixel_scale_arcsec"]
            tel = payload.get("telescope")
            if isinstance(tel, Mapping) and isinstance(tel.get("filters"), list) and tel["filters"]:
                inferred_bands = [str(b) for b in tel["filters"]]
            elif isinstance(payload.get("observations"), list):
                inferred_bands = [str(o["bandpass"]) for o in payload["observations"] if isinstance(o, Mapping) and "bandpass" in o]
        elif "sources" in payload:
            raw_rows = payload["sources"]
            if isinstance(payload.get("geometry"), Mapping):
                geometry = dict(payload["geometry"])
                if "pixel_scale_arcsec" in geometry:
                    inferred_ps = geometry["pixel_scale_arcsec"]
            if "pixel_scale_arcsec" in payload:
                inferred_ps = payload["pixel_scale_arcsec"]
            if isinstance(payload.get("bands"), list):
                inferred_bands = [str(b) for b in payload["bands"]]
        elif "x_pixel" in payload and "y_pixel" in payload and "apparent_magnitudes" in payload:
            raw_rows = [payload]
        else:
            raise ValueError("JSON input must be a row object, list of rows, catalog object with 'sources', or simulate request.")
    else:
        raise ValueError("JSON input must be an object or array.")

    if not isinstance(raw_rows, list) or not raw_rows:
        raise ValueError("Input catalog must contain at least one row.")

    if bands is not None:
        resolved_bands = _validate_bands(bands)
    elif inferred_bands:
        resolved_bands = _validate_bands(inferred_bands)
    else:
        first_mags = raw_rows[0].get("apparent_magnitudes") if isinstance(raw_rows[0], Mapping) else None
        if not isinstance(first_mags, Mapping) or not first_mags:
            raise ValueError("Could not infer bands; pass --bands explicitly (ordered blue to red).")
        resolved_bands = _validate_bands(list(first_mags.keys()))

    ps = pixel_scale_arcsec if pixel_scale_arcsec is not None else inferred_ps
    if ps is None:
        raise ValueError("pixel_scale_arcsec is required (pass --pixel-scale or include geometry.pixel_scale_arcsec in JSON).")
    resolved_ps = _validate_pixel_scale(ps)
    rows = [_normalize_row(r, resolved_bands, index=i) for i, r in enumerate(raw_rows)]
    return rows, resolved_bands, resolved_ps, geometry


def load_csv_catalog(
    path: Path | str,
    *,
    bands: Sequence[str],
    pixel_scale_arcsec: float,
) -> list[dict[str, Any]]:
    """Load an observed CSV catalog (such as ``field_galaxies.py`` output) into row dicts."""
    band_list = _validate_bands(bands)
    _validate_pixel_scale(pixel_scale_arcsec)
    rows: list[dict[str, Any]] = []
    with Path(path).open("r", encoding="utf-8", newline="") as fh:
        raw_lines = [ln for ln in fh if ln.strip()]
    if not raw_lines:
        raise ValueError(f"CSV file {path} is empty.")
    header = raw_lines[0].lstrip()
    if header.startswith("#"):
        header = header.lstrip("#").strip() + "\n"
    lines = [header, *(ln for ln in raw_lines[1:] if not ln.lstrip().startswith("#"))]
    if len(lines) < 2:
        raise ValueError(f"CSV file {path} contains no data rows.")
    reader = csv.DictReader(lines)
    if reader.fieldnames is None:
        raise ValueError(f"CSV file {path} has no header row.")
    fields = {f.strip() for f in reader.fieldnames if f}
    if "" in fields or len(fields) != len(reader.fieldnames):
        raise ValueError(f"CSV file {path} has duplicate or empty column names.")
    for req in ("type", "x_pixel", "y_pixel", *band_list):
        if req not in fields:
            raise ValueError(f"CSV file {path} is missing required column {req!r}.")
    for idx, rec in enumerate(reader):
        if None in rec or None in rec.values():
            raise ValueError(f"CSV data row {idx + 1} has the wrong number of columns.")
        clean = {k.strip(): v.strip() for k, v in rec.items()}
        row = {
            "type": clean["type"],
            "x_pixel": float(clean["x_pixel"]),
            "y_pixel": float(clean["y_pixel"]),
            "half_light_radius_arcsec": float(clean["half_light_radius_arcsec"]) if clean.get("half_light_radius_arcsec") else 0.0,
            "sersic_index": float(clean["sersic_index"]) if clean.get("sersic_index") else 1.0,
            "axis_ratio": float(clean["axis_ratio"]) if clean.get("axis_ratio") else 1.0,
            "position_angle_deg": float(clean["position_angle_deg"]) if clean.get("position_angle_deg") else 0.0,
            "apparent_magnitudes": {b: float(clean[b]) for b in band_list},
        }
        rows.append(_normalize_row(row, band_list, index=idx))
    if not rows:
        raise ValueError(f"CSV file {path} contains no data rows.")
    return rows


def _parse_band_args(raw_bands: Sequence[str] | None) -> list[str] | None:
    if not raw_bands:
        return None
    out: list[str] = []
    for entry in raw_bands:
        for piece in entry.split(","):
            piece = piece.strip()
            if piece:
                out.append(piece)
    return out or None


def _build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        description=(
            "Expand observed galaxy catalog rows into seeded, flux-conserving multi-component "
            "native artpop-rust simulate CSV rows."
        ),
    )
    src = p.add_mutually_exclusive_group()
    src.add_argument("--input", type=str, help="Input JSON or CSV catalog path, or '-' for JSON stdin.")
    src.add_argument("--json", dest="inline_json", type=str, help="Inline JSON string (row, list of rows, catalog, or simulate request).")
    p.add_argument("--out", type=str, default=None, help="Output CSV path (omit or '-' to write CSV directly to stdout).")
    p.add_argument("--scene", action="store_true",
                   help="With --out and a simulate input, print the full request with the new CSV source.")
    p.add_argument("--pixel-scale", type=float, default=None, help="Pixel scale in arcsec/pixel (overrides JSON geometry).")
    p.add_argument("--bands", action="append", help="Ordered blue-to-red band names (comma-separated or repeated).")
    p.add_argument("--seed", type=int, default=42, help="Master RNG seed (default: 42).")
    p.add_argument("--detail", type=float, default=1.0, help="Component-density multiplier (default: 1.0).")
    p.add_argument("--min-r-eff-px", type=float, default=1.5, help="Pass through sources with r_eff < this many pixels (default: 1.5).")
    p.add_argument("--max-total-components", type=int, default=100_000, help="Reject larger scenes before writing (default: %(default)s).")
    p.add_argument("--max-components", type=int, default=800, help="Upper bound on emitted components per galaxy (default: 800).")
    p.add_argument("--morphology", choices=MORPHOLOGIES, default="auto", help="Default morphology mode (default: auto).")
    p.add_argument("--no-dust", action="store_true", help="Disable patchy dust-lane modulation and reddened filaments.")
    p.add_argument("--no-companions", action="store_true", help="Disable irregular dwarf companions.")
    p.add_argument("--no-resolved-stars", action="store_true", help="Disable unresolved OB stars and compact halo clusters.")
    p.add_argument("--width", type=int, default=None, help="Optional image width for emitted source.catalog JSON descriptor.")
    p.add_argument("--height", type=int, default=None, help="Optional image height for emitted source.catalog JSON descriptor.")
    return p


def main(argv: Sequence[str] | None = None) -> int:
    parser = _build_parser()
    args = parser.parse_args(argv)
    cli_bands = _parse_band_args(args.bands)
    if args.scene and args.out in (None, "-"):
        parser.error("--scene requires a new CSV file specified by --out")
    payload = None

    try:
        geometry: dict[str, Any] | None = None
        if args.inline_json is not None:
            payload = json.loads(args.inline_json)
            rows, bands, ps, geometry = load_input_catalog(payload, bands=cli_bands, pixel_scale_arcsec=args.pixel_scale)
        elif args.input is not None:
            if args.input == "-":
                payload = json.loads(sys.stdin.read())
                rows, bands, ps, geometry = load_input_catalog(payload, bands=cli_bands, pixel_scale_arcsec=args.pixel_scale)
            elif Path(args.input).suffix.lower() == ".csv":
                if not cli_bands:
                    raise ValueError("--bands (ordered blue to red) is required when reading a CSV catalog.")
                if args.pixel_scale is None:
                    raise ValueError("--pixel-scale is required when reading a CSV catalog.")
                bands = _validate_bands(cli_bands)
                ps = _validate_pixel_scale(args.pixel_scale)
                rows = load_csv_catalog(args.input, bands=bands, pixel_scale_arcsec=ps)
            else:
                payload = json.loads(Path(args.input).read_text(encoding="utf-8"))
                rows, bands, ps, geometry = load_input_catalog(payload, bands=cli_bands, pixel_scale_arcsec=args.pixel_scale)
        elif not sys.stdin.isatty():
            payload = json.loads(sys.stdin.read())
            rows, bands, ps, geometry = load_input_catalog(payload, bands=cli_bands, pixel_scale_arcsec=args.pixel_scale)
        else:
            parser.error("provide --input PATH, --json STRING, or pipe JSON on stdin")

        source = payload.get("catalog") if isinstance(payload, dict) else None
        catalog = source if isinstance(source, dict) else payload
        geometry = dict(geometry or {}, pixel_scale_arcsec=ps)
        if args.width is not None or args.height is not None:
            if args.width is None or args.height is None or args.width <= 0 or args.height <= 0:
                raise ValueError("--width and --height must both be positive integers.")
            geometry.update(width=args.width, height=args.height)
        has_frame = "width" in geometry and "height" in geometry
        if args.scene and (not isinstance(source, dict) or not has_frame):
            raise ValueError("--scene requires a simulate request with inline catalog.sources and image dimensions.")

        expanded = expand_catalog(
            rows,
            pixel_scale_arcsec=ps,
            bands=bands,
            seed=args.seed,
            detail=args.detail,
            min_r_eff_px=args.min_r_eff_px,
            max_components_per_galaxy=args.max_components,
            max_total_components=args.max_total_components,
            morphology=args.morphology,
            dust=not args.no_dust,
            companions=not args.no_companions,
            resolved_stars=not args.no_resolved_stars,
        )

        if args.out is None or args.out == "-":
            n_out = write_scene_csv(expanded, bands, sys.stdout)
            print(
                f"Expanded {len(rows)} objects into {n_out} catalog rows "
                f"(seed {args.seed}, {ps:g}\"/px, bands {','.join(bands)})",
                file=sys.stderr,
            )
        else:
            out_path = Path(args.out)
            n_out = write_scene_csv(expanded, bands, out_path)
            print(
                f"Wrote {n_out} catalog rows from {len(rows)} objects to {out_path} "
                f"(seed {args.seed}, {ps:g}\"/px, bands {','.join(bands)})",
                file=sys.stderr,
            )
            csv_spec = {
                "path": str(out_path.resolve()),
                "magnitude_columns": {b: b for b in bands},
            }
            if has_frame:
                request = {"geometry": geometry, "csv": csv_spec}
                if isinstance(catalog, dict):
                    for key in ("magnitude_system", "outside"):
                        if key in catalog:
                            request[key] = catalog[key]
                if args.scene:
                    descriptor = {**payload, "catalog": request}
                else:
                    descriptor = {"schema_version": "1", **request}
            else:
                descriptor = {
                    "csv": csv_spec,
                    "pixel_scale_arcsec": ps,
                    "bands": bands,
                    "input_rows": len(rows),
                    "output_rows": n_out,
                }
            print(json.dumps(descriptor, indent=2))
    except (ValueError, OSError, csv.Error, OverflowError) as exc:
        parser.error(str(exc))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
