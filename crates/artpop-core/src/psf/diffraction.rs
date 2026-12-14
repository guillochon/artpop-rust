//! Monochromatic Fraunhofer diffraction from a uniformly illuminated pupil.
//!
//! The finite pupil grid approximates hard edges by fractional area coverage.
//! The optical transfer function (OTF) is its normalized autocorrelation. Apply
//! the jitter and square-pixel transfer functions *before* sampling the detector,
//! so even a subpixel core is integrated rather than sampled at its peak.
//! This idealized model omits aberrations, segmentation and bandpass averaging.

use crate::convolve::{fft2, next_fast_len};
use crate::error::{Error, ErrorCode, Result, require_nonnegative, require_positive};
use crate::image::Image;
use rustfft::{FftPlanner, num_complex::Complex};
use serde::Serialize;
use std::f64::consts::PI;

#[derive(Debug, Clone, Serialize)]
pub struct Pupil {
    pub diameter_m: f64,
    pub wavelength_nm: f64,
    /// Inner to outer diameter ratio.
    pub obscuration: f64,
    /// Radial half-struts, counterclockwise from +x. The spikes are perpendicular.
    pub strut_angles_deg: Vec<f64>,
    /// Full width as a fraction of the outer diameter.
    pub strut_width_fraction: f64,
    /// Standard deviation per axis of an isotropic Gaussian.
    pub jitter_sigma_arcsec: f64,
}

#[derive(Debug, Serialize)]
pub struct DiffractionInfo {
    pub lambda_over_d_pixels: f64,
    pub pupil_diameter_samples: f64,
    pub pupil_fft_size: usize,
    pub detector_fft_size: usize,
    /// Fraction of the discrete PSF in the requested crop, before normalization.
    pub prenormalization_sum: f64,
}

const MAX_FFT: usize = 2048;

impl Pupil {
    fn validate(&self) -> Result<()> {
        require_positive(self.diameter_m, "/diameter_m", "Aperture diameter")?;
        require_positive(self.wavelength_nm, "/wavelength_nm", "Wavelength")?;
        require_nonnegative(self.jitter_sigma_arcsec, "/jitter_sigma_arcsec", "Jitter sigma")?;
        if !(0.0..1.0).contains(&self.obscuration) {
            return Err(Error::invalid("/obscuration", "Central obscuration must be a diameter ratio in [0, 1)."));
        }
        if !(self.strut_width_fraction > 0.0 && self.strut_width_fraction < 1.0) {
            return Err(Error::invalid(
                "/strut_width_fraction",
                "Strut width must be a fraction of the aperture diameter in (0, 1).",
            ));
        }
        if self.strut_angles_deg.len() > 16 {
            return Err(Error::invalid("/strut_angles_deg", "Specify at most 16 radial supports."));
        }
        crate::error::require_finite(&self.strut_angles_deg, "/strut_angles_deg", "Strut angles")
    }

    /// Rasterize a real, zero-phase pupil on a zero-padded square. Each cell is
    /// the mean transmission over 4x4 subcells, including partial edge cells.
    fn raster(&self, n: usize, diameter: f64) -> Vec<Complex<f64>> {
        let mut pupil = vec![Complex::default(); n * n];
        let struts: Vec<_> = self.strut_angles_deg.iter().map(|a| a.to_radians().sin_cos()).collect();
        let outer_sq = (diameter / 2.0).powi(2);
        let inner_sq = outer_sq * self.obscuration.powi(2);
        let half_width = self.strut_width_fraction * diameter / 2.0;
        let side = diameter.ceil() as usize;
        for y in 0..side {
            for x in 0..side {
                let mut clear = 0;
                for dy in 0..4 {
                    for dx in 0..4 {
                        let u = x as f64 + (dx as f64 + 0.5) / 4.0 - side as f64 / 2.0;
                        let v = y as f64 + (dy as f64 + 0.5) / 4.0 - side as f64 / 2.0;
                        let r2 = u * u + v * v;
                        if (inner_sq..=outer_sq).contains(&r2)
                            && !struts.iter().any(|&(s, c)| u * c + v * s >= 0.0 && (v * c - u * s).abs() < half_width)
                        {
                            clear += 1;
                        }
                    }
                }
                pupil[y * n + x].re = clear as f64 / 16.0;
            }
        }
        pupil
    }

