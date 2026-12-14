---
name: simulate-astro-object
description: Simulate stellar populations and astronomical scenes (star clusters, galaxies, starfields) with artpop-rust and render a shareable PNG (with optional FITS).
---

# Simulating Stellar Populations & Astronomical Scenes with `artpop-rust`

Use this skill as the **primary end-to-end playbook** whenever a user asks to simulate an astronomical object (e.g. M13, 47 Tuc, Omega Centauri, Double Cluster, M51, M83, a dwarf galaxy, an ultra-diffuse galaxy, a deep survey field) with `artpop-rust`.

## 1. Scope Check First

`artpop-rust` simulates **resolved and unresolved stellar populations** and realistic mock telescope images:
- **In scope:** globular clusters, open/young star clusters, dwarf spheroidals, ultra-faint dwarfs, ultra-diffuse galaxies, giant ellipticals (with GC halos), spiral/disk+bulge galaxies, interacting galaxies, Milky Way starfields, and deep multi-galaxy survey fields.
- **Out of scope:** Solar System planets, emission nebulae/HII gas physics, radiative-transfer dust lanes, or black-hole accretion disks. If asked for one of these, explain concisely what `artpop-rust` models and offer the closest physically faithful stellar scene (e.g. the young Trapezium star cluster for the Orion Nebula, or a nuclear star cluster for a galactic center).

## 2. Workspace & Zero-Restart Execution

- **Default to a project-level workspace** (e.g. `./artpop-rust-simulation`) unless you are already inside an initialized `artpop-rust` simulation project, the user explicitly specified another output path / asked not to create a workspace directory (and no bundled helper scripts are needed), or the user requested global skills:
  ```bash
  artpop-rust init ./artpop-rust-simulation
  ```
  (Pass `--global` only if the user explicitly asks for global skills.)
- **Run immediately via the CLI in the current session — do NOT ask the user to restart their agent** to load MCP or newly installed skills. Every operation works identically via `artpop-rust <domain> <action> --input req.json`.
- **No global install required:** Every command in this skill works identically whether invoked as `artpop-rust` (installed) or `uvx artpop-rust` (zero-install).

## 3. Observatory & MIST v2.5 Isochrone Selection

1. **Check already-installed data first:**
   ```bash
   artpop-rust data list --format text
   ```
   Reuse any registered grid that fits the requested telescope/bands.
2. **Use MIST v2.5 by default (`version: "2.5"`):**
   - MIST **v2.5** is the engine default (25 photometric systems, native AB **Roman** `F062..F213`, and self-consistent α-enhanced models `alpha_enhancement: -0.2..+0.6` — e.g. `+0.4` for ancient globular clusters & dwarfs, `0.0` for solar-scaled populations).
   - **Recommended fetch slice:** always pass `--set rotation=0.4 --set 'alpha_enhancements=[0.0,0.4]'` (hero telescopes `LSST`, `Roman`, `HST_ACS_WFC`, `JWST`, `HSC`, and `UBVRIplus` download per-composition `.zst` files in parallel from the fast GitHub Releases mirror in seconds instead of extracting a 1–2.6 GB `.txz`; pass `--set 'feh_values=[-1.5]'` to pull only the 1–2 `[Fe/H]` points you need, and additional slices merge cleanly).
   - Other MIST v2.5 photometric systems or `rotation=0.0` / `[a/Fe] = -0.2, +0.2, +0.6` automatically fall back to streaming from `mist.science` (~0.8–2.6 GB `.txz`; give fallback fetches a generous ~3–5 min shell timeout). `data.fetch` is idempotent and recovers automatically from stale locks; if a fetch fails with a DNS/network error inside a sandboxed shell, retry with network access enabled.
   - *(Low-bandwidth / ArtPop 0.1.2 parity fallback only: pass `--set version=1.2` with legacy system names like `WFIRST` or `HST_ACSWF` for ~85 MB solar-scaled grids.)*
   ```bash
   # MIST v2.5 Rubin/LSST optical grid (cached once)
   artpop-rust data fetch --set photometric_system=LSST --set rotation=0.4 --set 'alpha_enhancements=[0.0,0.4]'

   # MIST v2.5 native Roman WFI grid (all 8 bands F062..F213, cached once)
   artpop-rust data fetch --set photometric_system=Roman --set rotation=0.4 --set 'alpha_enhancements=[0.0,0.4]'
   ```
