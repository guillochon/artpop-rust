# CLI and MCP service contract

Run `artpop-rust --format json operations` for the installed operation registry. All 73 operations below are available through the CLI and `artpop-rust mcp serve --profile full`. The default MCP profile advertises a smaller set that includes `source.catalog`, `simulate.scene`, `telescope.list`, `telescope.fetch` and `psf.transform`.

Use `--output-dir` as an alias for the artifact store root `--artifact-dir`. Use `--get <pointer>` to print one envelope field and `--set key=value` to add fields absent from `--input`. Jobs run in detached `artpop-rust worker run-job` processes. The MCP transport is stdio.

See the [original implementation report](IMPLEMENTATION_STATUS.md), [scientific semantics](RUST_PORT_SPEC.md) and [upstream coverage ledger](API_COVERAGE.md).

## 1. One operation registry, two adapters

Each operation has a stable dotted ID, Rust request/result types, input/output JSON Schema, description, side-effect annotation, cost class, and executor. For example:

```text
operation: population.build
CLI:       artpop-rust population build --input population.json
MCP tool:  artpop_population_build
```

The CLI also accepts `artpop-rust invoke population.build --input population.json`, so every registered operation is automatically reachable even before ergonomic flag wrappers are added. For MCP, dots and hyphens become underscores and names receive `artpop_`. Tool definitions use each operation's real schema; do not expose only an opaque `execute` tool taking arbitrary JSON.

Generate the registry, schema catalog, MCP definitions, CLI dispatch table, and coverage report from shared Rust definitions. CI checks that every scientific registry entry is callable through both adapters. Some methods are parameters of a larger operation: AB/Vega/ST conversion is one tagged request, not six nearly identical tools.

All operations return the common result envelope, including failures. Transport failures remain distinct. High-level simulation composes the same primitives exposed individually, so an agent can start with one request and later inspect intermediate artifacts without repeating the entire run.

## 2. Request and result rules

Every request includes `schema_version: "1"`. Scientific producing requests accept `execution` containing algorithm profile, seed when stochastic, resource limits, and optional idempotency key. Defaults must be discoverable and copied into `resolved_request` in the result; omitted options must not depend on process-global scientific state.

Common types:

| Type | Contract |
| --- | --- |
| `ArtifactInput` | Exactly one immutable `artifact_id` or import descriptor; references are checked for expected kind |
| `Quantity` | `{ "value": finite_number, "unit": supported_unit }`; dimension checked before conversion |
| `CountOrMass` | Tagged union `{"kind":"count","value":positive_integer}` or `{"kind":"current_mass","value":positive_number,"unit":"Msun"}` |
| `ImfSpec` | Named preset or tagged piecewise power law; bounds and normalization explicit |
| `Selection` | All, label/component/phase membership, row range, or validated mask artifact; no executable code |
| `ArrayInput` | Small inline values or artifact reference plus column/plane; maximum inline size enforced |
| `Seed` | 16-digit hexadecimal master seed string; service derives algorithm-specific streams |
| `Page` | Opaque cursor and limit; default 100, maximum 1,000 catalog rows |
| `OutputSpec` | Requested planes/formats and destination within configured artifact/output roots |
| `ExecutionSpec` | Profile, stochastic algorithm options, seed, memory/star/grid/output/deadline limits, idempotency key |

Unknown fields are rejected. Optional and nullable mean different things. Distances must be positive; pixel scales/exposures/apertures positive; extinction finite (negative values require an explicit mathematical rather than physical mode); read noise nonnegative; fractions within their specified closed/open endpoints. Exactly one population normalization and one instrumental calibration path are required. Filter names and magnitude systems are validated before large work begins.

JSON results must not contain NaN/infinity or scientific arrays of unbounded size. Define per-field validity/status for undefined magnitudes or missing columns. Return bounded summaries and artifact references instead of dumping million-row tables.

Proposed result envelope (the hash/value placeholders below are illustrative):

```json
{
  "schema_version": "1",
  "status": "completed",
  "operation": "observe.artificial",
  "request_id": "req-example",
  "result": {
    "observation_id": "sha256:example",
    "width": 701,
    "height": 701,
    "bandpass": "LSST_i",
    "deposited_stars": 932814,
    "outside_stars": 67186
  },
  "artifacts": [
    {
      "artifact_id": "sha256:example",
      "kind": "observation",
      "uri": "artpop://artifacts/sha256:example/manifest",
      "media_type": "application/json"
    }
  ],
  "warnings": [],
  "provenance": {
    "engine_version": "0.1.0",
    "algorithm_profile": "rust-v1",
    "seed": "0000000000000064",
    "data_manifest_ids": ["sha256:example-data"]
  },
  "resolved_request": {},
  "metrics": {"elapsed_ms": 1250, "peak_working_bytes": 734003200}
}
```

`resolved_request` contains the actual fully defaulted request in a real result. Timing/memory in this example are invented to illustrate fields, not measured performance. Artifact digests are full validated SHA-256 values in real responses. Result schemas discriminate `completed`, `accepted`, and `error`; `accepted` includes a durable job ID.

## 3. Complete operation surface

A producing operation returns an artifact ID plus compact metadata. Query operations page or return small scalar results. For the current input schema and a sample request, run `artpop-rust system schema --set operation=<operation>` and `artpop-rust example <operation>`. The [original 68-operation catalog](evidence/operation-catalog.json) records test coverage at the time of the port.

### Discovery, validation, and data

| Operation | Inputs | Outputs / behavior |
| --- | --- | --- |
| `system.capabilities` | Optional domain filter | Engine/schema/protocol versions, operations, algorithms, limits, format support, available datasets |
| `system.schema` | Operation ID, input/output selector | Versioned JSON Schema and examples |
| `system.validate` | Operation ID plus request, or typed unit/RNG/geometry value | Errors/warnings and resolved defaults; no expensive simulation or network |
| `system.estimate` | Operation ID plus validated request | Memory, stars, grid/FFT shapes, output-size bounds, missing data, cost category |
| `system.citations` | Optional population/observation/data IDs | Scientific/code references and provenance actually used |
| `data.list` | Provider/version/system/cache filters, cursor | Available model manifests and local verified/completion state |
| `data.fetch` | Dataset identity or approved manifest ID, explicit destination/cache policy | Verified local dataset, hashes, download/extraction metrics; online side effect |
| `data.import` | Local MIST directory/archive or dataset manifest | Validated indexed cache entry without implicit download |
| `data.verify` | Dataset ID, full-vs-metadata verification | Missing/corrupt members and digest results |

### Filters and IMF

| Operation | Inputs | Outputs / behavior |
| --- | --- | --- |
| `filters.list` | Optional system(s), name lookup, cursor | System/filter names, native magnitude reference, supported conversions |
| `filters.inspect` | Filter/system/custom curve IDs, requested properties | Width, effective/pivot wavelength, throughput, curve reference, units |
| `filters.import` | Curve files/inline arrays, column mapping, units, names, optional zero points | Validated custom filter catalog artifact |
| `filters.convert` | Magnitude or color values, source/target system, filter(s), calibration table | Offsets and converted values; missing conversion is explicit |
| `imf.evaluate` | Preset/custom slopes, masses, output `dN_dm`/`m_dN_dm`, normalization and bounds | Values, continuity/normalization metadata; named preset parameters available |
| `imf.integrate` | IMF, mass limits, moment `number`/`mass`, normalization bool/value | Integral and normalization used |
| `imf.sample` | IMF, count, mass bounds, algorithm, seed | Sampled initial-mass artifact and statistics |
| `imf.build` | IMF, target initial mass, batch/stopping policy, bounds, seed | Mass catalog, realized mass, overshoot, draw count |

