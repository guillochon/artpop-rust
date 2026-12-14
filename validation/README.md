# Validation

## Offline CLI and MCP checks

From the repository root, use Python 3.11 and the [validation dependencies](requirements.txt). The [agent workflow checks](agent_workflows.py) exercise discovery, skill commands, preflight, rendering and replay without a Python ArtPop checkout.

```sh
python3 -m pip install -r validation/requirements.txt
cargo build --release --locked
python3 validation/agent_workflows.py --check
```

## Python reference comparisons

The parity and benchmark suites import ArtPop 0.1.2 from the sibling `../ArtPop/src` checkout. Use the revision pinned by [CI](../.github/workflows/ci.yml). Pass `--require-rust` so a missing Rust binary fails the run.

## Suites

| File | Contents |
| --- | --- |
| [`harness.py`](harness.py) + [`test_e2e.py`](test_e2e.py) | Five end-to-end workflows run by both backends on shared inputs (CSV catalog, isochrone, weights), plus four comparator self-tests that must reject deliberately corrupted outputs. |
| [`test_extended_parity.py`](test_extended_parity.py) | Compares deterministic functions value by value and samplers statistically. |
| [`benchmark.py`](benchmark.py) | Fresh-process timing of the five workflows at 100,000 stars, recording RSS and system load per sample. |
| [`scale_cases.py`](scale_cases.py) + [`scale_benchmark.py`](scale_benchmark.py) | Larger equivalent workflows (1M-star SSP, 1M-star Sérsic ideal image, 2047² detector image, 10M-star histogram, MIST mass-normalized cutoff population, and a fully sampled 1e7 Msun MIST population of about 23 million stars) with statistical cross-checks. |

### End-to-end workflows

| Case | Path | Comparison |
| --- | --- | --- |
| `histogram` | CSV positions → unit-weight histogram (legacy bins) → FITS | Exact array equality |
| `ideal` | Catalog → source → Moffat PSF → ideal image (wrap) → FITS | Relative L1 ≤ 1e-9, per-pixel rtol 1e-9; flux conservation |
| `detector` | Catalog → instrumental imager → sky, Poisson, read noise → three FITS planes | Exact sky/calibration; standardized-residual moments |
| `population` | Isochrone CSV → count-normalized SSP → stellar CSV + photometry | Rust masses re-interpolated by ArtPop; remnant mass and flux/SBF accounting; two-sample KS on masses |
| `grid` | 7×7 asymmetric weights → probability grid → positions | Bounds, integer centers, zero-weight exclusion, chi-square |

### Extended checks

- IMF integrals and weights for all presets plus a custom broken power law, and SSP magnitudes, SBF, colors, mean mass, and surviving mass. Both are compared against ArtPop and against an independent 50-digit mpmath oracle.
- Magnitude limits, all-roots magnitude inversion, and every SciPy `interp1d` kind.
- All four PSF modes for Gaussian and Moffat profiles, and wrap/fill convolution (direct and FFT) against `astropy.convolution.convolve_fft`.
- Sérsic and Plummer smooth amplitudes; physical LSST counts, calibration, and sky at two pixel scales; the instrumental-zero-point sky correction (D04).
- All 164 filter properties and every AB/Vega/ST zero-point offset; custom filter curves against `FilterSystem`.
- Sample fractions, stars per pixel, MIST selection (bit-for-bit, on- and off-grid [Fe/H]), and Sérsic/Plummer position distributions (KS).
- Mag-limited population total and SBF magnitudes across seeds.

## Run the reference suites from the repository root

```bash
# Set MIST_PATH to an existing grid directory to include MIST comparisons.
export ARTPOP_PARITY_DATA_DIR=$(mktemp -d)
python -m pytest validation -q --require-rust --rust-bin ./target/release/artpop-rust
python validation/benchmark.py --backend both --rust-bin ./target/release/artpop-rust --work-dir /tmp/bench --report bench.json --count 100000 --repeat 5 --warmup 1
python validation/scale_benchmark.py --rust-bin ./target/release/artpop-rust --work-dir /tmp/scale --report scale.json --repeat 3 --warmup 1
```

The [historical evidence](../docs/evidence/README.md) and [benchmark results](../docs/BENCHMARK_RESULTS.md) describe the initial port.

## Rust adapter

`RustCli` in [`harness.py`](harness.py) runs `artpop-rust invoke OPERATION --input request.json --artifact-dir artifacts` and requires a single `status="completed"` envelope with exactly one artifact of the expected kind. Request files and raw stdout/stderr are kept for every call. Numeric comparisons always use exported FITS/CSV products. The adapter never falls back to Python.

Statistical thresholds are fixed in advance and conservative (p > 1e-8 for single tests, 6σ for scale realizations). Stochastic outputs are never compared sample-by-sample, because rust-v1 deliberately uses its own random streams.

The `mist_full_1e7` scale case is the compute-bound reference: without a magnitude cutoff ArtPop draws about 2.3e7 stars in mass batches and interpolates nine columns for each, which takes it about 20 s on the analysis VM, so the comparison measures NumPy/SciPy work rather than interpreter start-up. Both backends overshoot the target mass by up to one whole batch (5%), so its check compares the mean flux per star against the realization scatter predicted from the MIST isochrone's flux moments (about 0.4% in g and 0.6% in i at that size) rather than total magnitudes.