3. **Pass MIST isochrones inline** inside `population.isochrone` (no separate `isochrone.mist` step needed):
   ```json
   "isochrone": {
     "kind": "mist",
     "version": "2.5",
     "rotation": 0.4,
     "alpha_enhancement": 0.4,
     "log_age_yr": 10.1,
     "feh": -1.5,
     "photometric_systems": ["Roman"],
     "magnitude_system": "AB"
   }
   ```
   *(Short Roman filter names `F062`/`F106`/`F184` and JWST NIRCam names `F090W`/`F150W`/`F200W` resolve transparently to MIST v2.5 `Roman_F*` / `NIRCAM_F*`. When calling `isochrone.mist` or `population.build` directly on `JWST` or `UBVRIplus` in AB mags, pass `"filters": ["F090W", "F150W", "F200W"]` so unused columns without AB zero points are skipped — `simulate.run` does this automatically. Note that `EEP_MISALIGNED` or `EXTRAPOLATED_TAIL` warnings are expected and harmless when interpolating off-grid `[Fe/H]` or `[a/Fe]` values.)*

### Start with a telescope preset

Run `artpop-rust telescope list --format text` offline to inspect filters, detectors and PSF coverage. For `simulate.run` and `simulate.scene` set the top-level `telescope` and `execution.seed` alongside the population or catalog, geometry and outputs. For example, use this with a source whose AB columns are LSST_g, LSST_r and LSST_i.

```json
{"telescope":{"instrument":"Rubin_LSST","filters":["LSST_g","LSST_r","LSST_i"],"exposure_s":900},"execution":{"seed":42}}
```

- The preset supplies calibration, PSFs, sky, read noise, artificial rendering and a zero-padded boundary. Omit `source.geometry.pixel_scale_arcsec` for the finest selected native scale. Short names resolve within the chosen camera. Use exact names for ambiguous source columns. Match the exposure, sky and noise to the observation.
- `Rubin_LSST` and `Subaru_HSC` use per-band Moffat seeing offline. Override `seeing_fwhm_arcsec` to match the field. Rubin includes modeled four-arm diffraction. Use `spike_rotations_deg` for an equal-weight stack of known angles, or `diffraction_spikes: false` for circular seeing alone. HSC stays circular.
- `Roman_WFI`, `JWST_NIRCam`, `HST_ACS_WFC`, `HST_WFC3_UVIS` and `HST_WFC3_IR` fetch verified kernels on first use. For ACS use F606W and F814W. A null `psf_kind` requires a PSF override. For HST, select the actual camera. Its empirical kernels already include detector sampling.
- For different exposures, supply top-level `observations` and omit `telescope.filters`. For manual calibration, omit `telescope` and use `instrument` with a shared `psf` like `{"kind":"reference","instrument":"JWST_NIRCam"}`. The filter follows each band.
- Keep `result.stages.telescope` and `result.stages.reference_psfs` for provenance. Use `telescope.fetch` with `psfs: "both"` before offline rotation or rescaling. Inspect the brightest stars for visible kernel edges before choosing `variant: "extended"` on a space reference.

### Manual observatory parameters

*Values below are illustrative starting points for realistic mock imaging. For quantitative SNR predictions (especially across strongly wavelength-dependent NIR bands), prefer `"kind": "instrumental"` with published per-band AB zero points or `filter_curves` with `transmission_kind: "effective_area_m2"`.*

