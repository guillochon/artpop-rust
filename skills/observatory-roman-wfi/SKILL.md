---
name: observatory-roman-wfi
description: Simulate Roman Space Telescope WFI observations in artpop-rust.
---

# Roman Space Telescope (WFI) Simulation Kit

Use this skill whenever simulating Nancy Grace Roman Space Telescope Wide Field Instrument (WFI) observations in `artpop-rust`.

## 1. Choosing a WFI point spread function

For routine scenes, put this block alongside your source and outputs in `simulate.run` or `simulate.scene`. Omit the manual instrument, PSF and observation list. Adjust the example exposure and seed.

```json
{"telescope":{"instrument":"Roman_WFI","filters":["F062","F106","F184"],"exposure_s":1200},"execution":{"seed":42}}
```

The client fetches only the selected NASA GSFC simulated PSFs, defaults to SCA02 at 0.11 arcsec/pixel and uses pinned AB zero points. It assumes a single effective exposure and 1.5 times minimum zodiacal light plus thermal emission. Choose SCA09 or SCA18 via `telescope.detector`, rotate counterclockwise with `rotation_deg`, or try `variant: "extended"` for an extrapolated halo and rays around bright stars. Check the result at full resolution. Use a matched PSF and noise model for a drizzled coadd.

To prefetch the native and 8× grids for offline use, run `artpop-rust telescope fetch --set instrument=Roman_WFI --set 'filters=["F062","F106","F184"]' --set psfs=both`. Set `curves=false` if you only want kernels. For a manual camera use `psf: {"kind":"reference","instrument":"Roman_WFI"}` in place of separate PSF imports.

- **Offline approximation**. For a quick preview, use an inline pixel-integrated `{"kind":"diffraction","diameter_m":2.4,"filter":"F062","obscuration":0.32,"strut_angles_deg":[19,78,139,223,282,342],"width":101,"height":101}`. Set the filter for each observation, or substitute a measured `wavelength_nm` for `filter`. This illustrative pupil has six distinct spike axes. The older `spider_vanes` setting counts individual rays. Use `instrument: {"kind":"instrumental","zero_points":{"F062":26.607,"F106":26.352,"F184":25.913},"read_noise_electrons":5.6}` for the WFI02 example. The optical approximation omits wavelength averaging, aberrations, charge diffusion and drizzle. Inspect the brightest stars and check for `PSF_EDGE_VISIBLE`. A 101-pixel stamp is a starting point at the native detector scale.
- **For original FITS files or a custom workflow, use the full NASA kit** (~101 MiB download). Run the bundled stdlib script (`scripts/fetch_roman_kit.py`, located alongside this `SKILL.md`) to download verified NASA GSFC PSFs, NASA Technical Information v1.6 effective areas & zero points, and optionally MIST v2.5 native AB Roman isochrones. By default it writes into `~/.artpop-rust/{artifacts,data}`, matching `artpop-rust mcp serve` and CLI defaults (override with `--artifact-dir` / `--data-dir` if customized):

```bash
python3 <skill-dir>/scripts/fetch_roman_kit.py \
  --out ./roman-kit \
  --sca 2 \
  --fetch-mist
```

*(Auto-detects `artpop-rust` on `PATH` and falls back to `uvx artpop-rust` when not installed; pass `--artpop-bin "uvx artpop-rust"` or a binary path to override.)*

It writes `roman_kit_manifest.json` and prints the imported `filters` catalog artifact ID and all 8 `psf` artifact IDs (`F062..F213`, odd pixel-centered `DET_SAMP` 63×63 @ `0.11"/px` and `OVERSAMP` 504×504 @ `0.01375"/px`).

## 2. Authoritative Data Sources