### Isochrones

| Operation | Inputs | Outputs / behavior |
| --- | --- | --- |
| `isochrone.import` | Generic columns, CSV, PARSEC, MIST `.iso`/`.iso.cmd`; column/age/Zini selectors | Validated isochrone or indexed grid artifact, parser/model metadata |
| `isochrone.mist` | Version, rotation, abundance, log age, [Fe/H], system(s), target magnitude system, data ID | Selected/interpolated isochrone, requested/resolved grid positions, interpolation provenance |
| `isochrone.inspect` | Isochrone/grid ID, summary or page/columns, optional nearest-age request | Full table access, mass domain, filters, evolutionary columns, age-block index |
| `isochrone.interpolate` | ID, x/y columns, query x, selection, interpolation kind/order, bounds/fill policy | Interpolated vector with method and valid domain |
| `isochrone.invert` | ID, magnitude(s), band, system | All mass crossings, row/segment identities, flat-segment status |
| `isochrone.magnitude-limit` | ID, IMF, band, number-or-mass fraction, distance, cutoff frame | Magnitude and mass threshold, sampled fraction |
| `isochrone.nearest` | ID, initial mass values | Nearest masses and row indices, stable tie rule |
| `isochrone.weights` | ID, IMF, normalization type/bounds | Per-row IMF weights and integrals |
| `isochrone.integrated` | ID, IMF, requested bands/colors/metrics, remnant model/bounds | SSP magnitude/color/SBF, mean current mass, live/remnant fractions |

### Populations and sources

| Operation | Inputs | Outputs / behavior |
| --- | --- | --- |
| `population.build` | Isochrone reference or MIST request, count/current mass, IMF, distance, extinction, cutoff, remnant/stopping options, seed | Population artifact, sampled/unresolved accounting, realized mass/flux statistics |
| `population.compose` | Ordered population IDs, component labels | Composite artifact, remapped IDs, per-component fractions and moments |
| `population.inspect` | ID, metric/metadata selector | Mass definitions, distance modulus, count/fractions, component metadata, cutoff and provenance |
| `population.query` | ID, columns/bands, absolute/apparent mode, selection, page | Catalog rows/column artifact; component and original star IDs retained |
| `population.photometry` | ID, bands/colors/metrics, selection, unresolved inclusion policy | Total/mean/integrated-component/SBF magnitude, colors, moments and validity |
| `population.update` | ID, new distance and/or scalar/per-band extinction | New population artifact without resampling; changed cutoff consistency reported |
| `population.sample-fraction` | Population/isochrone ID, IMF, magnitude limit/band/frame | Mass cutoff and sampled number/mass fractions without construction |
| `population.phases` | ID or EEP array, phase/list/label mode | Available phases, selection-mask artifact, counts or paged labels |
| `population.surface-density` | Surface brightness, mean absolute magnitude, distance, pixel scale | Expected stars per square arcsec and per pixel |
| `source.build` | Catalog+positions or population+spatial model; alternatively uniform-SB+isochrone; geometry, labels, seed | Source artifact, retained IDs, smooth components, outside diagnostics; covers all seven exported source constructors |
| `source.catalog` | Geometry and observed photometry in inline rows or numeric CSV | Reusable source of points and smooth Sérsic components, counts and provenance |
| `source.compose` | Source IDs, geometry/band checks, `retain_smooth` default true | Scene artifact with preserved component hierarchy; explicit discrete-only mode |
| `source.inspect` | Source ID | Geometry, counts, labels, smooth components, population references, provenance |
| `source.query` | Source ID, coordinate/magnitude/label columns, selection, page | Paged catalog or mask artifact; supports upstream label selection |
| `source.amplitude` | Model parameters/source ID, total magnitude, zero point, pixel scale, normalization | Surface brightness and image amplitude plus parameter name/units |

### Spatial sampling and imaging

| Operation | Inputs | Outputs / behavior |
| --- | --- | --- |
| `spatial.evaluate` | Built-in/model AST and x/y arrays or grid geometry | Model values; covers Constant2D, Plummer2D, Sérsic and ring |
| `spatial.grid-build` | Model or supplied weights, grid geometry, sampler kind, memory budget | Validated reusable weighted-grid/CDF/alias artifact and normalization |
| `spatial.sample` | Grid or Sérsic/Plummer/uniform request, count, physical geometry, offsets, outside policy, seed | Position artifact, generated/retained counts and mask; optional count histogram |
| `telescope.list` | Optional instrument | Offline bands, detectors, PSF availability, scales, zero points, sky and noise |
| `telescope.fetch` | Instrument, filters, optional detector, sampling and curves | Verified cached file paths and optional effective-area catalog |
| `psf.build` | Instrument reference, Gaussian/Moffat with FWHM and sampling, or diffraction with aperture and wavelength/filter | Normalized PSF artifact, scale and sampling diagnostics |
| `psf.import` | Image artifact, FITS plane or inline values, normalization policy | Validated empirical PSF artifact |
| `psf.transform` | PSF ID, optional blur or target FWHM, binning, crop and wing extension | Transformed PSF, measured core width and optional wing diagnostics |
| `imager.inspect` | Tagged instrument spec or stored observation | Filter set, aperture area, calibration mode, units and validation |
| `imager.convert` | Instrument, mode `mag_counts`/`sky_counts`/`calibration`/`ab_fnu`, values, band, exposure, pixel scale/zpt | Converted values, constants, units |
| `image.histogram` | x/y/weight arrays or catalog, geometry, selection, bin convention | Weighted image or count map, accepted/outside/invalid totals and flux diagnostics |
| `image.smooth` | Image/empty geometry, smooth source components, band, flux/count calibration | Image with integrated light, component amplitudes and captured flux |
| `image.convolve` | Image, PSF, wrap/fill, direct/FFT method | Convolved image with normalization and edge diagnostics |
| `observe.ideal` | Source/scene, band, PSF optional, output zero point, star/component selection, histogram/seeing options | Ideal observation with image and construction metadata |
| `observe.artificial` | Source/scene, instrument, band, exposure, sky, PSF, output zero point, selections, noise seed | Full observation planes and calibrated/expected-variance products |
| `observation.inspect` | ID, metadata/plane/statistics selector, optional bounded cutout | Observation metadata, plane refs, units, min/max/sums and masks |
| `image.embed` | Destination/source images or shapes, center, add/replace/slices-only, clipping policy | New image or exact overlap slices, overlap/lost-flux diagnostics; no WCS reprojection |
| `image.combine` | Image IDs, coefficients, explicit calibration conversion if needed | Checked arithmetic composite; preserves unit/geometry consistency |
| `image.preview` | Image/observation plane, nan-percentiles, colormap, stretch, orientation, size, style | PNG/SVG artifact with display parameters |
| `image.rgb` | Three registered planes, channel order, per-channel scaling and stretch | Native RGB preview artifact; notebook workflow equivalent |
| `plot.render` | Catalog/isochrone ID, kind CMD/HR/spatial/IMF, columns/selections/axis conventions | SVG/PNG plot artifact and plotted data reference |

### Persistence and orchestration