| Observatory | MIST v2.5 System | 3-Band RGB (`B, G, R`) | Aperture | Illustrative `efficiency`* | Pixel Scale | Read Noise | Illustrative PSF FWHM (`B / G / R`) | Sky SB (`B / G / R`, mag/arcsec²) | Good Exp (s) |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | --- | ---: |
| **Rubin / LSST** *(best optical default)* | `LSST` | `LSST_g`, `LSST_r`, `LSST_i` | `6.4 m` | `0.55` *(g/r/i ≈ 0.51–0.65)* | `0.20″` | `5.0 e-` | `0.77″ / 0.73″ / 0.71″` Moffat *(SMTN-002)* | `22.2 / 21.2 / 20.4` | `900–1800` *(LSB/UDG)*; `120–300` *(bright groups)* |
| **Roman WFI** *(wide space NIR/opt)* | `Roman` | `F062`, `F106`, `F184` | `2.36 m` | *exact AB ZPs** | `0.11″` | `5.6 e-` | `0.058″ / 0.087″ / 0.146″` optical** | `22.8 / 22.5 / 22.2` | `600–2400` |
| **JWST NIRCam** *(deep space IR)* | `JWST` | `F090W`, `F150W`, `F200W` | `6.5 m` | *prefer AB ZPs* *(~0.35–0.50)* | `0.031″` | `6.0 e-` | `0.033″ / 0.050″ / 0.066″` *(STScI)* | `23.5 / 23.8 / 24.0` | `600–1800` |
| **Hubble ACS/WFC** *(sharp optical)* | `HST_ACS_WFC` | `ACS_WFC_F475W`, `ACS_WFC_F606W`, `ACS_WFC_F814W` | `2.4 m` | `0.40` | `0.05″` | `4.0 e-` | `0.10″` *(sharp ACS, STScI IHB)* | `22.5 / 22.2 / 22.0` | `900–2400` |
| **Subaru HSC** *(deep ground opt)* | `HSC` | `hsc_g`, `hsc_r`, `hsc_i` | `8.2 m` | `0.45` | `0.168″` | `4.5 e-` | `0.75″ / 0.70″ / 0.60″` Moffat *(HSC SSP)* | `22.1 / 21.1 / 20.3` | `900–1800` |

*\***Throughput (`efficiency`) & filter-curve semantics:** `instrument.kind: "physical"`, `"bandpasses"`, and dimensionless-throughput `"filter_curves"` (whose equivalent width `dlam = ∫T dλ / max(T)` divides out peak transmission) default `efficiency` to `1.0` (ideal 100% throughput) for ArtPop 0.1.2 parity and emit a `DEFAULT_IDEAL_EFFICIENCY` warning when omitted. Set `instrument.efficiency` explicitly (or pass `1.0` if ideal throughput is intended) or use `kind: "instrumental"` with published per-band AB zero points. By contrast, `effective_area_m2` `filter_curves` already integrate aperture area and end-to-end throughput into exact AB zero points, so `efficiency: 1.0` is physically exact (and any other positive value applies an optional multiplicative flux-scaling correction without triggering `EFFICIENCY_ABOVE_UNITY`).*

*\*\*For Roman WFI, use `"kind": "instrumental"` with exact AB zero points (avoid `"kind": "physical"` with a single scalar efficiency). Native optical FWHMs are `0.058″ / 0.087″ / 0.146″` (STScI); the bundled `observatory-roman-wfi` drizzled coadd reference (`WFI02`) uses dataset-specific coadd widths `0.26″ / 0.23″ / 0.19″`:*
```json
"instrument": {
  "kind": "instrumental",
  "zero_points": { "F062": 26.607, "F106": 26.352, "F184": 25.913 },
  "read_noise_electrons": 5.6
}
```
*Run `artpop-rust skill observatory-roman-wfi` for official NASA GSFC PSFs (12-spoke diffraction spikes), effective-area curves, and the full 8-band reference table (`observatory-roman-wfi/reference/roman_wfi_parameters.json` when installed).*

## 4. Object-to-Parameters Recipes & Framing Math

