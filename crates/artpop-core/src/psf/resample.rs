//! Rotate and integrate a finite PSF stamp onto a centered detector grid.
//! Each input value is flux distributed uniformly over its square pixel.
//! The stamp is zero outside its edges. Finer sampling cannot recover
//! structure within an input pixel or undo an existing detector response.

use crate::error::{Error, ErrorCode, Result, require_finite, require_positive};
use crate::image::Image;

// Keep quarter turns exact, including support bounds and zero-valued pixels.
fn rotation(degrees: f64) -> (f64, f64) {
    match degrees.rem_euclid(360.0) {
        0.0 => (0.0, 1.0),
        90.0 => (1.0, 0.0),
        180.0 => (0.0, -1.0),
        270.0 => (-1.0, 0.0),
        angle => angle.to_radians().sin_cos(),
    }
}

fn snap_integer(x: f64) -> f64 {
    let nearest = x.round();
    if (x - nearest).abs() <= 8.0 * f64::EPSILON * x {
        nearest
    } else {
        x
    }
}

/// Smallest odd square enclosing the rotated input pixel *edges*, in detector
/// pixels. Checks the combined input and output f64 buffers against `max_bytes`
/// before either needs to be loaded, and the service's 25 Mpixel kernel limit.
pub fn output_size(
    width: usize,
    height: usize,
    input_scale_arcsec: f64,
    output_scale_arcsec: f64,
    rotation_deg: f64,
    max_bytes: u64,
) -> Result<usize> {
    if width == 0 || height == 0 {
        return Err(Error::invalid("/shape", "PSF dimensions must be positive."));
    }
    require_positive(input_scale_arcsec, "/input_scale_arcsec", "Input pixel scale")?;
    require_positive(output_scale_arcsec, "/output_scale_arcsec", "Detector pixel scale")?;
    if !rotation_deg.is_finite() {
        return Err(Error::invalid("/rotation_deg", "PSF rotation must be finite."));
    }
    let (s, c) = rotation(rotation_deg);
    let (w, h) = (width as f64, height as f64);
    let extent = (w * c.abs() + h * s.abs()).max(w * s.abs() + h * c.abs());
    let side = snap_integer(extent * (input_scale_arcsec / output_scale_arcsec)).ceil() as usize | 1;
    // Match the kernel size bound for analytic PSFs.
    if side > 4999 {
        return Err(
            Error::new(ErrorCode::ResourceLimit, "Resampled PSF exceeds 25 million pixels.").at("/output_scale_arcsec"),
        );
    }
    let bytes = width
        .checked_mul(height)
        .and_then(|n| n.checked_add(side * side))
        .and_then(|n| n.checked_mul(size_of::<f64>()));
    if !bytes.is_some_and(|n| n <= isize::MAX as usize && n as u64 <= max_bytes) {
        return Err(Error::new(
            ErrorCode::ResourceLimit,
            "Input and resampled PSFs exceed the memory limit.",
        )
        .with_details(serde_json::json!({"required_bytes": bytes, "max_memory_bytes": max_bytes})));
    }
    Ok(side)
}