    fn lambda_over_d_pixels(&self, pixel_scale_arcsec: f64) -> f64 {
        (self.wavelength_nm * 1e-9 / self.diameter_m).to_degrees() * 3600.0 / pixel_scale_arcsec
    }

    /// Validate the pupil and calculate the two FFT sides without allocating or transforming a grid.
    pub fn fft_sizes(
        &self,
        width: usize,
        height: usize,
        pixel_scale_arcsec: f64,
        max_memory_bytes: u64,
    ) -> Result<(usize, usize)> {
        self.validate()?;
        require_positive(pixel_scale_arcsec, "/pixel_scale_arcsec", "Detector pixel scale")?;
        for (size, path) in [(width, "/width"), (height, "/height")] {
            if size == 0 || size.is_multiple_of(2) {
                return Err(Error::invalid(path, "PSF dimensions must be positive odd integers."));
            }
        }
        let scale = self.lambda_over_d_pixels(pixel_scale_arcsec);
        let sigma = self.jitter_sigma_arcsec / pixel_scale_arcsec;
        // An m-pixel periodic detector field has frequency spacing 1/m
        // cycles/pixel. The cutoff D/lambda thus spans m/scale pupil cells.
        // Pad the field for wings and jitter. Resolve the pupil with ~192
        // cells or more if necessary for narrow struts and annuli.
        let mut resolution = (4.0 / (1.0 - self.obscuration)).max(192.0);
        if !self.strut_angles_deg.is_empty() {
            resolution = resolution.max(1.0 / self.strut_width_fraction);
        }
        let field = (2.0 * width.max(height) as f64 + 12.0 * sigma).max(resolution * scale);
        let limit = || {
            Error::new(
                ErrorCode::ResourceLimit,
                "Diffraction PSF exceeds the 2048-square FFT limit. Reduce kernel size or jitter, check wavelength and pixel scale, or widen very thin pupil features.",
            )
        };
        let size_path = if width >= height { "/width" } else { "/height" };
        if 2.0 * width.max(height) as f64 > MAX_FFT as f64 {
            return Err(limit().at(size_path));
        }
        if !scale.is_finite() || scale <= 0.0 || resolution * scale > MAX_FFT as f64 {
            return Err(limit().at("/pixel_scale_arcsec"));
        }
        if field > MAX_FFT as f64 {
            return Err(limit().at("/jitter_sigma_arcsec"));
        }
        let m = next_fast_len(field.ceil() as usize);
        let diameter = m as f64 / scale;
        // Pad the pupil to twice its extent for a linear autocorrelation.
        if diameter > (MAX_FFT / 2) as f64 {
            return Err(limit().at(size_path));
        }
        let n = next_fast_len(2 * diameter.ceil() as usize);
        let plane_bytes = (n.max(m).pow(2) * size_of::<Complex<f64>>()) as u64;
        if 2 * plane_bytes > max_memory_bytes {
            return Err(Error::new(ErrorCode::ResourceLimit, "Diffraction FFT planes exceed max_memory_bytes.")
                .with_details(
                    serde_json::json!({"required_bytes": 2 * plane_bytes, "max_memory_bytes": max_memory_bytes}),
                ));
        }

        Ok((n, m))
    }

