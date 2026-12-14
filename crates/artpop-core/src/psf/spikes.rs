//! Seeing-broadened diffraction from two orthogonal pairs of supports.
//! Integrate the radial Cauchy distribution into a line-spread image, then
//! convolve the whole distribution (including the core) with the seeing
//! kernel once. This is a linear PSF for every object in the frame.

use crate::convolve::{Boundary, fft_convolve, next_fast_len};
use crate::error::{Error, ErrorCode, Result, require_finite, require_positive};
use crate::image::Image;
use std::f64::consts::FRAC_2_PI;

pub struct Cross<'a> {
    /// Radial half-width at half maximum in output pixels.
    pub hwhm: f64,
    /// Equal-weight position angles of one arm, CCW from +x, in degrees.
    pub angles_deg: &'a [f64],
    pub side: usize,
}

impl Cross<'_> {
    pub fn check(&self, seeing_side: usize, budget: u64) -> Result<()> {
        require_positive(self.hwhm, "/hwhm", "Radial HWHM")?;
        if !(1..=128).contains(&self.angles_deg.len()) {
            return Err(Error::invalid(
                "/spike_rotations_deg",
                "Use 1 to 128 orientations.",
            ));
        }
        require_finite(self.angles_deg, "/spike_rotations_deg", "Spike angles")?;
        if self.side < 5
            || self.side > 2047
            || self.side.is_multiple_of(2)
            || seeing_side == 0
            || seeing_side.is_multiple_of(2)
            || seeing_side > self.side
        {
            return Err(Error::invalid(
                "/size",
                "Use an odd side from 5 to 2047 covering the odd seeing kernel.",
            ));
        }
        // Linear FFT convolution holds two complex grids and a transpose
        // buffer. Allow a fourth grid for FFT scratch and plan storage.
        let n = next_fast_len(self.side + seeing_side) as u64;
        let bytes = 64 * n * n + 24 * (self.side as u64).pow(2);
        if bytes > budget {
            return Err(Error::new(
                ErrorCode::ResourceLimit,
                "Spike convolution exceeds max_memory_bytes.",
            )
            .with_details(serde_json::json!({"required_bytes":bytes,"max_memory_bytes":budget})));
        }
        Ok(())
    }

    /// Return the normalized PSF and the fraction retained after tapering.
    /// Input is a centered, nonnegative, unit-sum, pixel-integrated PSF.
    pub fn apply(&self, seeing: &Image, budget: u64) -> Result<(Image, f64)> {
        self.check(seeing.width, budget)?;
        if seeing.width != seeing.height
            || seeing.data.iter().any(|x| !x.is_finite() || *x < 0.)
            || (seeing.sum() - 1.).abs() > 1e-8
        {
            return Err(Error::invalid(
                "/psf",
                "Use a square, nonnegative, normalized seeing PSF.",
            ));
        }
        let n = self.side;
        let c = n / 2;
        let mut rays = Image::zeros(n, n);
        // Resolve each detector pixel in four radial bins. A bin's flux
        // comes from the analytic integral, including the subpixel core.
        let enclosed = |r: f64| FRAC_2_PI * r.atan2(self.hwhm);
        let mut inner = 0.;
        let mut bins = Vec::with_capacity(4 * c);
        for i in 1..=4 * c {
            let hi = i as f64 / 4.;
            let outer = enclosed(hi);
            // Conditional mean radius for the interval [hi - 0.25, hi].
            let lo = hi - 0.25;
            let mass = outer - inner;
            if mass > 0. {
                let r =
                    self.hwhm * FRAC_2_PI * (hi.hypot(self.hwhm) / lo.hypot(self.hwhm)).ln() / mass;
                bins.push((r.clamp(lo, hi), mass / (4 * self.angles_deg.len()) as f64));
            }
            inner = outer;
        }
        for &angle in self.angles_deg {
            let (s, t) = angle.rem_euclid(90.).to_radians().sin_cos();
            for &(r, mass) in &bins {
                // Bilinear deposition, rotating the pixel indices rather
                // than the finished raster to preserve exact symmetry.
                let (x, y) = (r * t, r * s);
                let (dx, dy) = (x.fract(), y.fract());
                for (i, wx) in [(x as usize, 1. - dx), (x as usize + 1, dx)] {
                    for (j, wy) in [(y as usize, 1. - dy), (y as usize + 1, dy)] {
                        if i > c || j > c {
                            continue;
                        }
                        let v = wx * wy * mass;
                        for (u, w) in [
                            (c + i, c + j),
                            (c - j, c + i),
                            (c - i, c - j),
                            (c + j, c - i),
                        ] {
                            rays.data[w * n + u] += v;
                        }
                    }
                }
            }
        }
        let (mut k, _) = fft_convolve(&rays, seeing, Boundary::Fill)?;
        // A circular smoothstep ending at zero avoids a square stamp edge
        // or a sharp termination of the rays around very bright stars.
        for (i, v) in k.data.iter_mut().enumerate() {
            let r = ((i % n).abs_diff(c) as f64).hypot((i / n).abs_diff(c) as f64);
            let u = (5. * (1. - r / c as f64)).clamp(0., 1.);
            *v = v.max(0.) * u * u * (3. - 2. * u);
        }
        let retained = k.sum();
        require_positive(retained, "/psf", "Retained spike flux")?;
        for v in &mut k.data {
            *v /= retained;
        }
        Ok((k, retained))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::psf::{KernelOptions, Profile, kernel};

    fn cross(angles_deg: &[f64]) -> Cross<'_> {
        Cross {
            hwhm: 0.12,
            angles_deg,
            side: 201,
        }
    }

    #[test]
    fn analytic_radial_integral_and_fourfold_symmetry() {
        let p = cross(&[0.]);
        let (k, retained) = p
            .apply(&Image::new(1, 1, vec![1.]).unwrap(), u64::MAX)
            .unwrap();
        assert!((k.sum() - 1.).abs() < 1e-13 && (0.999..1.).contains(&retained));
        assert!(k.data.iter().all(|v| v.is_finite() && *v >= 0.));
        assert!(k.data[..201].iter().all(|v| *v == 0.));
        let mut annulus = 0.;
        for i in 21..=40 {
            let v = k.get(100 + i, 100);
            for (x, y) in [(100 - i, 100), (100, 100 + i), (100, 100 - i)] {
                assert!((k.get(x, y) - v).abs() < 1e-14);
            }
            annulus += 4. * v * retained;
        }
        let exact = FRAC_2_PI * (40.5_f64.atan2(p.hwhm) - 20.5_f64.atan2(p.hwhm));
        assert!((annulus / exact - 1.).abs() < 0.001);
    }

    #[test]
    fn seeing_and_roll_stack_preserve_flux_and_orientation() {
        let (seeing, _) = kernel(
            &Profile::moffat_from_fwhm(3.5, 3.5),
            81,
            81,
            &KernelOptions::default(),
        )
        .unwrap();
        let render = |angles: &[f64]| cross(angles).apply(&seeing, u64::MAX).unwrap();
        let (a, fa) = render(&[0.]);
        let (b, fb) = render(&[45.]);
        let (both, f) = render(&[90., -45.]);
        assert!(a.get(130, 100) > 100. * b.get(130, 100));
        assert!(b.get(120, 120) > 100. * a.get(120, 120));
        assert!(a.get(130, 101) > 0.5 * a.get(130, 100));
        assert!(a.get(100, 100) > 0.9 * seeing.get(40, 40));
        for i in 0..a.data.len() {
            assert!((both.data[i] * f - (a.data[i] * fa + b.data[i] * fb) / 2.).abs() < 1e-14);
        }
    }
}
