---
name: astro-scene-modeling
description: Model realistic star clusters, galaxies, and starfields in artpop-rust.
---

# Realistic Astronomical Scene Modeling with `artpop-rust`

Use this skill when building physically faithful sky scenes (star clusters, nearby galaxies, survey fields) rather than toy single-component mock cutouts.

## Choose a level of detail

Start with `simulate.run` for a stellar population or `simulate.scene` for a catalog of positions, observed magnitudes and angular sizes. In either request the target, optional field, telescope and display have separate controls.

- For quick AB context, add `"field":{"preset":"deep","seed":14}` for background galaxies or `"field":{"preset":"galactic","dust_av":0.4,"seed":14}` for a dense stellar field. Tune `stars_per_arcmin2`, `galaxies_per_arcmin2` and bright/faint AB limits `star_mag_range` and `galaxy_mag_range` at 750 nm. Use the same field seed to change only the exposure noise on an otherwise fixed catalog. Report generated populations as illustrative.
- For observed neighbors, add `"field":{"csv":{"path":"sky.csv","magnitude_columns":{"g":"g","i":"i"}}}` directly to the target request. Include x, y and optional Sérsic columns. Use the actual sightline when testing number counts or completeness. Additional `dust_av` affects all sources before convolution and leaves the sky background alone.
- For an optically matched image, compare stellar cores at a common angular scale. `telescope.target_fwhm_arcsec` accepts a number or a map per filter. To derive the added blur from a calibrated image, run the command below on stars separate from the test region. Merge the printed fragment into `telescope` and set the exposure. Specify `--output-scale` in arcsec/pixel for a resampled grid. Inspect the core widths and wings on held-out stars. A median fit cannot recover field variation.
- For the small empirical Hubble stamps, extension adds only a halo. For longer modeled Roman and Webb diffraction rays, use `telescope.variant: "extended"` and optionally `extended_size_pixels` (odd, up to 2047, before rotation). The outer wings are extrapolated. Use the native references without matching for the original PSF.

```bash
uv run .agents/skills/astro-scene-modeling/scripts/match_psf.py \
  --instrument HST_ACS_WFC --scale 0.05 --band F606W=blue.fits --band F814W=red.fits
```

## 1. Globular Clusters (e.g. M13 / NGC 6205)

- **Light budget**. For a physical cluster start with `simulate.run` and MIST. Specify present-day mass, age, metallicity, distance and foreground extinction. Keep giants in the sampled population. Set `source.smooth_light: true` and a faint `population.mag_limit` so unresolved stars contribute to the surface brightness. Check convergence with a fainter limit.
- **Crowding**. Inspect `stages.observations[].summary.field_flux_fraction_before_dust` when adding neighbors. `FIELD_DOMINATES` flags bands above 80% field light. Check the brightest field stars, the cluster's total luminosity and its physical scale before stretching the PNG. For an observed comparison, use the same angular aperture and count-rate units, account for masked pixels and compare surface brightness with a common display stretch.

- **Radial profile:** Use native **`spatial_model: {"kind": "king"}`** rather than Plummer when matching real cluster surface brightness from core to tidal radius:
  ```json
  {
    "kind": "king",
    "core_radius": { "value": 0.56, "unit": "arcmin" },
    "concentration": 1.53,
    "ellipticity": 0.07,
    "theta": { "value": 115, "unit": "deg" }
  }
  ```
  Empirical King (1962) `r_c = 0.56′, c = 1.53` gives `r_h ≈ 1.71′` and `r_t ≈ 19′` (matching Harris/Baumgardt M13).