1. **Frame the object deliberately (never a tiny dot, never clipped):**
   - Angular scale: \(r'' = 206265 \times (r / d)\).
   - Pick canvas size (`800`–`1200 px`) with **`width` and `height` `<= max_size`** (e.g. `1000` or `1200` with `max_size: 1200` — avoid `1201` with `max_size: 1200`, which triggers `block_factor: 2` integer binning and silently halves the PNG to `601×601`) so the primary object spans **40–65% of the frame**:
     - **Sérsic galaxies:** `width ≈ 6–10 × r_eff_px`.
     - **King globular clusters:** compute `r_c_px = 206265 * (r_c / d) / pixel_scale_arcsec` (tidal radius is \(r_t = 10^c \times r_c\), e.g. `31.6 × r_c` for `c = 1.5`). On a `1000–1200 px` canvas, target **`r_c_px ≈ 75–110 px`** (e.g. `r_c = 0.6 pc, c = 1.5, d = 12–16 kpc` at Roman `0.11″/px`) for an **inner-to-mid-halo hero view with clear edge fall-off**, **`r_c_px ≈ 120–160 px`** (`d ≈ 6–8 kpc`) for a **crowded core zoom**, or **`width ≥ 2 × 10^c × r_c_px`** (e.g. `d ≈ 60 kpc` at `0.11″/px`, or wider pixel scale `~0.44″/px` at `15 kpc`) if you want the **entire tidal halo** inside the frame. *(Note: `STARS_OUTSIDE_FRAME` is expected and harmless when a cluster's outer tidal halo extends past the frame.)*
2. **Massive-object & background-galaxy rules (`M* > 2×10⁶ M☉`):**
   - Always set `population.mag_limit` with `source.smooth_light: true` across `sersic`, `plummer`, `king`, `disk`, `spiral`, `uniform`, and `grid` models so unresolved faint stars render smoothly without hitting `max_stars`.
   - **Pre-flight massive populations before building:** Pass your full `population.build` spec (including `normalization` and `mag_limit`) to `population.sample-fraction` or `system.estimate` to check `expected_draws`, `expected_kept_stars`, and `exceeds_max_stars`. For giant galaxies (`M* >= 10^{10} M☉` with `mag_limit` 1–2 mag below the RGB tip), standard ArtPop sampling (`mode: "artpop_012"`) wastes ~89–95% of draws on faint evolved tracks (HB/RC, lower AGB, and post-AGB/WD) and can hit the `5×10^7` `max_stars` cap; set **`"sampling": {"mode": "bright_intervals"}`** to draw strictly from the bright initial-mass intervals (10–20× fewer draws, exact complementary unresolved light!) — or split mass into sub-components if even kept stars exceed `max_stars`.
   - **Smooth-only stellar populations**. Pass `"resolved": false` and omit `mag_limit` for integrated light with rest-frame MIST colors. For observed colors use `source.catalog` with per-band apparent magnitudes instead. Distance alone supplies no K-correction.
   - **Distance scaling:** For nearby resolved objects (`d < 5 Mpc`), choose `mag_limit` so ~`2×10⁵`–`2×10⁶` stars are sampled discretely. Above `~10 Mpc` (e.g., Virgo/UDGs/distant spirals), the image is naturally smooth-light dominated: set `mag_limit` ~`1–2 mag` fainter than the RGB tip (`DM - 3.5` to `DM - 2.0`) with `sampling.mode: "bright_intervals"` to capture resolved bright giants & SBF texture cleanly.
3. **Archetype starting recipes:**
   - **Globular cluster (M13, 47 Tuc, Omega Cen):** `log_age_yr: 10.1`, `feh: -1.5` (`-0.72` for 47 Tuc), `current_mass: 3e5–1.5e6 Msun`, `d: 4.5–10 kpc`, `spatial_model: {"kind": "king", "core_radius": ..., "concentration": 1.5}`, `preset: "cluster"`. Add 20–45 foreground stars via `source.inline_stars`.
   - **Open / young star cluster (Pleiades, Double Cluster, R136):** `log_age_yr: 7.2–8.1`, `feh: 0.0`, `count: 3000–15000`, `d: 0.5–3 kpc`, `spatial_model: {"kind": "plummer", ...}`, `preset: "cluster"`. Compose a uniform Milky Way Galactic-plane field-star population (`5,000–12,000` mixed old/intermediate F/G/K/M stars via `spatial_model: {"kind": "uniform"}`) behind the cluster so it sits in a realistic Galactic disk rather than empty void. For binary clusters (h & χ Persei), build two offset Plummer sources + uniform field and combine via `source.compose`.
   - **Dwarf spheroidal / ultra-faint dwarf (Sculptor, Draco, Fornax):** `log_age_yr: 10.05`, `feh: -1.8`, `current_mass: 1e5–1e7 Msun`, `d: 0.1–3 Mpc`, `sersic` (`n: 0.7–1.0`, `r_eff: 150–500 pc`, `ellipticity: 0.25–0.4`), `preset: "galaxy"`.
   - **Ultra-diffuse galaxy (NGC 1052-DF2, Dragonfly 44):** `log_age_yr: 9.95`, `feh: -1.1`, `current_mass: 2e8 Msun`, `d: 15–20 Mpc`, `sersic` (`n: 0.6–0.85`, `r_eff: 2.0–3.5 kpc`), `smooth_light: true` with `mag_limit` ~`0.5–1.5 mag` below the RGB tip (`~30.5–31.0` at 19 Mpc) so genuine semi-resolved SBF stellar granularity appears instead of a flat smooth cloud; model its globular clusters as compact `plummer` clusters (`scale_radius: 6–7 pc`, `5e5–1.4e6 Msun`) rather than harsh bright foreground-star points, and avoid floodlight `m < 20` foreground stars that compress the diffuse-to-GC stretch. `preset: "galaxy"`.
   - **Giant elliptical (M87, M49)**. Start with an old, near-solar-metallicity Sérsic spheroid. Use a compact and a more extended profile if the envelope has a different color. For unresolved globular clusters use a halo of point sources with a luminosity distribution. Keep the galaxy preset for the full field.
   - **Edge-on / inclined thick-disk galaxy (NGC 891, Sombrero, lenticulars):** Use the native 3D projected **`spatial_model: {"kind": "disk", "scale_radius": ..., "scale_height": ..., "inclination_deg": 88.0, "vertical_profile": "sech2", "theta": ...}`** (exact `(R/h) K_1(R/h) * sech^2(z/z_0)` edge-on profile and continuous 3D sampling — never fake an edge-on disk with an elliptical Sérsic `n = 1`!). Add a compact Sérsic bulge (`n ≈ 2–3`) if needed, and for custom dust lanes use compact sub-frame `Grid` stamps placed via `offset_pixels` (see `astro-scene-modeling`).
   - **Grand-design spiral galaxy (M51, M83, M101, NGC 628):** Build two components directly with `source.build` (which accepts **inline populations!**) and combine via `source.compose`:
     1. **Old golden bulge:** `log_age_yr: 10.05`, `feh: 0.0`, `spatial_model: {"kind": "sersic", "n": 2.4, "effective_radius": {"value": 0.5, "unit": "kpc"}, ...}`, `mag_limit` + `smooth_light: true`.
     2. **Young blue spiral disk (built-in `spiral` model):** `log_age_yr: 8.3–9.2`, `feh: -0.2`, `spatial_model: {"kind": "spiral", "scale_radius": {"value": 2.0, "unit": "kpc"}, "arms": 2, "pitch_deg": 18, "arm_contrast": 0.80, "arm_start_radius": 0.45, "flocculence": 0.35, "clumpiness": 0.72, "ellipticity": 0.25, "theta": {"value": 30, "unit": "deg"}}`, `mag_limit` + `smooth_light: true`. (`arm_start_radius` eliminates central pinwheel swirl inside the bulge; `flocculence` adds organic arm spurs/branching.)
     3. Sprinkle compact young OB star-forming clusters (`plummer`, `log_age_yr: 6.8–7.3`) along the spiral arms, foreground stars (`inline_stars`), and optionally a companion dwarf galaxy (`offset_pixels`).
   - **Deep survey fields**. Feed an observed catalog to `simulate.scene`, or run `.agents/skills/astro-scene-modeling/scripts/field_galaxies.py` via `uv run` for an illustrative redshifted background. See `astro-scene-modeling` for selection limits. Check surface density and color versus magnitude before tuning the PNG.
   - **Rich galaxy clusters and groups**. Use `preset: "galaxy"`. Start with the brightest galaxy, a fainter broad envelope and diffuse intracluster light. Draw members from a target luminosity function and size–luminosity relation, with red-sequence scatter, a blue fraction and diffuse dwarfs. Add compact globular clusters as points. Composite a separate redshifted field with matching bands. Lensed positions and shapes must come from an external model.
   - **Preflight and inspect**. Run `batch --validate --input jobs.jsonl` before parallel builds. Check angular extent, sampling and expected stars with `system.estimate`. Render a small field at the final pixel scale, inspect a bright core, the faintest members and a blank sky patch at 1:1. Check PSF sampling and crop warnings before committing to the full field.
4. **Always set `render.boundary: "fill"`** when bright stars or wide PSFs could otherwise wrap across frame edges.

## 5. One-Shot Pretty PNG (Default) vs. Optional FITS

### Single-population scene (`simulate.run` — zero FITS & zero artifact bloat by default)
Pass `outputs.rgb` with `retain: []` and omit `export_formats` to write **only** a clean, shareable, auto-stretched RGB PNG directly from memory (zero intermediate FITS files, zero on-disk artifacts):

```json
{
  "outputs": {
    "directory": "./output",
    "retain": [],
    "overwrite": true,
    "rgb": {
      "filename": "object.png",
      "preset": "galaxy",
      "max_size": 1200
    }
  }
}
```
*(Supported `outputs.rgb` controls: `stretch`, `q`, `minimum`, `black_sigma`, `auto_stretch`, `auto_dynamic_range`, `saturation`, `scales`, `white_balance`, `disable_white_balance`, `hue_range`, `hdr_diffuse_strength`, `hdr_diffuse_scale`, `hdr_diffuse_ref_percentile`, `hdr_highlight_rolloff`, `chroma_sigma`, `gamma`, `neutral_shadows`, `desaturate_cores`, `psf_match_chroma`, `auto_sky`, `tame_halos`, `disable_tame_halos`, `crop`, `bit_depth`, and `origin`. Use standalone `image.rgb` if you need custom per-band `wavelength_um` or `hue_deg` overrides. `preset: "galaxy"` leaves `white_balance` off by default so calibrated flux scaling is preserved without scene-dependent shifts across old dwarfs/ellipticals, blue spirals, and deep fields; opt into `white_balance: {"kind": "color", ...}` for a custom physical neutral SED or `"percentile"` / `"stars"` when compositing uncalibrated FITS counts.)*

- **If the user asks to keep FITS files**, nest `export_formats` and `fits_planes` **inside `outputs`** (not at top level):
  ```json
  {
    "outputs": {
      "directory": "./output",
      "retain": [],
      "overwrite": true,
      "export_formats": ["fits"],
      "fits_planes": ["image"],
      "rgb": { "filename": "object.png", "preset": "galaxy", "max_size": 1200 }
    }
  }
  ```
  (Writes clean calibrated `<band>_image.fits` files with `PIXSCALE` and synthetic TAN WCS alongside the PNG.)

### Multi-component scenes

1. Start with `artpop-rust example simulate.scene`. Each `source.rows` object has pixel positions `x, y` and observed `mags`. Add a positive `r_eff_arcsec` for a Sérsic component. Use `source.csv` with `path` and `magnitude_columns` for large catalogs. Run `artpop-rust simulate scene --input scene.json`.
2. For a single AB target plus neighbors, set `field.csv` to a measured table, or use `"field":{"preset":"deep"}` or `"field":{"preset":"galactic"}` for illustrative context. For reusable source artifacts, combine matching geometry and magnitude systems with `source.compose`. See `astro-scene-modeling` for per-galaxy color structure and seeded extinction.
3. Use per-band PSFs at the final pixel scale. For measured sharpness choose `telescope.target_fwhm_arcsec` or derive `blur_sigma_pixels` using the bundled `match_psf.py` on separate calibration stars. For ground-based seeing, oversample the Moffat core. Use a reference PSF by default. For field-specific optics use `psf.import`. Offline, `{"kind":"diffraction","diameter_m":2.4,"wavelength_nm":800}` models a monochromatic circular aperture. It omits segmented mirrors and aberrations. Widen the kernel for `PSF_TRUNCATED` or `PSF_EDGE_VISIBLE`. If a wider measured PSF is unavailable, try `psf.transform` with `{"extend":{"size":255}}` on a centered stamp. Inspect the fitted rays, modeled flux and the brightest star at the final stretch. Use `spike_angles_deg: []` inside `extend` for a halo alone.
4. Use the same `outputs` as `simulate.run`. Try `outputs.rgb.preset: "balanced"` for a mixed visible and infrared scene. For interactive color tuning retain observations and use `image.rgb` with a crop. For calibrated FITS add `export_formats: ["fits"]` and `fits_planes: ["image"]`.
5. To reproduce the render, save the full response (`artpop-rust simulate scene --input scene.json > run.json`), original request, catalog, PSF inputs and any commands and seeds used to create them. Keep referenced artifacts until you can regenerate them.
6. Prune old intermediate artifacts with `artpop-rust clean --older-than 7d --keep-last 20` (or `artpop-rust clean` to clear all cached artifacts; leaves `./output/` deliverables and `~/.artpop-rust/data` MIST grids untouched).

## 6. Mandatory Visual QA Before Sharing

1. **Check `diagnostics` returned by `simulate.run` (`stages.rgb.diagnostics`) or `image.rgb`:**
   - `auto_stretch_applied` and `resolved_stretch` calibrated properly (`sky_levels ≈ 0` on open-sky fields).
   - `luma_percentiles` (`[p50, p90, p99, p99.9]`): sky median (`p50`) should be dark charcoal (`0.02–0.07`, or higher if a dense globular cluster fills the whole frame), `p99` should show crisp structure (`0.40–0.85`), and `saturated_fraction` should be low (`< 0.03`).
   - **Sky clipping (`zero_fraction`) depends on scene type:** `preset: "galaxy"` defaults to `black_sigma: -1.8` (preserving two-sided charcoal sky grain in one pass with `zero_fraction < 0.04` and `hdr_highlight_rolloff: 0.80`); for fine-tuning deep galaxy fields/groups, target `zero_fraction < 0.03`, `display_sky_rms_dn ≈ 2.5–3.2`, and `p99.9 ≈ 0.92–0.98` (`~235–250 DN`) using `black_sigma` or `minimum`. On crowded star clusters with `preset: "cluster"` (`black_sigma: 0.5`, `stars` WB `25..90%`, `saturation: 1.12`, `tame_halos` enabled by default), dark inter-star sky legitimately yields `zero_fraction ≈ 0.10–0.30` (lower `black_sigma` to `0.0` or `-1.5` if you want faint sky grain visible).
2. **Visually inspect the PNG** with your image viewer tool (and check a 1:1 crop when tuning fine sky noise or SBF texture). Verify framing, stellar/galaxy color realism (no neon-cyan background galaxies or overly electric saturation), sky neutrality, and natural telescope noise grain. Iterate once if needed before sharing.
3. Deliver the final PNG path clearly with a concise astrophysical summary (object parameters, telescope/bands, star/galaxy count, and FITS paths if requested).