| Operation | Inputs | Outputs / behavior |
| --- | --- | --- |
| `artifact.list` | Kind/filter/page | Retained artifact metadata; never implicit deletion |
| `artifact.inspect` | ID, manifest/member selector | Metadata, digests, schemas, shapes, units, input dependencies |
| `artifact.import` | Portable bundle/CSV/FITS plus kind/schema mapping | Validated artifact; no arbitrary pickle execution |
| `artifact.export` | ID, format/member/plane, destination, overwrite false by default | File references, hashes and bytes; FITS image selection covers upstream `image_type` |
| `artifact.clone` | ID, optional new label/export destination | Immutable alias or physical export; scientific content remains identical |
| `simulate.scene` | Source ID or inline catalog, observations, optional PSFs, instrument and outputs | Multi-band observations, diagnostics, optional RGB PNG and FITS exports |
| `simulate.run` | Self-contained simulation spec or typed dependency plan | Population/source/PSF/observation refs, manifest, metrics and requested exports |
| `job.submit` | Producing operation ID+request, idempotency key, worker endpoint for CLI | Durable accepted job ID; requires long-lived service |
| `job.status` | Job ID | State, stage, progress, estimates, artifact refs/error |
| `job.cancel` | Job ID | Cancellation request acknowledged; final status reports whether completion won the race |
| `job.result` | Job ID | Completed result or typed not-ready/cancelled/failed response |

`mcp serve` and `worker serve` are transport/process bootstrap commands, not scientific operations. All commands in this document are proposed. No operation is allowed to advertise implemented support before its implementation and tests pass.

## 4. Agent workflow examples

Recommended sequence: inspect capabilities → resolve required data → validate/estimate → simulate → inspect summaries/previews → query a small catalog subset → export requested products. Validation and estimation are callable on their own; a valid small simulation request may directly execute without mandatory extra round trips.

Example complete simulation request, saved as `galaxy.json`:

```json
{
  "schema_version": "1",
  "execution": {
    "algorithm_profile": "rust-v1",
    "seed": "0000000000000064",
    "max_memory_bytes": 2147483648,
    "max_stars": 2000000,
    "max_grid_pixels": 10000000
  },
  "population": {
    "isochrone": {
      "kind": "mist",
      "version": "1.2",
      "rotation": 0.4,
      "alpha_enhancement": 0.0,
      "log_age_yr": 8.5,
      "feh": -1.5,
      "photometric_systems": ["LSST"],
      "magnitude_system": "AB"
    },
    "normalization": {"kind": "count", "value": 1000000},
    "imf": {"kind": "kroupa"},
    "distance": {"value": 5, "unit": "Mpc"},
    "extinction_mag": 0,
    "add_remnants": true
  },
  "source": {
    "spatial_model": {
      "kind": "sersic",
      "effective_radius": {"value": 250, "unit": "pc"},
      "n": 0.8,
      "ellipticity": 0.3,
      "theta": {"value": 135, "unit": "deg"},
      "num_effective_radii": 10,
      "sampler": "grid_cdf"
    },
    "geometry": {
      "width": 701,
      "height": 701,
      "pixel_scale_arcsec": 0.2,
      "coordinates": "pixel-centers-v1"
    },
    "offset_pixels": [0, 0],
    "outside": "retain_marked"
  },
  "psf": {
    "kind": "moffat",
    "fwhm": {"value": 0.6, "unit": "arcsec"},
    "alpha": 4.765,
    "width": 41,
    "height": 41,
    "mode": "center"
  },
  "instrument": {
    "kind": "physical",
    "photometric_systems": ["LSST"],
    "diameter": {"value": 6.4, "unit": "m"},
    "efficiency": 1,
    "read_noise_electrons": 4
  },
  "observations": [
    {"bandpass": "LSST_g", "exposure_s": 900, "sky_sb_mag_arcsec2": 22},
    {"bandpass": "LSST_r", "exposure_s": 900, "sky_sb_mag_arcsec2": 21},
    {"bandpass": "LSST_i", "exposure_s": 1800, "sky_sb_mag_arcsec2": 20}
  ],
  "render": {"kind": "artificial", "boundary": "wrap", "output_zpt": 27},
  "outputs": {
    "retain": ["population", "source", "psf", "observations"],
    "export_formats": ["fits", "png"],
    "include_variance": true
  }
}
```

Observation modes may also be `ideal`, which omits instrument/noise requirements. PSF pixel scale inherits the source geometry only through an explicit documented default in the resolved request. Cutoff parameters are optional; absence means full sampling. An operation-generated artifact ID is supplied explicitly to later calls; no hidden “current population” exists.

For CLI preflight, pass the same input file to `system validate`, `system estimate` and the run. With `--operation` or `--set operation=…`, the CLI applies overrides to that file and wraps the result in `{"operation":…, "request":…}`. Explicit envelopes remain supported. Use the envelope directly over MCP.

```bash
artpop-rust system capabilities --format json
artpop-rust system schema --operation simulate.run --format json
artpop-rust data fetch --input lsst-v1.2-data.json
artpop-rust system validate --operation simulate.run --input galaxy.json
artpop-rust system estimate --operation simulate.run --input galaxy.json
artpop-rust simulate run --input galaxy.json --output-dir ./runs/galaxy
artpop-rust mcp serve --transport stdio --artifact-dir ./artifacts --data-dir ./models
```

For simple operations, ergonomic flags may mirror the same request:

```bash
artpop-rust imf sample --imf kroupa --count 100000 --seed 000000000000002a
artpop-rust population query --id POPULATION_ID --columns initial_mass,LSST_i --limit 20
```

Flags and a full JSON request cannot ambiguously override each other: input files define the operation request; only documented execution/output flags may override them, and the resolved result records those overrides. Requests can be read from stdin with `--input -`. Batch inputs use a separate explicitly selected JSONL mode with one envelope per request and a defined fail-fast/continue policy.

### Catalog scenes

`artpop-rust example simulate.scene` gives a complete, offline request. Use `simulate.run` for a single synthesized population. Both operations share the observation, noise, PSF and RGB pipeline. In `simulate.scene`, supply `source` as a source artifact ID or an inline `source.catalog` request without the outer `schema_version`. These are two equivalent ways to specify a scene.

```json
{
  "geometry": {"width": 256, "height": 256, "pixel_scale_arcsec": 0.2},
  "rows": [
    {"x": 50, "y": 45, "mags": {"LSST_g": 19.3, "LSST_i": 18.8}},
    {"x": 121.4, "y": 102, "r_eff_arcsec": 1.2, "n": 2, "q": 0.6, "theta_deg": 28,
     "mags": {"LSST_g": 22, "LSST_i": 20.5}}
  ]
}
```

```json
{
  "geometry": {"width": 256, "height": 256, "pixel_scale_arcsec": 0.2},
  "csv": {"path": "field.csv", "magnitude_columns": {"LSST_g": "g", "LSST_i": "i"}}
}
```

```csv
x,y,r_eff_arcsec,n,q,theta_deg,g,i
50,45,0,1,1,0,19.3,18.8
121.4,102,1.2,2,0.6,28,22,20.5
```