/// Integrate a finite, nonnegative PSF to a unit-sum detector kernel. Positive
/// rotation takes +x toward +y (increasing array row). Both grids are centered
/// geometrically, between the two middle pixels on each even input axis.
/// See [`output_size`] for the memory and size limits.
pub fn resample(
    input: &Image,
    input_scale_arcsec: f64,
    output_scale_arcsec: f64,
    rotation_deg: f64,
    max_bytes: u64,
) -> Result<Image> {
    let (w, h) = (input.width, input.height);
    let side = output_size(w, h, input_scale_arcsec, output_scale_arcsec, rotation_deg, max_bytes)?;
    if input.data.len() != w * h {
        return Err(Error::new(
            ErrorCode::ShapeMismatch,
            "PSF data length does not match its dimensions.",
        ));
    }
    require_finite(&input.data, "/psf", "PSF")?;
    let (min, peak) = input.min_max();
    if min < 0.0 || peak <= 0.0 {
        return Err(Error::invalid(
            "/psf",
            "PSF flux must be nonnegative with at least one positive value.",
        ));
    }
    if side == 1 {
        return Image::new(1, 1, vec![1.0]);
    }

    let bin = snap_integer(output_scale_arcsec / input_scale_arcsec);
    let factor = bin as usize;
    let (s, c) = rotation(rotation_deg);
    let mut out = Image::zeros(side, side);
    // Scale before distributing flux to avoid overflow and subnormal weights.
    if s == 0.0 && c == 1.0 && bin.fract() == 0.0 && (w % 2 == factor % 2) && (h % 2 == factor % 2) {
        // Odd output and matching parity put every detector boundary on
        // an input edge. Include partial blocks at both ends symmetrically.
        let pad_x = (side * factor - w) / 2;
        let pad_y = (side * factor - h) / 2;
        for (y, row) in input.data.chunks_exact(w).enumerate() {
            let start = ((y + pad_y) / factor) * side;
            for (x, &v) in row.iter().enumerate() {
                out.data[start + (x + pad_x) / factor] += v / peak;
            }
        }
    } else {
        integrate(input, &mut out, bin, s, c, peak);
    }
    let total = out.sum();
    if !total.is_finite() || total <= 0.0 {
        return Err(Error::new(
            ErrorCode::NumericalConvergence,
            "PSF integration produced invalid flux.",
        ));
    }
    for v in &mut out.data {
        *v /= total;
    }
    Ok(out)
}

type Point = [f64; 2];

fn integrate(input: &Image, out: &mut Image, bin: f64, s: f64, c: f64, peak: f64) {
    // Work in units of the input pixel, so intersection area is a flux fraction.
    let (a, b) = ((c - s) * 0.5, (c + s) * 0.5);
    let corners = [[-a, -b], [b, -a], [a, b], [-b, a]];
    let radius = a.abs().max(b.abs());
    let side = out.width;
    let mid = 0.5 * side as f64;
    let bounds = |center: f64| {
        let first = (mid + (center - radius) / bin).floor() as usize;
        let end = (mid + (center + radius) / bin).ceil() as usize;
        first..end.min(side)
    };
    for (y, row) in input.data.chunks_exact(input.width).enumerate() {
        let dy = y as f64 - 0.5 * (input.height - 1) as f64;
        for (x, &v) in row.iter().enumerate() {
            if v == 0.0 {
                continue;
            }
            let dx = x as f64 - 0.5 * (input.width - 1) as f64;
            let (cx, cy) = (c * dx - s * dy, s * dx + c * dy);
            let (xs, ys) = (bounds(cx), bounds(cy));
            let flux = v / peak;
            if xs.len() == 1 && ys.len() == 1 {
                out.data[ys.start * side + xs.start] += flux;
                continue;
            }
            for j in ys {
                let bottom = (j as f64 - mid) * bin - cy;
                for i in xs.clone() {
                    let left = (i as f64 - mid) * bin - cx;
                    out.data[j * side + i] += flux * overlap(&corners, left, bottom, bin);
                }
            }
        }
    }
}

// Sutherland–Hodgman clipping. Each half-plane adds at most one vertex
// to a convex polygon, so the two squares intersect in at most an octagon.
fn clip(poly: &[Point], out: &mut [Point; 8], axis: usize, edge: f64, lower: bool) -> usize {
    let Some(mut prev) = poly.last().copied() else { return 0 };
    let mut n = 0;
    for &p in poly {
        let (u, v) = (prev[axis] - edge, p[axis] - edge);
        if (u < 0.0 && v > 0.0) || (u > 0.0 && v < 0.0) {
            let other = 1 - axis;
            out[n][axis] = edge;
            out[n][other] = prev[other] + u / (u - v) * (p[other] - prev[other]);
            n += 1;
        }
        if v == 0.0 || (v > 0.0) == lower {
            out[n] = p;
            n += 1;
        }
        prev = p;
    }
    n
}