- **Precomputed FITS PSFs (fast, zero Python deps):** NASA GSFC [`PSF_20221019`](https://asd.gsfc.nasa.gov/roman/wfi_obs_perf/PSF_20221019/) (`psf_imaging_basic_K0V.zip`, 101 MiB).
  - Always select **`_o.fits`** (odd pixel-centered) to avoid half-pixel shifts.
  - HDU 0 (`OVERSAMP`): `504 × 504` @ `0.01375"/px` (8× oversampled).
  - HDU 1 (`DET_SAMP`): `63 × 63` @ `0.11"/px` (native WFI pixel scale).
- **Latest Phase C pre-launch optical model (for custom SCA/`(x,y)`/SED):** `pip install stpsf` (STPSF v2.3.1+, Spring 2026 GSFC WFE models); export `stpsf.roman.WFI().calc_psf()` to FITS and import via `psf.import`.
- **Official filter effective areas, zero points, and backgrounds:** [`RomanSpaceTelescope/roman-technical-information`](https://github.com/RomanSpaceTelescope/roman-technical-information) (`EffectiveAreas/Roman_effarea_v8_SCA*_20240301.ecsv`, `ZeroPoints/Roman_zeropoints_20240301.ecsv`, `ZodiacalLight/zodiacal_light.ecsv`, `Backgrounds/internal_thermal_backgrounds.ecsv`).
- **Pre-verified parameter table:** Read [`reference/roman_wfi_parameters.json`](reference/roman_wfi_parameters.json) for all 8 bands (`F062`, `F087`, `F106`, `F129`, `F146`, `F158`, `F184`, `F213`).

## 3. Critical Roman Physics & `artpop-rust` Recipes

### A. Matching the target coadd

Choose the instrument, SCA, pixel scale and processing stage first. The WFI02 reference at 0.11″/pixel has measured coadd FWHMs of **0.26″, 0.23″ and 0.19″** for F062, F106 and F184. Use those widths when reproducing that example. For another sampling or reduction, measure the output PSF again. Detector integration, diffusion and drizzle can change the relative widths. For field- or SED-dependent optics, see the [Roman STPSF overview](https://roman-docs.stsci.edu/simulation-tools/stpsf-space-telescope-point-spread-functions-for-roman/overview-of-stpsf).

- Use **`psf.transform`** on the `OVERSAMP` (HDU 0) PSF artifact with `bin_factor: 8` (for `0.11"/px`) and `target_fwhm_pixels: <target_arcsec / 0.11>` (`2.36`, `2.09`, `1.73`) — `artpop-rust` solves for the exact detector+drizzle Gaussian blur sigma while preserving Roman's 6-strut 12-spoke diffraction spikes.

A bright star can expose the square boundary of the 63×63 binned stamp. If the render reports `PSF_EDGE_VISIBLE`, prefer a larger instrument PSF when available. For an illustrative rendering you can extend the halo and each measured spike independently. For example, set `F106_OVERSAMP` to the kit manifest's `psf_oversamp_artifacts.F106` ID and use the same artifact directory as the kit.

```bash
artpop-rust psf transform --set psf="$F106_OVERSAMP" --set bin_factor=8 \
  --set target_fwhm_pixels=2.09 --set 'extend={"size":255}'
```

Check `result.extension.spike_angles_deg` and `outside_input_fraction`. The WFI02 example gives 12 individual rays with uneven spacing. Inspect the taper against sky noise at the intended exposure. The extrapolation is a model of faint outer light. Use validated instrument kernels for precision photometry.

### B. Exact Throughput Calibration
- Import `Roman_effarea_v8_SCA02_20240301.ecsv` curves with `filters.import` (`transmission_kind: "effective_area_m2"`, `wavelength_unit: "um"`) and pass `instrument: {"kind": "filter_curves", "catalog": {"artifact_id": ...}}`, **or** pass `kind: "instrumental"` directly with AB zero points from [`reference/roman_wfi_parameters.json`](reference/roman_wfi_parameters.json):
  ```json
  "instrument": {
    "kind": "instrumental",
    "zero_points": { "F062": 26.607, "F106": 26.352, "F184": 25.913 },
    "read_noise_electrons": 5.6
  }
  ```
  Both match `synphot` to `0.0000 mag`.
- Avoid `kind: "physical"` with a single scalar `efficiency` across bands: Roman's peak effective area varies from `2.07 m²` (`F062`) to `2.70 m²` (`F146`).

### C. MIST v2.5 Native `Roman` (Default) & Filter Naming
- MIST v2.5 (default) ships native AB **Roman** isochrones (`photometric_system: "Roman"`) covering **all 8 WFI imaging filters** (`Roman_F062`, `Roman_F087`, `Roman_F106`, `Roman_F129`, `Roman_F146`, `Roman_F158`, `Roman_F184`, `Roman_F213`, plus `Roman_Grism`/`Roman_Prism`) and self-consistent α-enhanced models (`alpha_enhancement: -0.2..+0.6`, e.g. `+0.4` for metal-poor globular clusters like M13).
- Recommended fetch slice: pass `rotation=0.4` and `alpha_enhancements=[0.0,0.4]` (downloads per-composition `.zst` files in parallel from the fast GitHub Releases mirror in seconds, or pass `feh_values=[-1.5]` for a single metallicity; `--fetch-mist` in `fetch_roman_kit.py` uses `rotation=0.4` and `alpha_enhancements=[0.0,0.4]`). Re-fetching with additional slices merges cleanly, and other rotations/`[a/Fe]` fall back automatically to `mist.science`.
- `artpop-rust` resolves short names (`F062..F213`), MIST v2.5 (`Roman_F062..Roman_F213`), and legacy MIST v1.2 WFIRST (`R062..F184`) aliases transparently.
- Pass `version: "1.2"` (`photometric_system: "WFIRST"`) only if you need a compact (~86 MB) low-bandwidth fallback or ArtPop 0.1.2 parity.

### D. `MJy/sr` Coadd Units
Set `output_zpt` directly in `observe.artificial` / `simulate.run` so exported FITS planes are in `MJy/sr`:
- `0.055"/px` native drizzled coadd: `output_zpt = 26.77`
- `0.11"/px` (`2×` binned hero): `output_zpt = 25.27`
- `0.44"/px` (`8×` binned full-footprint mosaic): `output_zpt = 22.26`
