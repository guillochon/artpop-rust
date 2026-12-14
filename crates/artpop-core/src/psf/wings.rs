//! Empirical continuation of finite PSF stamps. The fitted outer light is an
//! approximation for rendering, not a measurement of the instrument response.
use crate::error::{Error, ErrorCode, Result};
use crate::image::Image;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::f64::consts::{PI, TAU};

fn three() -> f64 {
    3.0
}
fn two() -> f64 {
    2.0
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Extension {
    /// Odd output side in final detector pixels, larger than the input and at most 2047.
    pub size: usize,
    /// Positive exponent in the circular halo intensity r^(-halo_slope), default 3.
    #[serde(default = "three")]
    pub halo_slope: f64,
    /// Positive exponent in spike intensity r^(-spike_slope), default 2.
    #[serde(default = "two")]
    pub spike_slope: f64,
    /// Individual rays in degrees counterclockwise from +x. Omit for automatic
    /// detection, or give an empty array for a circular halo without spikes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spike_angles_deg: Option<Vec<f64>>,
}

#[derive(Debug, Serialize)]
pub struct ExtensionInfo {
    pub spike_angles_deg: Vec<f64>,
    pub automatic_detection: bool,
    pub halo_slope: f64,
    pub spike_slope: f64,
    pub fit_radii_pixels: [usize; 2],
    pub preserved_radius_pixels: f64,
    pub taper_pixels: f64,
    pub input_sum: f64,
    /// Fraction of output power outside the original square stamp.
    pub outside_input_fraction: f64,
}

const MAX_RAYS: usize = 32;

impl Extension {
    pub fn validate(&self, side: usize, height: usize, max_bytes: u64) -> Result<()> {
        if self.size <= side || self.size.is_multiple_of(2) {
            return Err(Error::invalid("/size", "Use an odd side larger than the input PSF."));
        }
        if self.size > 2047 || (self.size * self.size * size_of::<f64>()) as u64 > max_bytes {
            return Err(Error::new(
                ErrorCode::ResourceLimit,
                "Extended PSF exceeds 2047 pixels per side or max_memory_bytes.",
            )
            .at("/size"));
        }
        if side != height || side < 17 || side.is_multiple_of(2) {
            return Err(Error::invalid("", "Wing fitting needs a centered odd square PSF of at least 17×17 pixels."));
        }
        for (slope, path) in [(self.halo_slope, "/halo_slope"), (self.spike_slope, "/spike_slope")] {
            if !(slope > 0.0 && slope <= 12.0) {
                return Err(Error::invalid(path, "Use a positive power-law exponent no larger than 12."));
            }
        }
        if let Some(angles) = &self.spike_angles_deg {
            if angles.len() > MAX_RAYS || angles.iter().any(|a| !(0.0..360.0).contains(a)) {
                return Err(Error::invalid("/spike_angles_deg", "Give at most 32 ray directions in [0, 360) degrees."));
            }
            for (i, angle) in angles.iter().enumerate() {
                if angles[..i].contains(angle) {
                    return Err(Error::invalid("/spike_angles_deg", "Each ray direction must be distinct."));
                }
            }
        }
        Ok(())
    }

    pub fn apply(&self, input: &Image, max_bytes: u64) -> Result<(Image, ExtensionInfo)> {
        self.validate(input.width, input.height, max_bytes)?;
        let mid = input.width / 2;
        let peak = input.get(mid, mid);
        // Overlap resampling can leave a flat-topped peak a few ulps above
        // the central value. Keep rejecting genuinely off-center kernels.
        let ceiling = peak * (1.0 + 32.0 * f64::EPSILON);
        if !peak.is_finite() || peak <= 0.0 || input.data.iter().any(|&v| !(0.0..=ceiling).contains(&v)) {
            return Err(Error::invalid("", "Use an unsigned square PSF with its peak at the center."));
        }
        // Sample well inside the last detector pixel, where the delivered
        // stamp may already have been resampled, blurred or windowed.
        let radius = mid as f64;
        let start = (radius * 0.60).ceil() as usize;
        let end = (radius * 0.90).round() as usize;
        let reference = 0.5 * (start + end) as f64;
        let n = ((TAU * reference * 5.).ceil() as usize).clamp(360, 8192);
        let step = TAU / n as f64;
        let mut angular = vec![0.; n];
        let mut halo_levels = Vec::new();
        let mut rings = Vec::new();
        for r in start..=end {
            let r = r as f64;
            let mut ring: Vec<_> = (0..n)
                .map(|i| {
                    let (s, c) = (i as f64 * step).sin_cos();
                    sample(input, c * r, s * r)
                })
                .collect();
            let weight = (r / reference).powf(self.spike_slope) / (end - start + 1) as f64;
            for (a, v) in angular.iter_mut().zip(&ring) {
                *a += v * weight;
            }
            let background = *ring.select_nth_unstable_by(n / 2, f64::total_cmp).1;
            halo_levels.push(background * (r / reference).powf(self.halo_slope));
            rings.push((r, background, weight));
        }
        let half = halo_levels.len() / 2;
        let halo = *halo_levels.select_nth_unstable_by(half, f64::total_cmp).1;
        let mean_halo: f64 = rings.iter().map(|(_, background, weight)| background * weight).sum();
        for intensity in &mut angular {
            *intensity -= mean_halo;
        }
        let angles = match &self.spike_angles_deg {
            Some(rays) => rays.iter().map(|a| a.to_radians()).collect(),
            None => detect(&angular, reference, halo, peak),
        };
        let spikes: Vec<_> = angles.iter().map(|&a| Spike::fit(input, a, &angles, &rings)).collect();
        if halo <= 0.0 && spikes.iter().all(|spike| spike.profile.iter().all(|&x| x == 0.0)) {
            return Err(Error::invalid(
                "",
                "No measurable wings in the fitting annulus. Supply a wider or deeper PSF.",
            ));
        }

        let outer = (self.size / 2) as f64;
        let taper = (0.12 * outer).min(outer - radius);
        let preserve = 0.72 * radius;
        let mut out = Image::zeros(self.size, self.size);
        let mut outside = 0.0;
        for (idx, v) in out.data.iter_mut().enumerate() {
            let x = (idx % self.size) as f64 - outer;
            let y = (idx / self.size) as f64 - outer;
            let r = x.hypot(y);
            if r >= outer {
                continue;
            }
            let measured = || input.get((x + radius) as usize, (y + radius) as usize);
            if r <= preserve {
                *v = measured();
                continue;
            }
            let cross: f64 = spikes.iter().map(|spike| spike.value(x, y)).sum();
            let model = halo * (reference / r).powf(self.halo_slope) + cross * (reference / r).powf(self.spike_slope);
            *v = if r < radius {
                let blend = cosine((r - preserve) / (radius - preserve));
                measured() * (1.0 - blend) + model * blend
            } else {
                model * cosine(((outer - r) / taper).min(1.0))
            };
            if x.abs().max(y.abs()) > radius {
                outside += *v;
            }
        }
        let sum = out.sum();
        if !sum.is_finite() || sum <= 0.0 {
            return Err(Error::invalid("", "Invalid extended flux. Check input scaling and slopes."));
        }
        Ok((
            out,
            ExtensionInfo {
                spike_angles_deg: angles.iter().map(|a| a.to_degrees()).collect(),
                automatic_detection: self.spike_angles_deg.is_none(),
                halo_slope: self.halo_slope,
                spike_slope: self.spike_slope,
                fit_radii_pixels: [start, end],
                preserved_radius_pixels: preserve,
                taper_pixels: taper,
                input_sum: input.sum(),
                outside_input_fraction: outside / sum,
            },
        ))
    }
}

fn cosine(t: f64) -> f64 {
    0.5 - 0.5 * (PI * t).cos()
}

// Bilinear interpolation in the centered input stamp.
fn sample(input: &Image, x: f64, y: f64) -> f64 {
    let center = (input.width / 2) as f64;
    let x = (x + center).clamp(0., 2. * center);
    let y = (y + center).clamp(0., 2. * center);
    let (i, j) = ((x as usize).min(input.width - 2), (y as usize).min(input.height - 2));
    let (u, v) = (x - i as f64, y - j as f64);
    let row = |j| input.get(i, j) * (1. - u) + input.get(i + 1, j) * u;
    row(j) * (1. - v) + row(j + 1) * v
}

fn separation(a: f64, b: f64) -> f64 {
    let delta = (a - b).abs();
    delta.min(TAU - delta)
}

// Find isolated angular maxima with a drop on both sides by about
// 3.5 detector pixels. Broad asymmetry of a halo is not a spike.
fn detect(scores: &[f64], r: f64, halo: f64, peak: f64) -> Vec<f64> {
    let n = scores.len();
    let step = TAU / n as f64;
    let offset = (3.5 / (r * step)).round() as usize;
    let mut deviation: Vec<_> = scores.iter().map(|x| x.abs()).collect();
    let mad = *deviation.select_nth_unstable_by(n / 2, f64::total_cmp).1;
    let floor = (halo * 0.3).max(2. * mad).max(peak * 1e-12);
    let mut peaks: Vec<_> = (0..n)
        .filter(|&i| {
            let height = scores[i];
            height > floor
                && height > scores[(i + n - 1) % n]
                && height >= scores[(i + 1) % n]
                && scores[(i + n - offset) % n].max(scores[(i + offset) % n]) < 0.75 * height
        })
        .collect();
    peaks.sort_by(|&i, &j| scores[j].total_cmp(&scores[i]));
    let mut angles = Vec::new();
    for i in peaks {
        let angle = i as f64 * step;
        if angles.iter().all(|&a| r * separation(a, angle) >= 3.) {
            angles.push(angle);
            if angles.len() == MAX_RAYS {
                break;
            }
        }
    }
    angles.sort_by(f64::total_cmp);
    angles
}

struct Spike {
    sin: f64,
    cos: f64,
    width: f64,
    profile: Vec<f64>,
}

impl Spike {
    fn fit(input: &Image, angle: f64, angles: &[f64], rings: &[(f64, f64, f64)]) -> Self {
        let (sin, cos) = angle.sin_cos();
        // Limit the transverse cut to the sector belonging to this ray
        // so a neighbor cannot be extended as a second, parallel spike.
        let nearest = angles.iter().copied().filter(|&a| a != angle).map(|a| separation(a, angle)).fold(PI, f64::min);
        let width = (rings[0].0 * (nearest * 0.5).sin()).min(5.0);
        let mut profile = Vec::new();
        for i in -10_i32..=10 {
            let d = width * i as f64 / 10.;
            let mut value = 0.0;
            for &(r, background, weight) in rings {
                let along = (r * r - d * d).max(0.).sqrt();
                value += (sample(input, along * cos - d * sin, along * sin + d * cos) - background) * weight;
            }
            profile.push(value.max(0.) * cosine(((10 - i.abs()) as f64 / 3.).min(1.)));
        }
        Self { sin, cos, width, profile }
    }

    fn value(&self, x: f64, y: f64) -> f64 {
        let d = y * self.cos - x * self.sin;
        if d.abs() >= self.width || x * self.cos + y * self.sin <= 0.0 {
            return 0.;
        }
        let u = (d / self.width + 1.) * 10.;
        let i = (u as usize).min(19);
        self.profile[i] * (1. - (u - i as f64)) + self.profile[i + 1] * (u - i as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Extension {
        Extension { size: 191, halo_slope: 3., spike_slope: 2., spike_angles_deg: None }
    }

    fn fixture(angles: &[f64]) -> Image {
        // Known r^-3 halo plus independently rotated Gaussian strips.
        let mut psf = Image::zeros(63, 63);
        for (i, v) in psf.data.iter_mut().enumerate() {
            let (x, y) = ((i % 63) as f64 - 31., (i / 63) as f64 - 31.);
            let r = x.hypot(y).max(1.);
            *v = r.powi(-3);
            for a in angles {
                let (sin, cos) = a.to_radians().sin_cos();
                if x * cos + y * sin > 0.0 {
                    *v += 0.1 * (-0.5 * (x * sin - y * cos).powi(2)).exp() / r.powi(2);
                }
            }
        }
        psf.data[31 * 63 + 31] = 5.;
        psf
    }

    #[test]
    fn recovers_uneven_individual_rays_and_keeps_their_cross_sections() {
        let angles = [0., 37., 103., 201., 305.];
        let input = fixture(&angles);
        let (out, info) = options().apply(&input, u64::MAX).unwrap();
        assert_eq!(info.spike_angles_deg.len(), angles.len(), "{info:?}");
        for a in angles {
            assert!(
                info.spike_angles_deg.iter().any(|b| separation(a.to_radians(), b.to_radians()).to_degrees() < 1.),
                "{a}: {info:?}"
            );
        }
        let c = out.width / 2;
        for y in 11..=51 {
            for x in 11..=51 {
                if (x as f64 - 31.).hypot(y as f64 - 31.) <= info.preserved_radius_pixels {
                    assert_eq!(out.get(c + x - 31, c + y - 31), input.get(x, y));
                }
            }
        }
        let residual = |x: usize, y: usize| out.get(c + x, c + y) - out.get(c - x, c + y);
        for d in [0, 1, 2] {
            assert!((residual(40, d) / residual(80, d) - 4.).abs() < 0.05);
        }
        assert!(residual(75, 4) < 0.01 * residual(75, 0));
        assert!((out.get(c - 40, c) / out.get(c - 80, c) - 8.).abs() < 1e-9);
        assert!(out.data.iter().all(|x| x.is_finite() && *x >= 0.));
        assert!(out.get(c + 85, c) > 0.);
        assert!(out.get(c + 93, c) < out.get(c + 85, c) * 0.1);
        assert_eq!(out.get(c + 95, c), 0.);
        assert!((0.0..0.1).contains(&info.outside_input_fraction));
    }

    #[test]
    fn halo_only_explicit_angles_and_limits_are_respected() {
        let mut opts = options();
        let smooth = fixture(&[]);
        let (_, fit) = opts.apply(&smooth, u64::MAX).unwrap();
        assert!(fit.spike_angles_deg.is_empty());
        let input = fixture(&[0., 180.]);
        opts.spike_angles_deg = Some(vec![]);
        let (out, fit) = opts.apply(&input, u64::MAX).unwrap();
        assert!(!fit.automatic_detection);
        assert_eq!(out.get(95, 155), out.get(155, 95));
        opts.spike_angles_deg = Some(vec![180.]);
        let (out, _) = opts.apply(&input, u64::MAX).unwrap();
        assert!(out.get(35, 95) > out.get(155, 95));
        assert!(opts.apply(&input, 16).is_err());
        assert!(opts.apply(&Image::zeros(63, 5), u64::MAX).is_err());
        assert!(opts.apply(&Image::zeros(22, 22), u64::MAX).is_err());
        let mut signed = input.clone();
        signed.data[1] = -1.;
        assert!(opts.apply(&signed, u64::MAX).is_err());
        opts.spike_angles_deg = Some(vec![10., 10.]);
        assert!(opts.apply(&input, u64::MAX).is_err());
        opts.spike_angles_deg = None;
        opts.size = usize::MAX;
        assert!(opts.apply(&input, u64::MAX).is_err());
    }
}