- Use absolute pixel positions in the frame's coordinate convention. Every row needs total apparent magnitudes for the same bands. The default `magnitude_system` is AB. Include any redshift, attenuation or distance effects in those magnitudes. A numeric table may include extra columns such as redshift for your records.
- Omit `r_eff_arcsec` or set it to zero for points. A positive value is the semi-major half-light radius. Optional `n` defaults to 1, `q` (minor/major, supported range 0.05 to 1) to 1 and `theta_deg` (counterclockwise from +x) to 0. Repeat a center for components with different colors. Models are normalized over the full plane. Catalog profiles use pixel integration near the core under both coordinate conventions. Axis ratios below 0.05 are rejected because the narrow minor axis can defeat the bounded quadrature. Filter names are case sensitive outside documented aliases, so Johnson `R` and survey `r` are distinct.
- `outside` defaults to `retain_marked`. Off-frame points contribute no flux. Off-frame profiles can still light the frame. Use `drop` to remove whole catalog rows or `error` to reject outside centers. Use a padded field then crop if off-frame stars should contribute through the PSF.
- `execution.max_stars` bounds input rows, including smooth objects. Use CSV beyond the inline limit. `outputs.retain: []` avoids storing intermediate artifacts. Scene outputs can retain the source, PSFs and observations. Population CSV export is specific to `simulate.run`.
- For mixed populations, combine source IDs with `source.compose`. Match geometry and magnitude system. Common bands are retained under the first input's names, including recognized aliases such as `F062` and `Roman_F062`.

For more than 100 smooth profiles per band, `simulate.scene` reports `num_smooth_components` and `smooth_flux_in_frame` in place of a large per-object array. Retain observations and inspect their metadata for individual values.

### Field layers

Both `simulate.run` and `simulate.scene` accept a top-level `field` alongside an AB target with a pixel scale. Omitting it keeps the original scene. This [offline example](../examples/telescope-field.json) uses `deep`. For an open cluster try the following fragment.

```json
{
  "field": {
    "preset": "galactic",
    "stars_per_arcmin2": 250,
    "star_mag_range": [13, 23],
    "dust_av": 0.45,
    "dust_scale_arcsec": 46,
    "seed": 73
  }
}
```

| Field setting | No preset | `deep` | `galactic` |
| --- | --- | --- | --- |
| `stars_per_arcmin2` | 0 | 4 | 350 |
| `galaxies_per_arcmin2` | 0 | 85 | 0 |
| `star_mag_range` | [15, 25] | [15, 25] | [12, 23] |
| `galaxy_mag_range` | [20, 28] | [20, 28] | [20, 28] |
| `dust_av` (mag) | 0 | 0 | 0.6 |