fn overlap(corners: &[Point; 4], left: f64, bottom: f64, bin: f64) -> f64 {
    let mut a = [[0.0; 2]; 8];
    let mut b = [[0.0; 2]; 8];
    let n = clip(corners, &mut a, 0, left, true);
    let n = clip(&a[..n], &mut b, 0, left + bin, false);
    let n = clip(&b[..n], &mut a, 1, bottom, true);
    let n = clip(&a[..n], &mut b, 1, bottom + bin, false);
    // Triangulate about a local vertex to retain precision for small overlaps.
    let [x, y] = b[0];
    let mut twice_area = 0.0;
    for i in 2..n {
        let [u, v] = b[i - 1];
        let [p, q] = b[i];
        twice_area += (u - x) * (q - y) - (v - y) * (p - x);
    }
    0.5 * twice_area.abs()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(actual: f64, expected: f64, tolerance: f64) {
        assert!((actual - expected).abs() <= tolerance, "{actual} vs {expected}");
    }

    #[test]
    fn roman_matches_block_sums_and_even_detector_counts_keep_both_edges() {
        let input = Image::new(504, 504, (0..504 * 504).map(|i| (i % 113) as f64).collect()).unwrap();
        let out = resample(&input, 0.01375, 0.11, 0.0, u64::MAX).unwrap();
        let reference = crate::psf::block_sum_bin(&input, 8).unwrap();
        assert_eq!((out.width, out.height), (63, 63));
        let sum = reference.sum();
        for (&v, &r) in out.data.iter().zip(&reference.data) {
            close(v, r / sum, 1e-18);
        }

        // A 4x oversampled stamp covering an even number of detector
        // pixels needs a half block at each edge of the odd output.
        let input = Image::new(256, 256, vec![1.0; 256 * 256]).unwrap();
        let out = resample(&input, 0.031 / 4.0, 0.031, 0.0, u64::MAX).unwrap();
        assert_eq!(out.width, 65);
        assert_eq!(out.get(32, 32), 16.0 / 65536.0);
        assert_eq!(out.get(0, 32), 8.0 / 65536.0);
        assert_eq!(out.get(0, 0), 4.0 / 65536.0);
        assert_eq!(out.get(64, 64), out.get(0, 0));
        assert_eq!(out.sum(), 1.0);
    }

    #[test]
    fn half_pixel_center_and_ccw_rotation_preserve_asymmetry() {
        let input = Image::new(2, 1, vec![1.0, 3.0]).unwrap();
        let out = resample(&input, 1.0, 1.0, 0.0, u64::MAX).unwrap();
        assert_eq!(&out.data[3..6], &[0.125, 0.5, 0.375]);
        for angle in [90.0, -270.0, 450.0] {
            let out = resample(&input, 1.0, 1.0, angle, u64::MAX).unwrap();
            assert_eq!(out.data, [0., 0.125, 0., 0., 0.5, 0., 0., 0.375, 0.]);
        }
    }

    #[test]
    fn exact_overlap_for_a_rotated_and_a_magnified_pixel() {
        let input = Image::new(1, 1, vec![5.0]).unwrap();
        let out = resample(&input, 1.0, 1.0, 45.0, u64::MAX).unwrap();
        // Each tip of the diamond is a right isosceles triangle.
        let tip = (std::f64::consts::FRAC_1_SQRT_2 - 0.5).powi(2);
        close(out.get(1, 1), 1.0 - 4.0 * tip, 1e-15);
        for i in [1, 3, 5, 7] {
            close(out.data[i], tip, 1e-15);
        }
        let out = resample(&input, 0.05, 0.02, 0.0, u64::MAX).unwrap();
        let weights = [0.3, 0.4, 0.3];
        for y in 0..3 {
            for x in 0..3 {
                close(out.get(x, y), weights[x] * weights[y], 1e-15);
            }
        }
    }

    #[test]
    fn rotated_edges_conserve_flux_before_normalization() {
        let mut input = Image::zeros(12, 7);
        for i in [0, 11, 72, 83, 33] {
            input.data[i] = (i + 1) as f64;
        }
        for angle in [-30.5, 0.00001, 45.0, 90.0, 127.0, 313.7] {
            for bin in [0.27, 1.0, 1.3, 4.0, 8.0] {
                let n = output_size(12, 7, 1.0, bin, angle, u64::MAX).unwrap();
                let (s, c) = rotation(angle);
                let mut raw = Image::zeros(n, n);
                integrate(&input, &mut raw, bin, s, c, 1.0);
                close(raw.sum(), input.sum(), 1e-12);
                let out = resample(&input, 1.0, bin, angle, u64::MAX).unwrap();
                assert_eq!((out.width, out.height), (n, n));
                assert!(out.data.iter().all(|&v| v >= 0.0));
                close(out.sum(), 1.0, 1e-14);
            }
        }
    }

    #[test]
    fn off_axis_gaussian_tracks_angle_and_angular_scale() {
        let mut input = Image::zeros(61, 61);
        for (i, v) in input.data.iter_mut().enumerate() {
            let x = (i % 61) as f64 - 37.0;
            let y = (i / 61) as f64 - 27.0;
            *v = (-(x * x + y * y) / 18.0).exp();
        }
        let out = resample(&input, 0.04, 0.07, 37.0, u64::MAX).unwrap();
        let (s, c) = 37f64.to_radians().sin_cos();
        let scale = 0.04 / 0.07;
        let (cx, cy) = ((7.0 * c + 3.0 * s) * scale, (7.0 * s - 3.0 * c) * scale);
        let (mut mx, mut my, mut r2) = (0., 0., 0.);
        for (i, &v) in out.data.iter().enumerate() {
            let x = (i % out.width) as f64 - (out.width / 2) as f64;
            let y = (i / out.width) as f64 - (out.height / 2) as f64;
            mx += v * x;
            my += v * y;
            r2 += v * ((x - cx).powi(2) + (y - cy).powi(2));
        }
        close(mx, cx, 1e-4);
        close(my, cy, 1e-4);
        // A well-sampled Gaussian plus input and detector square responses.
        close(0.5 * r2, (9.0 + 1.0 / 12.0) * scale * scale + 1.0 / 12.0, 1e-4);
    }

    #[test]
    fn preflight_limits_and_invalid_inputs() {
        assert_eq!(output_size(504, 504, 0.01375, 0.11, 90., u64::MAX).unwrap(), 63);
        assert_eq!(output_size(504, 504, 0.01375, 0.11, 45., u64::MAX).unwrap(), 91);
        assert_eq!(output_size(5, 5, 0.1, 0.5, 0., 208).unwrap(), 1);
        for err in [
            output_size(5, 5, 0.1, 0.5, 0., 207),
            output_size(1, 1, 1., 1e-300, 0., u64::MAX),
            output_size(usize::MAX, 2, 1., 1e20, 0., u64::MAX),
            output_size(5000, 1, 1., 1., 0., u64::MAX),
        ] {
            assert_eq!(err.unwrap_err().code, ErrorCode::ResourceLimit);
        }
        assert!(output_size(0, 1, 1., 1., 0., u64::MAX).is_err());
        assert!(output_size(1, 1, 1., 1., f64::NAN, u64::MAX).is_err());
        for bad in [0., -1., f64::NAN, f64::INFINITY] {
            assert!(output_size(1, 1, bad, 1., 0., u64::MAX).is_err());
            assert!(output_size(1, 1, 1., bad, 0., u64::MAX).is_err());
            let input = Image::new(1, 1, vec![bad]).unwrap();
            assert!(resample(&input, 1., 1., 0., u64::MAX).is_err());
        }
        let bad = Image {
            width: 2,
            height: 2,
            data: vec![1.0],
        };
        assert_eq!(
            resample(&bad, 1., 1., 0., u64::MAX).unwrap_err().code,
            ErrorCode::ShapeMismatch
        );
    }
}
