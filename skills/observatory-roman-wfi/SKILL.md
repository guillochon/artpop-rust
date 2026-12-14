---
name: observatory-roman-wfi
description: Work with original Roman WFI detector products, custom sampling, coadds or comparisons to observed images requiring manual calibration.
---

For routine simulations start with `artpop-rust telescope --help` and use the advertised Roman reference optics. Check detector, filter, PSF provenance and cache state. Use `artpop-rust simulate --help` and the field help for calibrated output units.

For original products record the data release. If the optional companion scripts are available locally, check `python3 scripts/fetch_roman_kit.py --help` in the skill directory. Record the selected SCA, product identifiers and checksums. Match effective area and detector sampling to that SCA. Integrate an oversampled PSF over detector pixels once. Avoid applying pixel response again to a detector-sampled stamp.

For coadds match the final pixel scale, orientation, exposure weighting and resampling kernel. Account for correlated noise. Match backgrounds, photometric units and aperture corrections before comparing fluxes. Verify recovered flux at more than one scale.

Use `artpop-rust psf --help` for kernel transforms. The Rust width estimate assumes a centered, background-subtracted kernel. Compare on a common clean stamp and inspect residual wings before interpreting a width match.