Each density is the total in the specified magnitude range. Counts are rounded from density × area in square arcminutes, so small cutouts can yield zero objects. Magnitudes are bright and faint AB limits at 750 nm. Generated fields emit `ILLUSTRATIVE_FIELD`. They use uniform positions, rising number counts, single-temperature blackbody stellar colors and smooth galaxy continua with scattered Sérsic sizes and shapes. They approximate colors at the telescope pivots or known filter wavelengths. Use measured inputs or the [SkyPy generator](../skills/astro-scene-modeling/SKILL.md#optional-redshifted-field-generator) for redshift-dependent photometry. These priors omit clustering, lensing and selection effects.

For a measured overlay, supply a [numeric table](#catalog-scenes) in the target pixel coordinates, with `x,y`, optional shape columns and an apparent AB magnitude per observed band. This works directly with a resolved population. A CSV alone adds no random objects. It can also complement a generated field.

```json
{"field": {"csv": {"path": "neighbors.csv", "magnitude_columns": {"g": "mag_g", "r": "mag_r", "i": "mag_i"}}}}
```

The stars, galaxies and dust use independent random streams. The field seed defaults to `execution.seed`. Give `field.seed` as an unsigned integer to keep a fixed sky when varying detector noise. A positive `dust_av` sets the frame mean of a correlated lognormal screen. Its largest scale defaults to a third of the shorter side. The illustrative attenuation is `A(λ) = A_V (λ / 550 nm)^−1.35`. It affects the target, field and CSV together before PSF convolution. Sky and read noise are added later. Avoid counting extinction already in the photometry twice.

Inspect `result.stages.observations[].summary.field_flux_fraction_before_dust` to see how much of the in-frame light comes from the added field. This fraction counts stars and extended profiles before the shared extinction screen, PSF and noise. It includes measured neighbors. Stars supplied in `source.inline_stars` belong to the target. With no light the fraction is null. `FIELD_DOMINATES` lists bands where the field contributes more than 80%. A bright foreground star can legitimately trigger it. Check your target luminosity and bright magnitude limit.

The retained source and population exports refer to the target alone. The observation metadata and `result.stages.field` record the layer settings, wavelength order, counts, effective seed and CSV provenance. `system.estimate` reports generated counts, CSV row count and approximate additional working storage under `result.field`. The field has its own combined `max_stars` check, generated galaxies also respect the inline row limit, and the extinction screen requires one grid pixel per image pixel.

### Keeping a reproducible scene

Save the original request and the full response with `artpop-rust simulate scene --input scene.json > run.json`. Keep `resolved_request` for the applied defaults, `provenance` for the engine version, seed, RNG and data manifest IDs, and `artifacts` for retained products. For an inline CSV source, compare `result.stages.source.provenance.csv_sha256` across runs to catch changed input data. Save both input and output JSONL for batch jobs.

Keep a copy of the CSV, PSF files, filter curves and any external generator commands and seeds. If the request references an artifact, keep its store or the inputs and commands that built it. The response alone cannot reconstruct those dependencies.

For example, save a fitted kernel so you can compare the measured core and ray directions or use it from a fresh artifact store. Set `PSF_ID` to the returned `psf_artifact_id`.

```bash
artpop-rust artifact export --set artifact_id="$PSF_ID" --set format=json --set destination=psf.json
artpop-rust artifact export --set artifact_id="$PSF_ID" --set format=bundle --set destination=psf.bundle
artpop-rust --artifact-dir ./fresh-store artifact import --set format=bundle --set path=psf.bundle
```

The JSON manifest records direct input IDs, version, metadata and member checksums. The bundle includes the manifest and the artifact's own data. Check `result.declared_id_matches` after import. Export upstream artifacts separately if you need their contents.

### Displaying bright and faint structure together

Try `"preset":"balanced"` in either RGB operation, or `artpop-rust rgb --preset balanced`. It combines automatic dynamic range, PSF matching for chroma, softened highlights, and a neutral point from high-signal parts of the scene. Sharp bands still supply the luminance. The same adjustment is available separately as `"white_balance":{"kind":"scene"}` or `--wb scene`.

The neutral point uses 8 × 8 output-pixel apertures seen at more than six times the estimated aperture noise in **every** band. The brightest quarter of qualifying apertures (at least 32 when available) vote equally through their median flux fractions. At least eight apertures must qualify. Relative gains are limited to 0.4–2.5 before multiplying explicit scales. Read `white_balance_applied` and `effective_scales` in the RGB diagnostics. The preset limits the sum of the idealized Gaussian halo mask areas to 14% of the frame with `tame_halos.max_coverage`. This keeps crowded areas from losing most of their color. Set `disable_tame_halos: true` to bypass the masks. A neutral point can suppress genuine reddening. Use `galaxy` or `disable_white_balance: true` to preserve the input band ratios. These settings affect display only.

Set `auto_dynamic_range: true` in `image.rgb` or `outputs.rgb`, or use `artpop-rust rgb --auto-dynamic-range`. The renderer uses the measured sky noise and the 75th and upper 99.9th percentiles of significant pixels to jointly fit asinh Q and stretch. It excludes the single brightest pixel from the upper estimate and needs at least 64 significant pixels to adjust Q. When it increases Q, it also compresses color smoothly toward white near the display ceiling. This avoids a region of flat color around a bright center. The adjustment leaves calibrated flux, white balance and FITS planes unchanged.

Generated briefs and the catalog example opt in. Other requests keep the previous defaults. Explicit `q`, `stretch` or `auto_stretch: false` disable the adjustment. Inspect `diagnostics.resolved_q`, `resolved_stretch`, `auto_dynamic_range_applied` and `display_sky_rms_dn`. For quantitative comparisons, keep display settings fixed across frames.

### Telescope presets

Use `telescope` with `simulate.scene` for a catalog or stored source and with `simulate.run` for a stellar population. Start with an instrument, a list of AB bands ordered blue to red and an exposure per band. This example works with an empty cache, including in offline mode.

```json
{
  "schema_version": "1",
  "source": {
    "geometry": {"width": 201, "height": 201},
    "rows": [{"x": 100, "y": 100, "r_eff_arcsec": 2.1, "q": 0.7, "mags": {"g": 19.5, "r": 18.8, "i": 18.4}}]
  },
  "telescope": {"instrument": "Subaru_HSC", "filters": ["g", "r", "i"], "exposure_s": 300},
  "execution": {"seed": 42},
  "outputs": {"directory": "./output", "retain": [], "rgb": {"filename": "hsc.png", "preset": "galaxy"}}
}
```

With a preset, omitting `render` selects artificial imaging and output zero point 27. Presets use zero padding (`boundary: "fill"`) whenever the boundary is omitted, including when you set `render.kind`. Manual imaging retains the wrap default. Set `render.kind` to `ideal` for a noiseless flux image. Artificial imaging needs a positive exposure per band and an execution seed. For observed catalogs, stored sources and imported isochrones, short names select the unique matching column within the chosen camera. Use exact names for ambiguous columns. With an inline MIST selection the preset expands short names in the context of its camera. For example, `F606W` becomes `ACS_WFC_F606W` for ACS and `WFC3_UVIS_F606W` for UVIS. Rubin and HSC require lowercase survey letters and expand `g` to `LSST_g` and `hsc_g` respectively. The expanded names appear in the observation metadata and filenames. The same label on two cameras does not convert the photometry.

| Instrument | Available PSFs | Native arcsec/pixel | Model |
| --- | --- | --- | --- |
| `Roman_WFI` | F062 F087 F106 F129 F146 F158 F184 F213 | 0.11 | NASA GSFC K0V optical simulations at SCA02 (default), SCA09 and SCA18 centers |
| `JWST_NIRCam` | F070W F090W F115W F150W F150W2 F200W, F277W F322W2 F356W F444W | 0.0311, 0.063 | STScI WebbPSF G0V simulation, one wavefront, A1 short and A5 long |
| `HST_ACS_WFC` | F606W F814W | 0.05 | Empirical WFC2, post-SM4 |
| `HST_WFC3_UVIS` | F275W F336W F438W F555W F606W F814W | 0.04 | Empirical UVIS2 |
| `HST_WFC3_IR` | F105W F110W F125W F140W F160W | 0.13 | Empirical IR |
| `Rubin_LSST` | u g r i z y | 0.20 | Moffat seeing with four diffraction rays |
| `Subaru_HSC` | g r i z y | 0.168 | Analytic Moffat seeing |

`telescope.list` works offline. Its `bands` array includes detectors, native scales, AB zero points, pivot wavelengths, download sizes and the assumed observing conditions. Seven extra Hubble filters have calibration only (`psf_kind: null`). Supply your own PSF for these. For mixed NIRCam bands omit `detector` so the camera follows each band.

**Control the observing conditions**

- The default pixel scale for an inline source is the finest selected scale. Set `source.geometry.pixel_scale_arcsec` explicitly to choose a different common grid. A stored source keeps its own geometry and needs a scale. Resampling creates a common simulated grid. It does not reproduce a dither sequence, detector distortion, drizzle, correlated noise or changes in the PSF across a field.
- The preset converts AB magnitude to expected electrons with `exposure_s * 10^(0.4 * (zero_point_ab - magnitude))`. It assumes a single effective exposure per band. Roman uses 1.5 times minimum zodiacal light plus a thermal component. Other sky values and all read noises are illustrative. Override `telescope.sky_sb_mag_arcsec2`, `read_noise_electrons` and, for ground surveys, `seeing_fwhm_arcsec`. The circular seeing kernel has exponent 3.5 and extends at least 15 FWHM from the center to reduce visible cutoffs around bright stars. It uses 8× oversampling or adaptive quadrature for narrow cores.
- To change individual bands, use `observations` in place of `telescope.filters`. Per-observation settings take precedence over common exposure, sky and PSF choices. A shared top-level `psf` overrides the preset for every band without a local override. Use either `instrument` or `telescope` for calibration.

```json
{
  "telescope": {"instrument": "Roman_WFI", "exposure_s": 900, "detector": "SCA09", "rotation_deg": 35},
  "observations": [
    {"bandpass": "F062", "sky_sb_mag_arcsec2": 22.8},
    {"bandpass": "F184", "exposure_s": 1800}
  ]
}
```

**Use just the optics**

With manual calibration, add `"psf": {"kind":"reference","instrument":"JWST_NIRCam"}` at the top level or inside an observation. Both simulation paths and `observe.ideal` / `observe.artificial` bind the reference to the observed band and source scale. An explicit filter must match. Standalone `psf.build` requires the filter and defaults to native scale.

```bash
artpop-rust psf build --set kind=reference --set instrument=Roman_WFI --set filter=F062 \
  --set detector=SCA02 --set variant=extended --set rotation_deg=35
```

`variant: "native"` keeps the supplied finite support by default. Rotation is in degrees from +x toward +y. For new sampling or arbitrary rotation, the client uses an optical grid where available (8× Roman and 4× NIRCam), integrates overlapping pixels and returns a centered odd unit-sum kernel. The empirical Hubble ePSFs already include detector response. Their native values are redistributed by pixel overlap without adding another pixel response. Finer sampling cannot recover missing detail.

A reference kernel with too few core samples for the Gaussian fit reports `measured_fwhm_pixels: null` and `PSF_UNDERSAMPLED`. Its flux is still normalized. Point-source positions use the selected histogram convention, so subpixel shifts within a bin do not move a star. Asymmetric kernels may have a flux centroid offset from their centered peak.

For bright stars inspect the final stretch and check for `PSF_EDGE_VISIBLE`. For rotated native references the check follows the actual stamp boundary inside the padded grid. The optional space-only `variant: "extended"` fits a tapered halo and fixed-width rays on the unrotated detector grid before applying the requested angle. This adds extrapolated light and renormalizes the kernel. `PSF_WINGS_MODELED` flags this assumption. Check the fitted directions and flux or use [an explicit fit](#extending-a-finite-psf-stamp) for control over slopes and spike angles. For precision work use a PSF matched to the field, focus, spectrum and processing.

**Inspect the color image**

Check bright stars at full resolution. A straight cutoff in the outer halo calls for a larger PSF. A colored rim around a star can also come from unequal PSF widths across bands. For a mixed-channel deep field try `"rgb": {"filename":"field.png","preset":"galaxy","auto_dynamic_range":true,"psf_match_chroma":true,"desaturate_cores":0.65,"saturation":0.8}` inside `outputs`. If prominent diffraction spikes still show rings of color, try `"chroma_sigma":3.5` to `6` pixels with `"desaturate_cores":0.42`. Check nearby galaxies at full resolution because this smooths their fine color structure too. For a cluster dominated by one stellar population try `"disable_white_balance":true` to keep the input channel scaling. These display settings leave the detector images and FITS counts unchanged.

**Cache, verify and reproduce**

```bash
artpop-rust telescope list --format text --set instrument=JWST_NIRCam
artpop-rust telescope fetch --set instrument=JWST_NIRCam \
  --set 'filters=["F090W","F200W","F444W"]' --set psfs=both
artpop-rust --offline simulate scene --input examples/telescope-space.json
```

- A simulation fetches only the needed PSF arrays on first use. Zero points are compiled in. Ground PSFs need no downloads. `telescope.fetch` defaults to `psfs: "native"` and `curves: true`. Choose `both` for native and available optical grids, `none` for just curves, or `curves: false` for just PSFs. Use `result.catalog_artifact_id` as the `catalog` of an `instrument` with `kind: "filter_curves"`. These effective areas already include throughput and aperture. Leave efficiency at 1.
- The pinned [PSF release](https://github.com/johnnygreco/artpop-rust-mist-data/releases/tag/psf-v1-r1) includes the original FITS files. The [filter release](https://github.com/johnnygreco/artpop-rust-mist-data/releases/tag/filters-v1-r1) includes space curves. Explicit ground curve requests fetch pinned tables directly from Rubin and NAOJ. Both assume 1.2 airmasses. See the [sources and credits](https://github.com/johnnygreco/artpop-rust-mist-data/blob/psf-v1-r1/REFERENCES.md) and the per-entry index metadata.
- Files live under `<data-dir>/references/<release>/` independently of MIST and the artifact store. The client checks sizes and SHA-256 on download and on every cached read. A corrupt entry fails with `DATA_CORRUPT`. Remove only the reported file and fetch it again. A missing offline file raises `NETWORK_ERROR`. For internal mirrors, `ARTPOP_REFERENCE_MIRROR` replaces the GitHub release download base, preserving tags and checksums.
- Save the request, seed and response. `result.stages.telescope` records the applied calibration and sky. `result.stages.reference_psfs` records the actual PSFs, including sampling, detector, source, file hashes and any modeled wings, even with `outputs.retain: []`. `system.validate` checks compatibility and sizes without downloading.

When updating the embedded indexes, run `cargo test --workspace --test telescope -- --ignored` to check every download and curve integral, then exercise the cached kernels offline. Ordinary tests use two small release fixtures and never access the observatory services.

### Rubin diffraction and stacked exposures

By default, `Rubin_LSST` combines atmospheric seeing with four modeled diffraction rays. The [Rubin Observatory explanation](https://rubinobservatory.org/explore/rubin-basics/diffraction-spikes) shows why their colors and orientation can differ across stacked exposures. For a single exposure use `rotation_deg`. At zero rotation the first arm is 45° counterclockwise from +x. For several exposures use `spike_rotations_deg` with 1–128 equally weighted offsets in degrees. The offsets add to `rotation_deg`. A list applies to every preset-generated band. A partial map uses the default `[0]` for unlisted filters.

```json
{
  "telescope": {
    "instrument": "Rubin_LSST",
    "filters": ["g", "r", "i"],
    "exposure_s": 300,
    "spike_rotations_deg": {"g": [-13, -8], "r": [0, 5], "i": [13, 18]}
  }
}
```

These example angles are illustrative. Enter the **total** exposure per band. ArtPop averages the rotated rays before applying seeing, then computes a single effective exposure with one sky and read noise model. Repeated angles increase their weight. This approximation omits detector saturation, bleeding, ghosts, variation in seeing and rotation during each visit. Use measured PSFs and individual exposures when those effects matter.

The radial distribution uses the [LSST DESC imSim photon-shooting fit](https://github.com/LSSTDESC/imSim/blob/main/imsim/diffraction_fft.py). Its half-Cauchy width is 0.1109 Rubin pixels at 577.6 nm, scaled with filter pivot wavelength and inverse output pixel size. ArtPop integrates that profile into a linear, flux-conserving kernel for all sources. The central peak and wings therefore share the same photon budget. The Moffat seeing profile broadens the rays. They taper over the outer 20% of the radius to avoid abrupt ends. The radius is at least 30″ or 15 seeing FWHM, whichever is larger. At 0.2″ per pixel this normally produces a 301 × 301 PSF. `variant: "extended"` doubles the radius by default, or set an odd `extended_size_pixels` larger than the native stamp, up to 2047. Very bright or off-center stars can send flux outside the image.

Set `diffraction_spikes: false` and omit rotations and extensions to recover the original circular Rubin kernel. HSC retains circular seeing. Standalone and inline `kind: "reference"` Rubin PSFs accept the same controls with a single list of offsets. The response includes `model.diffraction.first_arm_angles_deg` modulo 90°, the radial width, wavelength and fraction retained before normalization. `telescope.list` identifies the bands with default spikes in `diffraction_spikes`.

### Stellar cluster examples

The [open cluster](../examples/rubin-cluster.json) uses the stacked Rubin example above. It sets `field.dust_av` to zero because the population already includes per-band extinction. The [dense bulge cluster](../examples/hubble-cluster.json) uses a King profile, a Kroupa IMF and a solar-scaled MIST v1.2 WFC3 grid. Here are the minimum data requests for both runs. The first Hubble run also downloads the three reference kernels. Allow about 276 MiB of download and 2 GiB of extracted storage for that WFC3 grid.

```bash
artpop-rust data fetch --set photometric_system=LSST --set rotation=0.4 --set 'alpha_enhancements=[0.0]' --set 'feh_values=[-0.25,0.0]'
artpop-rust simulate run --input examples/rubin-cluster.json
artpop-rust data fetch --set photometric_system=HST_WFC3 --set 'version="1.2"' --set rotation=0.4
artpop-rust simulate run --input examples/hubble-cluster.json
```

For Hubble, the [distance and strong reddening](https://iopscience.iop.org/article/10.1088/2041-8205/755/2/L32) and [core size](https://iopscience.iop.org/article/10.3847/1538-4357/aa7ed7) of Terzan 5 informed the example. It uses one illustrative 11.2 Gyr population at 5.9 kpc with a 0.26 pc core, 850,000 solar masses of present-day stars and remnants, and filter-specific extinction. Real Terzan 5 has multiple populations. The small additional dust screen represents extra foreground extinction. The per-band blur estimates are for processed images and the extended wings are modeled.

For another cluster, set the mass or integrated luminosity independently of the number of neighbors. Sample through the giant branch and below the turnoff when practical. This example uses a faint limit of F160W = 21.5 AB with `source.smooth_light: true`. Fainter stars contribute smooth light with the same spatial profile. Check convergence by going deeper. Compare calibrated count rates per square arcsecond in matched sky apertures before judging the RGB stretch. Divide `source_counts` by the exposure and pixel area. For a calibrated artificial `image` plane divide by `CALIB` first. Account for bad pixels, saturation, sky subtraction and aperture losses.

### Matching an observation

Space references represent one optical configuration. A mosaic or combined image may have wider stellar cores. Keep the native default for an unmodified reference. To match a processed observation, specify **either** an additional Gaussian sigma in final pixels **or** a target core FWHM in arcseconds. Both accept a number for all preset-generated PSFs or a partial filter map. Omitted bands and explicit PSF overrides keep their original kernels.

```json
{"telescope": {"instrument": "HST_ACS_WFC", "filters": ["F606W", "F814W"],
               "exposure_s": 2200, "blur_sigma_pixels": {"F606W": 0.5572, "F814W": 0.5300}}}
```

The example sigmas were fitted to one processed ACS field. They are **not universal camera corrections**. Estimate them from a star-rich 2D FITS image at a known angular scale. The optional helper fits unsaturated-looking compact peaks and the reference with the same circular Gaussian plus background. It prints a telescope fragment to stdout and measurements to stderr. Add the exposure separately. Match the scale of your simulation with `--output-scale` when resampling, particularly for mixed NIRCam channels.

```bash
uv run skills/astro-scene-modeling/scripts/match_psf.py --instrument HST_ACS_WFC \
  --band F606W=blue.fits --band F814W=red.fits --scale 0.05 \
  --region 50 50 500 1000 > telescope.json
```

To reproduce this calibration, save the Hubble Legacy Archive [F606W](https://hla.stsci.edu/cgi-bin/fitscut.cgi?red=hst_10503_20_acs_wfc_f606w&RA=12.34165&Dec=-18.07464&size=1100&format=fits) and [F814W](https://hla.stsci.edu/cgi-bin/fitscut.cgi?red=hst_10503_21_acs_wfc_f814w&RA=12.34165&Dec=-18.07464&size=1100&format=fits) cutouts of ESO 540-030 as `blue.fits` and `red.fits`. The example fits the left half of the central 50″. In the right half, the median F606W core was 0.112″. On a simulated dwarf it went from 0.080″ to 0.108″ after matching. The two fields have different stars. Compare the full distribution of widths as well as the median.

The rectangle uses zero-based array indices `x y width height`. Choose a calibration region and check a separate region or exposure. Use `--hdu` for a science extension. The helper requires eight usable peaks and a broader measured core. Blends and saturation can bias the result. A single blur cannot reproduce spatial variation. For a measured PSF with distinct asymmetry or wings supply the actual kernel.

Alternatively set `"target_fwhm_arcsec":0.115`. This uses ArtPop’s own peak-centered circular Gaussian fit, with no background, on samples above 15% of peak within up to 17 × 17 pixels, with a moment fallback. This width can differ from a stellar fit on a noisy image. The target is limited to 16 output pixels and half the stamp width. `TARGET_UNREACHABLE` flags a failed match, including a narrower target. There is no sharpening. Inspect `pre_blur_fwhm_arcsec`, `measured_fwhm_arcsec`, `applied_blur_sigma_pixels` and `blur_retained_fraction` in `stages.reference_psfs[].psf`.

The small empirical Hubble ePSFs have tapered edges, so their extended variant fits only a circular halo. Native structure is preserved in the core. For measured ray directions, use `psf.transform` with `extend.spike_angles_deg`.

For longer modeled Roman or Webb rays, combine `"variant":"extended"` and `"extended_size_pixels":699` on a space telescope. Choose an odd side longer than every resampled stamp, at most 2047 before rotation. The extension extrapolates the measured halo and spike directions. Its outer light is modeled. Matching runs after rotation and extension, before exposure simulation, and renormalizes the kernel. Standalone and inline `kind: "reference"` accept the same controls with scalar matching values.

### Choosing a PSF

For ground-based seeing, try `{"kind":"moffat","fwhm":{"value":0.7,"unit":"arcsec"},"mode":"oversample","factor":5}`. Center sampling remains the default for Gaussian and Moffat profiles. If you see `PSF_UNDERSAMPLED` below 2.5 pixels FWHM, use `oversample` or `integrate`. Oversampling uses width × height × factor² profile evaluations with a limit of 500 million. The kernel and sampling grids must fit the memory budget.

For an idealized telescope, use an inline PSF like this one. Supply a separate PSF on each observation when wavelength changes. Standalone diffraction `psf.build` needs `pixel_scale_arcsec` while inline kernels inherit the image scale.

```json
{"kind":"diffraction","diameter_m":2.4,"wavelength_nm":800,"obscuration":0.3,
 "strut_angles_deg":[0,90,180,270],"strut_width_fraction":0.01,
 "jitter_sigma_arcsec":0.01,"width":71,"height":71}
```

Use either `wavelength_nm` or a bundled `filter` such as `LSST_i` for its effective wavelength. The default is an unobstructed aperture, zero jitter and a 41×41 stamp. Obscuration is a diameter ratio. Each strut extends radially from the center at an angle in degrees counterclockwise from +x and produces a perpendicular pair of spikes. Opposite struts share a spike axis. Width is a fraction of pupil diameter. Legacy `spider_vanes` counts individual decorative rays.

The diffraction model integrates square pixels and optional per-axis Gaussian jitter. It assumes monochromatic light and a circular primary. Use `psf.import` with a measured or instrument-specific kernel for broadband, segmented, aberrated or field-dependent optics. Match detector scale before rendering. Increase the odd stamp dimensions for `PSF_TRUNCATED` (under 95% enclosed) or `PSF_EDGE_VISIBLE` (estimated peak point-source signal on the kernel boundary reaches the background RMS). The latter is a heuristic for noisy images and excludes diffuse light. `boundary: "fill"` avoids frame wraparound but cannot recover cropped PSF wings.

### Extending a finite PSF stamp

When a bright point source shows a square edge, use a larger measured PSF if available. For a rendering approximation, pass the artifact ID of a smaller centered kernel to `psf.transform` and opt into `extend`. The default transform leaves the outer light alone.

```bash
artpop-rust psf transform --set psf="$PSF_ID" --set 'extend={"size":255}'
```

| Native 63×63 stamp | Extended 255×255 stamp |
| --- | --- |
| ![A bright simulated star with a sharp square boundary](images/wfi_native.png) | ![The same star with a modeled halo and twelve narrow diffraction spikes](images/wfi_extended.png) |

Both simulations use the [Roman WFI02 example](../skills/observatory-roman-wfi/SKILL.md) with NASA GSFC kernels binned by eight to 0.11″/pixel. Stars have AB magnitudes 13.4 and 20 in all three bands. Exposures are 3600 s in F062, F106 and F184 with sky brightnesses 22.8, 22.5 and 22.2 mag/arcsec² respectively. Both use seed 42, the galaxy preset, disabled white balance, Q = 12 and stretch = 0.6. The extended kernels put 1.4%, 1.1% and 3.1% of their total power outside the original square.

- `extend.size` gives the odd output side in detector pixels, larger than the input and at most 2047. Blur, binning and cropping happen first. The resulting stamp must be square, odd, at least 17 pixels wide, nonnegative, centered on its peak and have measurable outer light.
- The model samples annular medians between 60% and 90% of the input half-width and fits the transverse profile of each detected ray above that halo. The halo falls as r⁻³ and spikes as r⁻² at fixed width. Set `halo_slope` and `spike_slope` inside `extend` to change the positive exponents (maximum 12).
- Automatic detection looks for narrow angular peaks. Set `spike_angles_deg` to individual **ray** directions in degrees counterclockwise from +x toward +y, each in [0, 360). For example, `[0,90,180,270]` specifies four rays. Pass `[]` for a halo alone. Up to 32 rays are supported.
- The core keeps its relative intensities within 72% of the input half-width. A cosine blend reaches the modeled profile at the original radius. The final 12% of the output radius fades to zero, limited to the added radius. Normalization follows extension and defaults to unit sum.
- Inspect `result.extension` or the PSF artifact metadata for the fitted angles, fitting range, slopes, taper width and `outside_input_fraction`. The `PSF_WINGS_MODELED` warning identifies extrapolated light. Check the fade at the final stretch because the boundary test cannot detect a taper that starts above the sky noise. Validate the model against a larger instrument kernel before using it for photometry.

## 5. CLI behavior

### Preflight and parallel batches

Send one JSON object per line, optionally with an `id` that is echoed in the output envelope.

```json
{"id":"star-1","operation":"source.catalog","request":{"geometry":{"width":64,"height":64,"pixel_scale_arcsec":0.2},"rows":[{"x":32,"y":32,"mags":{"LSST_r":21}}]}}
```

Run `artpop-rust batch --validate --input jobs.jsonl` to check every line via `system.validate` without producing artifacts. Preflight can inspect existing inputs and catch invalid bands, catalog rows and known sampling-grid limits. It cannot create dependencies for later lines or guarantee that all runtime costs fit. Run independent jobs with `artpop-rust batch --jobs 8 --input jobs.jsonl`. Results stay in input order. By default the first reported error stops output and returns a nonzero status. In-flight jobs may finish. Add `--continue-on-error` to report every line and still exit nonzero on failure.


- Default stdout is one JSON result for an operation. `--format text` opts into a human summary. Progress, tracing, dependency notices, and diagnostic logs go to stderr. No ANSI color in machine output.
- `--help`/`--version` are intentional text commands. In JSON operation mode, parser/validation failures use a JSON error envelope and a stable exit code.
- Exit codes: 0 completed/accepted, 2 syntax/schema/domain validation, 3 missing/unavailable data, 4 resource/deadline limit, 5 I/O/network failure, 6 numerical failure, 7 job-state conflict, 130 cancellation. Internal unexpected failures use 1 with a trace/request ID.
- Default operations run in the foreground and retain completed artifacts. Ctrl-C requests cooperative cancellation and returns only committed artifacts. Output writes use atomic staging; existing files are not overwritten unless explicitly requested.
- Job submission from a short-lived CLI requires a configured long-lived worker (`worker serve`, local IPC or configured service endpoint). Do not return an asynchronous job and then kill its only worker by exiting the process.
- Release binaries target Linux/macOS/Windows; scientific behavior is shared. Local worker IPC can use platform-native channels behind the same Rust API.

## 6. MCP behavior

Use the official Rust SDK with stdio as the required first transport. Streamable HTTP is an optional deployment transport after its access-control and dependency gates pass; all scientific functionality is already exposed over stdio. As checked on the analysis date, the latest specification resolves to **2026-07-28** and the official Rust SDK documents support for it plus 2025-11-25 and earlier. Pin and test the revisions actually supported by the release. [MCP specification](https://modelcontextprotocol.io/specification/2026-07-28), [Rust SDK](https://github.com/modelcontextprotocol/rust-sdk)

Do not hand-roll a newline JSON server and label it MCP. Use SDK discovery, version/capability negotiation, tool listing/calls, cancellation, and resource handling for the negotiated revision. In particular, do not hard-code only a historical initialization/session model when supporting newer revisions. Test legacy initialization for clients on older supported revisions and current discovery/negotiation separately.

Each operation appears with strict inputSchema and outputSchema, a concise scientific description, and realistic annotations. Catalog inspection is read-only; artifact-producing tools write local state; fetch is network-capable; overwrite/delete behavior is never described as read-only. An idempotent calculation may still create a cache artifact, so annotations must reflect actual effects.

Use `structuredContent` for the result envelope, accompanied by compact compatible text content. Return file/image resources as resource links and optionally a small requested inline PNG preview. Application validation/numerical/data errors are tool execution failures with `isError: true`; malformed protocol requests use protocol errors. This preserves actionable scientific error details for agents. [Tools specification](https://modelcontextprotocol.io/specification/2026-07-28/server/tools)

Required resource URI patterns:

```text
artpop://capabilities
artpop://schemas/{operation}/{schema_version}
artpop://datasets/{dataset_id}/manifest
artpop://artifacts/{artifact_id}/manifest
artpop://artifacts/{artifact_id}/preview
artpop://jobs/{job_id}/status
```

Large binary members are exported/read through bounded service operations, not embedded wholesale into a resource response. Handles identify durable artifacts/jobs and do not rely on connection-local state. Default retention is until explicit deletion or a configured, advertised retention policy; a response reports expiry where applicable. Unknown/expired handles return typed errors.

Support progress and cancellation through the SDK where the client/revision supports them. Stable `job.*` operations remain the portable fallback. Protocol task extensions can map onto those same jobs when negotiated, but are not necessary to access long-running computations. Avoid elicitation for predictable missing parameters; return the validation error with an example correction.

No simulation needs a callback into an LLM or a model-sampling permission. The server is a scientific tool executor. Optional prompt templates for “build a mock galaxy” or “compare populations” may be added without becoming part of the numerical execution path.

Stdio stdout is reserved exclusively for protocol messages. The server never reads unrelated local files: configured data/artifact/import roots bound its file access. HTTP deployments must authenticate artifact/job access and do not expose arbitrary host paths. These are service design requirements, not extra user confirmation steps in the normal scientific workflow.

## 7. Jobs, retries, and state

Job states are `queued`, `running`, `succeeded`, `failed`, `cancelled`, and `interrupted`. Persist resolved requests and state transitions in the artifact/job store. On restart, mark unfinished non-resumable work interrupted; only advertise resume for stages with tested checkpoints. Do not claim that persisting a job ID makes partially generated RNG/catalog state resumable.

Idempotency keys bind to canonical request hashes. Reusing a key with the same request returns its existing job/result; reusing it with a different request returns `IDEMPOTENCY_CONFLICT`. A download uses a dataset lock and atomic publication. Rendering uses immutable inputs and new output IDs, allowing safe retry after a client disconnect. Job cancellation checks at bounded stages/chunks and never publishes a half-written completed artifact.

Rate/memory/concurrency limits come from service configuration and can be tightened per request. CLI/MCP users see the same limits. A request to increase limits beyond the service configuration fails explicitly.

## 8. Error contract

Example:

```json
{
  "schema_version": "1",
  "status": "error",
  "operation": "source.build",
  "request_id": "req-example",
  "error": {
    "code": "INVALID_PARAMETER",
    "message": "Sersic index must be greater than zero.",
    "path": "/spatial_model/n",
    "details": {"received": 0, "exclusive_minimum": 0},
    "retryable": false
  }
}
```

Stable code families: `INVALID_PARAMETER`, `UNKNOWN_FILTER`, `MISSING_ZEROPOINT`, `UNIT_MISMATCH`, `SHAPE_MISMATCH`, `DATA_MISSING`, `DATA_CORRUPT`, `MODEL_ALIGNMENT`, `OUT_OF_DOMAIN`, `ZERO_WEIGHT_GRID`, `NONFINITE_VALUE`, `RESOURCE_LIMIT`, `NUMERICAL_CONVERGENCE`, `UNSUPPORTED_FORMAT`, `ARTIFACT_NOT_FOUND`, `IO_ERROR`, `NETWORK_ERROR`, `CANCELLED`, `JOB_NOT_READY`, `IDEMPOTENCY_CONFLICT`, and `INTERNAL_ERROR`. Include retryability, affected parameter/artifact, and available alternatives where useful. Never expose a panic traceback as the only explanation.

## 9. Interface acceptance gates

A release claiming full CLI/MCP coverage must demonstrate:

1. Every operation in this catalog has an implemented request schema, executor, and two adapter routes.
2. Every declaration in the coverage ledger maps to a supported operation/parameter or an explicit language-specific replacement with a tested workflow.
3. The same request through CLI and MCP produces the same scientific manifest/content digest, excluding transport metadata and timing.
4. The example simulation runs offline after explicit data setup and produces usable FITS, previews, and queryable catalogs.
5. Error codes/paths, pagination, missing data, cancellation, idempotent retries, and artifact retention behave consistently in both adapters.

Schemas are to be generated and snapshot-tested from Rust types during implementation. The examples and tables here define the intended contract; they are not a claim that executable JSON Schema files or MCP tools have already been built.
