---
name: observatory-roman-wfi
description: Work with original Roman WFI detector products, custom sampling, coadds or comparisons to observed images requiring manual calibration.
---

For routine simulations start with `artpop-rust telescope --help` and use the advertised Roman reference optics. Check detector, filter, PSF provenance and cache state. Use `artpop-rust simulate --help` and the action's field help for calibrated output units.

If the original products are required, run `python3 scripts/fetch_roman_kit.py --help` from this installed skill's directory. Record the selected SCA, product identifiers and checksums. Match effective area and detector sampling to that SCA. Integrate an oversampled PSF over detector pixels once. Avoid applying pixel response again to a detector-sampled stamp.

For coadds match the final pixel scale, orientation, exposure weighting and resampling kernel. Account for correlated noise. Match backgrounds, photometric units and aperture corrections before comparing fluxes. Verify recovered flux at more than one scale.

Use `artpop-rust psf --help` for kernel transforms. The scene skill's optional stellar fitter estimates center and background. The Rust width estimate assumes a centered, background-subtracted kernel. Compare on a common clean stamp and inspect residual wings before interpreting a width match.
