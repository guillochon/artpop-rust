//! Optional Gaussian matching on the final detector grid. All widths here are
//! from the same peak-centered core fit used by psf.transform.
use super::Reference;
use crate::Ctx;
use artpop_core::{
    error::{Error, ErrorCode, Result, require_nonnegative, require_positive},
    image::Image,
    psf::{center_crop, gaussian_blur, measure_gaussian_fwhm_pix},
};
use serde_json::{Value, json};

const FIT_TOLERANCE_PIXELS: f64 = 0.001;
const FIT_ITERATIONS: u64 = 20;
const MAX_BLUR_OPERATIONS: u64 = 500_000_000;

impl Reference {
    pub(super) fn check_matching(&self, side: usize, scale: f64, budget: u64) -> Result<()> {
        let (sigma_bound, path) = match (self.blur_sigma_pixels, self.target_fwhm_arcsec) {
            (None, None) | (Some(0.), None) => return Ok(()),
            (Some(_), Some(_)) => {
                return Err(Error::invalid("/target_fwhm_arcsec", "Choose blur_sigma_pixels or target_fwhm_arcsec."));
            }
            (Some(sigma), None) => {
                require_nonnegative(sigma, "/blur_sigma_pixels", "Blur sigma")?;
                (sigma, "/blur_sigma_pixels")
            }
            (None, Some(target)) => {
                require_positive(target, "/target_fwhm_arcsec", "Target FWHM")?;
                let pixels = target / scale;
                if !(pixels > 0. && pixels <= 16.) {
                    return Err(Error::invalid(
                        "/target_fwhm_arcsec",
                        "The core fit requires a target in (0, 16] output pixels. For wider kernels use blur_sigma_pixels.",
                    ));
                }
                (pixels.max(1.), "/target_fwhm_arcsec")
            }
        };
        if sigma_bound > side as f64 / 2. {
            return Err(Error::invalid(path, "Requested width exceeds half the PSF stamp. Use a larger stamp."));
        }
        // gaussian_blur uses input, temporary and output planes and a 1D
        // kernel truncated at 5 sigma. Bound work as well as allocations.
        let taps = 2 * ((5. * sigma_bound).ceil() as u64).max(3) + 1;
        let pixels = (side * side) as u64;
        let core = if self.target_fwhm_arcsec.is_some() { fit_side(side, sigma_bound).pow(2) as u64 } else { 0 };
        let bytes = ((3 * pixels).max(pixels + 3 * core) + taps) * size_of::<f64>() as u64;
        let work = 2 * (pixels + FIT_ITERATIONS * core) * taps;
        if bytes > budget || work > MAX_BLUR_OPERATIONS {
            return Err(Error::new(ErrorCode::ResourceLimit, "PSF blur exceeds the memory or convolution work limit.")
                .at(path)
                .with_details(json!({"required_bytes":bytes,"max_memory_bytes":budget,
                    "operation_bound":work,"max_operations":MAX_BLUR_OPERATIONS})));
        }
        Ok(())
    }

    pub(super) fn match_kernel(&self, ctx: &Ctx, mut k: Image, scale: f64, meta: &mut Value) -> Result<(Image, f64)> {
        let native = measure_gaussian_fwhm_pix(&k);
        if self.blur_sigma_pixels.is_none() && self.target_fwhm_arcsec.is_none() {
            return Ok((k, native));
        }
        let target = self.target_fwhm_arcsec.map(|t| t / scale);
        let sigma = match target {
            Some(t) if t > native => fit_sigma(&k, native, t)?,
            _ => self.blur_sigma_pixels.unwrap_or(0.),
        };
        meta["pre_blur_fwhm_arcsec"] = json!((native > 0.).then_some(native * scale));
        meta["applied_blur_sigma_pixels"] = json!(sigma);
        meta["target_fwhm_arcsec"] = json!(self.target_fwhm_arcsec);
        // Below this cutoff all off-center weights round to zero. Avoid
        // computing 0 * infinity for a subnormal squared sigma.
        let mut achieved = native;
        if sigma >= 0.025 {
            k = gaussian_blur(&k, sigma)?;
            let sum = k.sum();
            meta["blur_retained_fraction"] = json!(sum);
            for v in &mut k.data {
                *v /= sum;
            }
            achieved = measure_gaussian_fwhm_pix(&k);
            if sum < 0.99 {
                ctx.warn(
                    "PSF_TRUNCATED",
                    format!("Only {:.2}% of the blurred PSF fits in the stamp before normalization.", 100. * sum),
                );
            }
        } else {
            meta["blur_retained_fraction"] = json!(1.);
        }
        if let Some(t) = target
            && (achieved == 0. || (achieved - t).abs() > FIT_TOLERANCE_PIXELS)
        {
            ctx.warn("TARGET_UNREACHABLE", format!(
                "Could not match the requested {:.5} arcsec core FWHM for {}. Gaussian blur cannot sharpen the PSF and the sampled fit can be discontinuous. Inspect measured_fwhm_arcsec.",
                t * scale, self.filter.as_deref().unwrap_or_default()
            ));
        }
        Ok((k, achieved))
    }
}

// A fit uses up to 8 pixels around the peak. Include an allowance for a
// shifted peak and the full 5-sigma blur support. Only the last convolution
// needs to traverse the potentially very large extrapolated wings.
fn fit_side(side: usize, max_sigma: f64) -> usize {
    (2 * (8 + 2 + (5. * max_sigma).ceil() as usize) + 1).min(side)
}

fn fit_sigma(k: &Image, native: f64, target: f64) -> Result<f64> {
    let (mut lo, mut hi) = (0., target.max(1.));
    let side = fit_side(k.width, hi);
    let core = center_crop(k, side, side)?;
    // The fit threshold changes the sample set as sigma changes. Keep the
    // closest measurable trial, including the unmodified PSF, across jumps.
    let mut best = 0.;
    let mut error = if native > 0. { target - native } else { f64::INFINITY };
    for _ in 0..FIT_ITERATIONS {
        let sigma = (lo + hi) * 0.5;
        let width = measure_gaussian_fwhm_pix(&gaussian_blur(&core, sigma)?);
        if width > 0. && (width - target).abs() < error {
            best = sigma;
            error = (width - target).abs();
            if error <= FIT_TOLERANCE_PIXELS {
                break;
            }
        }
        if width < target {
            lo = sigma;
        } else {
            hi = sigma;
        }
    }
    // An undersampled input gives no baseline for claiming an improvement.
    if native == 0. && error > FIT_TOLERANCE_PIXELS {
        return Ok(0.);
    }
    Ok(best)
}