    /// Build an odd, centered, unit-sum detector kernel. The memory limit is
    /// checked against the two largest simultaneous complex FFT planes.
    pub fn kernel(
        &self,
        width: usize,
        height: usize,
        pixel_scale_arcsec: f64,
        max_memory_bytes: u64,
    ) -> Result<(Image, DiffractionInfo)> {
        let (n, m) = self.fft_sizes(width, height, pixel_scale_arcsec, max_memory_bytes)?;
        let scale = self.lambda_over_d_pixels(pixel_scale_arcsec);
        let sigma = self.jitter_sigma_arcsec / pixel_scale_arcsec;
        let diameter = m as f64 / scale;
        let mut planner = FftPlanner::new();
        let mut otf = self.raster(n, diameter);
        fft2(&mut otf, n, n, false, &mut planner);
        for z in &mut otf {
            *z = Complex::new(z.norm_sqr(), 0.0);
        }
        fft2(&mut otf, n, n, true, &mut planner);
        let dc = otf[0].re;
        if !(dc > 0.0) {
            return Err(Error::invalid("/strut_angles_deg", "The obscuration and supports block the entire pupil."));
        }
        // A unit-width pixel contributes sinc(pi*f), and Gaussian jitter
        // contributes exp(-2*pi²*sigma²*f²) along each axis. Fold frequencies
        // modulo m only after applying both responses. This evaluates the
        // integrated PSF at integer pixel centers even above detector Nyquist.
        let axis: Vec<_> = (0..n)
            .map(|i| {
                let k = if i <= n / 2 { i as isize } else { i as isize - n as isize };
                let t = PI * k as f64 / m as f64;
                let weight = if k == 0 { 1.0 } else { t.sin() / t * (-2.0 * (sigma * t).powi(2)).exp() };
                (k.rem_euclid(m as isize) as usize, weight)
            })
            .collect();
        let mut detector = vec![Complex::default(); m * m];
        for (row, &(y, wy)) in otf.chunks_exact(n).zip(&axis) {
            for (value, &(x, wx)) in row.iter().zip(&axis) {
                detector[y * m + x].re += value.re * wx * wy / dc;
            }
        }
        drop(otf);
        fft2(&mut detector, m, m, true, &mut planner);
        let mut image = Image::zeros(width, height);
        for y in 0..height {
            for x in 0..width {
                let i = (x + m - width / 2) % m;
                let j = (y + m - height / 2) % m;
                image.data[y * width + x] = detector[j * m + i].re.max(0.0) / (m * m) as f64;
            }
        }
        let sum = image.sum();
        if !(sum > 0.0 && sum.is_finite()) {
            return Err(Error::new(ErrorCode::NumericalConvergence, "Diffraction PSF has no finite positive flux."));
        }
        for value in &mut image.data {
            *value /= sum;
        }
        Ok((
            image,
            DiffractionInfo {
                lambda_over_d_pixels: scale,
                pupil_diameter_samples: diameter,
                pupil_fft_size: n,
                detector_fft_size: m,
                prenormalization_sum: sum,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pupil() -> Pupil {
        Pupil {
            diameter_m: 2.4,
            wavelength_nm: 620.0,
            obscuration: 0.0,
            jitter_sigma_arcsec: 0.0,
            strut_angles_deg: vec![],
            strut_width_fraction: 0.01,
        }
    }

    // Independent reference: integrate the normalized annular Airy profile
    // over one square pixel with 128x128 midpoint quadrature.
    fn airy_pixel(offset: f64, scale: f64, eps: f64) -> f64 {
        let mut sum = 0.0;
        for j in 0..128 {
            for i in 0..128 {
                let x = offset + (i as f64 + 0.5) / 128.0 - 0.5;
                let y = (j as f64 + 0.5) / 128.0 - 0.5;
                let t = PI * x.hypot(y) / scale;
                sum += ((libm::j1(t) - eps * libm::j1(eps * t)) / t).powi(2);
            }
        }
        PI * sum / ((1.0 - eps * eps) * (128.0 * scale).powi(2))
    }

    #[test]
    fn matches_integrated_airy_core_and_rings() {
        for (ps, eps) in [(0.22, 0.0), (0.02, 0.0), (0.02, 0.35)] {
            let (k, info) = Pupil { obscuration: eps, ..pupil() }.kernel(41, 31, ps, u64::MAX).unwrap();
            let scale = 620e-9 / 2.4 * (180.0 / PI) * 3600.0 / ps;
            assert!((info.lambda_over_d_pixels - scale).abs() < 1e-12);
            assert!((k.sum() - 1.0).abs() < 1e-12);
            assert!(k.data.iter().all(|&v| v.is_finite() && v >= 0.0));
            assert!((0.90..1.0).contains(&info.prenormalization_sum));
            for dx in [0, 1, 3, 4, 6, 10] {
                let actual = k.get(20 + dx, 15) * info.prenormalization_sum;
                let expected = airy_pixel(dx as f64, scale, eps);
                assert!(
                    (actual - expected).abs() < 0.015 * expected + 1e-5,
                    "eps={eps} ps={ps} dx={dx}: {actual} vs {expected}"
                );
            }
        }
    }

    #[test]
    fn scale_and_jitter_broaden_the_core() {
        let build = |p: Pupil| p.kernel(41, 41, 0.05, u64::MAX).unwrap().0;
        let blue = build(pupil());
        let red = build(Pupil { wavelength_nm: 1240.0, ..pupil() });
        let small = build(Pupil { diameter_m: 1.2, ..pupil() });
        let blurred = build(Pupil { jitter_sigma_arcsec: 0.05, ..pupil() });
        assert_eq!(red.data, small.data);
        assert!(red.get(20, 20) < 0.5 * blue.get(20, 20));
        assert!(blurred.get(20, 20) < 0.5 * blue.get(20, 20));
        let variance = |image: &Image| {
            image
                .data
                .iter()
                .enumerate()
                .map(|(i, value)| {
                    let x = (i % image.width) as f64 - 20.0;
                    value * x * x
                })
                .sum::<f64>()
        };
        // Convolution with one-pixel RMS jitter adds one pixel² per axis
        // apart from the small loss through the edges of the 41x41 crop.
        assert!((variance(&blurred) - variance(&blue) - 1.0).abs() < 0.05);
        assert!((blurred.sum() - 1.0).abs() < 1e-12);
    }

    #[test]
    fn radial_support_produces_perpendicular_symmetric_spikes() {
        let build = |angle| {
            Pupil { obscuration: 0.3, strut_angles_deg: vec![angle], strut_width_fraction: 0.04, ..pupil() }
                .kernel(41, 41, 0.05, u64::MAX)
                .unwrap()
                .0
        };
        let a = build(0.0);
        let b = build(90.0);
        assert!(a.get(20, 31) > 3.0 * a.get(31, 20));
        for y in 0..41 {
            for x in 0..41 {
                assert!((a.get(x, y) - b.get(40 - y, x)).abs() < 1e-12);
                assert!((a.get(x, y) - a.get(40 - x, 40 - y)).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn rejects_invalid_pupils_and_unbounded_work() {
        for (p, path) in [
            (Pupil { diameter_m: 0.0, ..pupil() }, "/diameter_m"),
            (Pupil { wavelength_nm: f64::NAN, ..pupil() }, "/wavelength_nm"),
            (Pupil { obscuration: 1.0, ..pupil() }, "/obscuration"),
            (Pupil { jitter_sigma_arcsec: -0.01, ..pupil() }, "/jitter_sigma_arcsec"),
            (Pupil { strut_angles_deg: vec![0.0; 17], ..pupil() }, "/strut_angles_deg"),
            (Pupil { strut_width_fraction: 0.0, ..pupil() }, "/strut_width_fraction"),
        ] {
            assert_eq!(p.kernel(41, 41, 0.11, u64::MAX).unwrap_err().path.as_deref(), Some(path));
        }
        for (width, scale, limit) in
            [(usize::MAX, 0.1, u64::MAX), (41, 1e-300, u64::MAX), (41, 1e300, u64::MAX), (41, 0.1, 4096)]
        {
            assert_eq!(pupil().kernel(width, 41, scale, limit).unwrap_err().code, ErrorCode::ResourceLimit);
        }
    }
}