- **Horizontal-branch caveat in MIST v1.2:** Standard solar-scaled MIST v1.2 `[Fe/H] = -1.5, 12.6 Gyr` produces a cool red `CHeB` (`Teff ≈ 4000–6000 K`). For blue-HB globular clusters like M13, replace the `CHeB` (`605 < EEP < 707`) magnitudes in the imported isochrone CSV with hot EHB stars (`Teff ≈ 8,500–22,000 K`, integrated through the observatory filter curves) so the core glows blue-white while RGB giants pop warm amber-orange.
- **Mass & integrated magnitude check:** Always run `population.photometry` and verify integrated `M_V` / `M_F062` against literature (e.g. `5 × 10⁵ M☉` Kroupa with remnants gives `M_F062 ≈ -8.60`, matching M13's `M_V = -8.55`).

## 2. Galaxies, Spirals, SBF & Multi-Object Deep Fields

- **Multi-component galaxies:** Compose an older redder Sérsic bulge (`n ≈ 2–3`, small `r_eff`) with a younger bluer inclined spiral or exponential disk using `source.build` (accepts inline `population`!) + `source.compose`.
- **Massive galaxies (`M* > 2×10⁶ M☉`) & semi-resolved SBF texture:** Always set `population.mag_limit` with `source.smooth_light: true` across `sersic`, `plummer`, `king`, `disk`, `spiral`, `uniform`, and `grid` models. Pre-flight massive populations with `population.sample-fraction` (pass full `normalization` + `mag_limit` to inspect `expected_draws` and `exceeds_max_stars`) and set `"sampling": {"mode": "bright_intervals"}` when `mag_limit` lies below the RGB tip on giant galaxies (`>= 10^{10} M☉`) to eliminate ~89–95% wasted faint evolved draws (HB/RC, lower AGB, and post-AGB/WD)! For distant smooth-only background galaxies, use `"resolved": false` with `"normalization": {"kind": "total_mag", "band": "LSST_r", "value": 22.3}` (zero `ALL_UNRESOLVED` warnings, no manual mass calibration). On smooth giant ellipticals, prefer `n ≈ 2.4–3.2` to avoid artificial 1-pixel central spikes, and model globular clusters as compact `plummer` clusters (`6–7 pc`) or bimodal warm/cream-gold halos rather than harsh `m < 20` point stars.
- **Edge-on / inclined thick-disk galaxies & compact sub-frame grids:** Use the native 3D projected **`spatial_model: {"kind": "disk", "scale_radius": ..., "scale_height": ..., "inclination_deg": 88.0, "vertical_profile": "sech2", "theta": ...}`** instead of an elliptical Sérsic `n = 1` (which fails to produce constant-height boxy/disky vertical profiles away from the center). When building custom weight maps (e.g. an edge-on dust lane split into visible + behind-the-lane `A_V` tiers, or sheared M51-style spiral dust tiers), **grids can be compact sub-frame cutouts** (e.g. `256×128`, well under `max_inline_values = 100,000` so no full-frame 52 MB FITS round trip is needed!) placed anywhere on the canvas via `offset_pixels` (relative to `((W-1)/2, (H-1)/2)` with `+x` right, `+y` up). Always validate custom morphology/profiles on a small test frame (`256–512 px`) and inspect linear minor-axis slices before rebuilding a full multi-megapixel scene.
- **Spiral arms, dust lanes & OB star-forming knots:** Use native `spatial_model: {"kind": "spiral"}` (`scale_radius`, `arms`, `pitch_deg`, `arm_contrast: 0.78–0.86`, `arm_start_radius: 0.4–0.6` to avoid a central pinwheel swirl, `flocculence: 0.25–0.5` for feathery spurs/branches, `clumpiness: 0.65–0.85`, `ellipticity`, `theta`, `inner_taper: 0.14–0.18`) for quick spirals. For hero Hubble-grade spirals (e.g. M51/Whirlpool, M83, M101) with realistic dark dust lanes, feathery cross-arm spurs, and tidal bridges, build compact custom sheared-spiral weight maps + a physical dust optical-depth map `A_V(x, y)` (shock lanes hugging the **concave/inner** arm edges + feathery spurs + optional dust veil across a companion), partition each stellar component (`bulge`, `old_disk`, composite `arms` at `log_age ≈ 8.85`, `companion`) across 5–6 discrete Cardelli `A_V` tiers via per-band `extinction_mag` (`0.1–5.6 mag`, using the ratios below; keep ~`10–14%` of stars unextincted in front of the midplane dust so thick dust lanes render dark chocolate-umber rather than glowing orange), and import each tier via `spatial.grid-build` + `SpatialModelSpec::Grid` (`smooth_light: true`, positioned via `offset_pixels`). Sprinkle tiny multi-subknot OB associations (`log_age ≈ 7.0–7.2`, unobscured blue + subtly reddened `A_V ≈ 1.1` rose-peach HII knots, `mag_limit` deep enough to resolve supergiants) along the arm crests — avoid giant isolated Gaussian polka-dots.
- **Observed colors and redshift**. A MIST population at a larger distance still uses its rest-frame colors. `resolved: false` changes sampling. It does not apply a K-correction. For distant galaxies supply observed total apparent magnitudes to `source.catalog` or `simulate.scene`. Include distance, extinction and redshift once in the photometry. Use the angular diameter distance for sizes. Preserve the physical colors and apply any white balance at display time.
- **Catalog layout**. Use `artpop-rust example simulate.scene` for a runnable example with two co-centered components and foreground stars. Give every row the same bands. Use `r_eff_arcsec` for the semi-major half-light radius, `n` for the Sérsic index, `q` for minor/major (0.05 to 1) and `theta_deg` for angle from +x. Omit the radius or use zero for a point. For survey tables use `csv: {"path":"field.csv","magnitude_columns":{"LSST_g":"g","LSST_i":"i"}}` in place of `rows` with numeric `x,y,g,i` columns plus optional shape columns.
- **Large and clipped profiles**. Smooth-only Sérsic models need no sampling grid. Allow off-frame centers with `outside: "retain_marked"` to keep wings in the footprint. For discrete stars check `2 * ceil(r_eff_pixels * num_effective_radii) + 1` against the square root of the grid pixel limit. Reducing the number of sampled radii truncates the discrete profile. Report that choice.
- **Open-sky angular scaling (anti-flooding rule):** Compute `r_eff_px = (r_eff_kpc / D_Mpc) * 206.265 / pixscale` before composing multi-galaxy scenes and keep **65–85% open sky** between objects (`r_eff ≈ 10–50 px` for hero galaxies, `1.5–12 px` for field/high-\(z\) galaxies). If giant halos flood the entire canvas, `auto_sky` / `sky_sigmas` measure macro halo gradients instead of pixel-to-pixel noise and crush authentic sky grain to `< 1 DN`. Use `n ≈ 3.0–3.5` on giant ellipticals in wide groups so their cores glow luminously (`p99.9 ≈ 240–250 DN`) against extended halos just like real Legacy DR10 / Hubble imaging.

### Add structure to observed galaxies

Start with the default detail and 800-component limit. Increase them for well-resolved individual galaxies. The high-detail example below can create thousands of rows for one galaxy and megabytes of stored metadata. Keep large fields at lower detail or use one Sérsic row per galaxy.

The optional Python 3.11 helper reads an observed catalog or one galaxy. It splits each resolved galaxy into a seeded set of compact components with color gradients, asymmetric arms and knots. The sum of their integrated fluxes equals the input flux in each band to numerical precision. A finite image can still clip outer light. Supply bands in blue-to-red order. Point sources and small unresolved objects pass through. The shapes, colors, companions and reddened features are illustrative, with no physical dust transfer or fitted recovery of the input half-light radius.

```bash
python3 .agents/skills/astro-scene-modeling/scripts/galaxy_structure.py \
  --json '{"x":512,"y":454,"r_eff_arcsec":6.3,"q":0.74,"n":1,"theta_deg":29,"mags":{"F438W":14.5,"F555W":14.0,"F814W":13.5}}' \
  --width 1024 --height 896 --pixel-scale 0.04 --bands F438W,F555W,F814W \
  --morphology spiral --detail 6 --max-components 7500 --seed 42 --out spiral.csv > spiral.json
SOURCE=$(artpop-rust source catalog --input spiral.json --get /result/source_artifact_id)
artpop-rust simulate scene --set "source=$SOURCE" --set execution.seed=42 \
  --set 'telescope={"instrument":"HST_WFC3_UVIS","filters":["F438W","F555W","F814W"],"exposure_s":1800}' \
  --set 'outputs={"directory":"./output","retain":[],"rgb":{"preset":"balanced"}}'
```

For a full `simulate.scene` request with inline rows, add `--scene` to keep the observing setup, field, outputs and noise seed. The following example assumes the original image uses 0.168 arcsec per pixel. Match the original scale and supply a new CSV filename. The helper refuses to overwrite it.

```bash
python3 .agents/skills/astro-scene-modeling/scripts/galaxy_structure.py \
  --input scene.json --pixel-scale 0.168 --bands g,r,i --seed 42 --scene --out structured.csv > structured.json
artpop-rust simulate scene --input structured.json
```

For a numeric CSV, pass `--input sky.csv` with magnitude columns matching `--bands`. Keep the default automatic morphology and detail for bulk catalogs. Lower `--max-components` or raise `--min-r-eff-px` to reduce rendering cost. Keep the seed with the original catalog.

### Optional redshifted field generator

Run this from the initialized workspace. The first `uv run` installs Python dependencies in an isolated environment. The script writes a new numeric catalog and prints the matching `source.catalog` request. The example uses the same three LSST bands as `simulate.scene`.

```bash
uv run .agents/skills/astro-scene-modeling/scripts/field_galaxies.py \
  --out field.csv --width 1024 --height 768 --pixel-scale 0.2 --limit 26 --seed 42 > field.json
FIELD=$(artpop-rust source catalog --input field.json --get /result/source_artifact_id)
artpop-rust example simulate.scene > scene.json
artpop-rust simulate scene --input scene.json --override "source=$FIELD" --format text
```

Pass `--band LSST_i=lsst2023-i` and repeat for each desired band, or supply a two-column `wave,trans` CSV with wavelengths in microns, increasing wavelengths and zero response at both ends. For other filters also update the instrument, sky and observation list. The first band sets the observed AB magnitude cut. Keep the seed and the numeric CSV with the simulation. To include a resolved target, copy the returned `csv` block into `field.csv` in a `simulate.run` request with matching geometry.

The helper uses the evolving luminosity functions and SED mixtures in the [SkyPy photometry example](https://skypy.readthedocs.io/en/stable/examples/galaxies/plot_photometry.html). It redshifts kcorrect templates through the selected filters and uses Planck18 distances. Sizes use illustrative mass and redshift trends from [van der Wel et al. (2014)](https://arxiv.org/abs/1404.2844) with approximate scatter and Sérsic shapes. The default range is `0.02 < z < 2`. The preselection at `M_B + distance modulus < limit + 3` can miss very red objects. Positions are independent and uniform. The field omits lensing, clustering, IGM absorption and foreground stars. Use a survey or light-cone catalog for calibrated number counts or completeness studies.

## 3. Open Clusters, Foreground Milky Way Stars & Bright-Star Spikes

- **Galactic-plane background for open clusters:** Real open clusters (Pleiades, Jewel Box, Double Cluster) sit inside the Milky Way disk, not empty intergalactic space. Compose a uniform field-star population (`5,000–12,000` mixed old/intermediate F/G/K/M stars via `spatial_model: {"kind": "uniform"}`) behind the young blue cluster so it emerges naturally from the Galactic plane.
- **Bright foreground stars:** Inject individual prominent foreground stars via `source.build` with `inline_stars` (no CSV file needed). Avoid blinding `m < 19` foreground stars inside low-surface-brightness galaxy frames (they compress the diffuse stretch). If a bright star (`m < 9`) needs diffraction spikes extending arcminutes beyond the standard PSF stamp, observe it separately with `observe.ideal` using an extended spider-spike PSF and add it into the calibrated frame with `image.combine`.
- **Field stars:** At mid-to-high Galactic latitudes (`|b| ≈ 40°`), space-based `0.3–0.4 deg²` fields contain ~`10,000–20,000` stars down to `m_AB ≈ 26.5` (dominated by warm K/M dwarfs + solar F/G turnoff stars + ~5–10% blue halo stars).

## 4. Quantitative Parity & Noise Realism Checklist

Before tuning colors, verify the linear science FITS planes and `observe.artificial` depth:
1. **Realistic exposure & true empty-sky noise (`σ`):** Avoid absurdly long exposures on bright nearby groups (e.g. `10,000 s` on Rubin `6.4 m` pushes galaxy-to-sky contrast so high that sky grain vanishes); use realistic visit/coadd depths (`60–300 s` Rubin for bright galaxy groups, `900–2400 s` HST ACS/WFC for deep fields). Confirm `sky_levels ≈ 0` and verify pixel-to-pixel empty-sky `σ` far from sources (`observation.inspect` with `statistics: true` or cutout) matches the target survey depth within ~5–10% (not inflated by halo gradients).
2. **PSF FWHM per band:** Confirm transformed PSFs match the real coadd FWHMs (`psf.transform` reports `measured_fwhm_pixels`).
3. **Boundary mode:** Always use `boundary: "fill"` for scenes with bright stars or galaxies near edges so PSF wings and diffraction spikes never wrap around.
