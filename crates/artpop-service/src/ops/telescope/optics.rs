use super::{
    Band, Instrument,
    library::{Asset, Psf, psfs},
};
use crate::Ctx;
use artpop_core::{
    error::{Error, ErrorCode, Result, require_positive},
    image::Image,
    psf::{self, Discretization, KernelOptions, Profile, resample, wings::Extension},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Variant {
    #[default]
    Native,
    /// Fit halo and constant-width rays before rotating the kernel.
    Extended,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub instrument: Instrument,
    /// Required for standalone psf.build, otherwise inferred from the observation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    /// Default depends on the band, e.g. SCA02 or NIRCam A1/A5.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detector: Option<String>,
    #[serde(default)]
    pub variant: Variant,
    /// For variant=extended, odd output side before rotation, larger than the resampled stamp and at most 2047.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extended_size_pixels: Option<usize>,
    /// Extra Gaussian sigma in final pixels, after resampling, extension and rotation.
    #[serde(default, alias = "gaussian_blur_sigma_pixels", skip_serializing_if = "Option::is_none")]
    pub blur_sigma_pixels: Option<f64>,
    /// Broaden to this FWHM in arcsec instead of specifying blur_sigma_pixels.
    /// Unweighted circular Gaussian core fit, fixed at the peak, no background,
    /// using pixels above 15% of peak within a centered square up to 17x17.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_fwhm_arcsec: Option<f64>,
    /// Counterclockwise from +x towards +y in the image plane.
    #[serde(default)]
    pub rotation_deg: f64,
    /// Omit to inherit the scene scale or use the native plate scale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_scale_arcsec: Option<f64>,
    /// Rubin only. Defaults to true. Set false for circular Moffat seeing alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diffraction_spikes: Option<bool>,
    /// Additional CCW offsets for equal-weight Rubin exposures (1–128, default [0]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spike_rotations_deg: Option<Vec<f64>>,
    /// Override the Moffat seeing FWHM for ground-based instruments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seeing_fwhm_arcsec: Option<f64>,
}

enum Model {
    Ground { seeing: f64, side: usize, spikes: Option<super::rubin::Spikes> },
    Space { psf: &'static Psf, asset: &'static Asset, input_scale: f64, extension: Option<Extension> },
}

impl Reference {
    pub(crate) fn bind(&mut self, band: &str) -> Result<()> {
        let obs = self.instrument.resolve(band, self.detector.as_deref(), "/filter")?;
        if let Some(f) = &self.filter
            && !self.instrument.matches(f, &obs.filter.filter)
        {
            return Err(Error::invalid(
                "/filter",
                format!("PSF filter {f} differs from observed band {band}. Omit filter to inherit the band."),
            ));
        }
        self.filter = Some(obs.filter.filter.clone());
        Ok(())
    }

    fn plan(&self, ctx: &Ctx, geom: Option<f64>) -> Result<(Band, f64, Model, usize)> {
        let band = self.instrument.resolve(
            self.filter
                .as_deref()
                .ok_or_else(|| Error::invalid("/filter", "Supply a filter for a standalone reference PSF."))?,
            self.detector.as_deref(),
            "/filter",
        )?;
        let scale = self.pixel_scale_arcsec.or(geom).unwrap_or_else(|| band.scale());
        require_positive(scale, "/pixel_scale_arcsec", "Pixel scale")?;
        let budget = ctx.exec.max_memory_bytes;
        if self.extended_size_pixels.is_some() && self.variant != Variant::Extended {
            return Err(Error::invalid("/extended_size_pixels", "An explicit wing size requires variant=extended."));
        }
        if self.instrument != Instrument::Rubin {
            if self.diffraction_spikes.is_some() {
                return Err(Error::invalid(
                    "/diffraction_spikes",
                    "Only Rubin has a modeled ground diffraction pattern.",
                ));
            }
            if self.spike_rotations_deg.is_some() {
                return Err(Error::invalid("/spike_rotations_deg", "Only Rubin supports stacked spike rotations."));
            }
        }
        if let Some(default) = band.seeing() {
            let seeing = self.seeing_fwhm_arcsec.unwrap_or(default);
            require_positive(seeing, "/seeing_fwhm_arcsec", "Seeing")?;
            // At 15 FWHM the Moffat (alpha=3.5) is below 1e-8 of
            // its peak. At six FWHM the truncation is visible around
            // bright giants even in a single survey exposure.
            let radius = (15. * seeing / scale).ceil() as usize;
            let side = radius.saturating_mul(2).saturating_add(1).max(31);
            if side > 2047 || (side * side * 8) as u64 > budget {
                return Err(Error::new(ErrorCode::ResourceLimit, "Seeing kernel exceeds 2047 pixels or memory limit.")
                    .at("/pixel_scale_arcsec"));
            }
            let spikes = self.plan_spikes(side, scale, band.filter.pivot_nm, budget)?;
            let final_side = spikes.as_ref().map_or(side, |s| s.cross().side);
            self.check_matching(final_side, scale, budget)?;
            return Ok((band, scale, Model::Ground { seeing, side, spikes }, final_side));
        }
        if self.seeing_fwhm_arcsec.is_some() {
            return Err(Error::invalid("/seeing_fwhm_arcsec", "Seeing applies to Rubin and HSC only."));
        }
        let psf = band.psf.ok_or_else(|| {
            Error::invalid(
                "/filter",
                "This band has calibration only. Supply a PSF or choose a band with a reference in telescope.list.",
            )
        })?;
        let use_optical = (scale / psf.pixel_scale_arcsec - 1.).abs() > 1e-10
            || (self.variant == Variant::Native && self.rotation_deg.rem_euclid(90.) != 0.);
        let (asset, input_scale) = match &psf.oversampled {
            Some(a) if use_optical => (a, psf.pixel_scale_arcsec / psf.oversample as f64),
            _ => (&psf.native, psf.pixel_scale_arcsec),
        };
        asset.check_budget(ctx)?;
        let [h, w] = asset.shape.expect("PSF asset shape");
        let rotate = if self.variant == Variant::Extended { 0. } else { self.rotation_deg };
        let side = resample::output_size(w, h, input_scale, scale, rotate, budget)?;
        if side < 3 {
            return Err(Error::invalid(
                "/pixel_scale_arcsec",
                "The entire PSF would fit in one pixel. Use a finer scale.",
            ));
        }
        let mut final_side = side;
        let extension = if self.variant == Variant::Extended {
            let size = self.extended_size_pixels.unwrap_or((2 * side + 1).max(255));
            // The small, windowed empirical ePSFs end before the diffraction
            // rays separate reliably from the halo. Upsampling adds no evidence.
            let spike_angles_deg = (psf.kind == "empirical").then(Vec::new);
            let ext = Extension { size, halo_slope: 3., spike_slope: 2., spike_angles_deg };
            ext.validate(side, side, budget.saturating_sub((8 * side * side) as u64)).map_err(|mut e| {
                if self.extended_size_pixels.is_some() && e.path.as_deref() == Some("/size") {
                    e.path = Some("/extended_size_pixels".into());
                }
                e.at("/variant")
            })?;
            final_side = if self.rotation_deg != 0. {
                resample::output_size(size, size, scale, scale, self.rotation_deg, budget)?
            } else {
                size
            };
            Some(ext)
        } else {
            None
        };
        self.check_matching(final_side, scale, budget)?;
        Ok((band, scale, Model::Space { psf, asset, input_scale, extension }, final_side))
    }

    pub(crate) fn requirement(&self, ctx:&Ctx, geom: Option<f64>) -> Result<Option<Value>> {
        let (_,_,model,_) = self.plan(ctx,geom)?;
        let Model::Space { asset,.. } = model else { return Ok(None) };
        let cached=asset.path(ctx,&psfs().release).is_ok_and(|p| p.is_file());
        Ok(Some(json!({"id":asset.id(&psfs().release),"cached":cached,
            "download_bytes": if cached {0} else {asset.wire_len()},"expanded_bytes":asset.bytes})))
    }

    pub(crate) fn preflight(&self, ctx: &Ctx, geom: Option<f64>) -> Result<u64> {
        let (_, _, _, side) = self.plan(ctx, geom)?;
        Ok((side * side * size_of::<f64>()) as u64)
    }

    pub(crate) fn make(&self, ctx: &Ctx, geom: Option<f64>) -> Result<(Image, Value, Value)> {
        let (band, scale, model, _) = self.plan(ctx, geom)?;
        let budget = ctx.exec.max_memory_bytes;
        let mut meta = json!({"kind":"reference","instrument":self.instrument,"filter":band.filter.filter,
            "variant":self.variant,"rotation_deg":self.rotation_deg,"pixel_scale_arcsec":scale});
        let mut boundary = None;
        let k = match model {
            Model::Ground { seeing, side, spikes } => {
                let mode = if seeing / scale < 1.5 { Discretization::Integrate } else { Discretization::Oversample };
                let options = KernelOptions { mode, factor: 8, ..Default::default() };
                let profile = Profile::moffat_from_fwhm(seeing / scale, 3.5);
                let (k, info) = psf::kernel(&profile, side, side, &options)?;
                meta["model"] = json!({"kind":"moffat","seeing_fwhm_arcsec":seeing,"alpha":3.5,"mode":mode,"oversample":(mode == Discretization::Oversample).then_some(8)});
                meta["prenormalization_sum"] = json!(info.prenormalization_sum);
                if seeing / scale < 1.5 {
                    ctx.warn("PSF_UNDERSAMPLED", "The seeing FWHM is below 1.5 pixels. Check the output scale.");
                }
                if let Some(spikes) = spikes {
                    let (kernel, retained) = spikes.cross().apply(&k, budget)?;
                    meta["model"]["diffraction"] = spikes.metadata(retained);
                    if self.variant == Variant::Extended {
                        meta["extended_size_pixels"] = json!(kernel.width);
                    }
                    kernel
                } else {
                    k
                }
            }
            Model::Space { psf, asset, input_scale, extension } => {
                let [h, w] = asset.shape.unwrap();
                let bytes = asset.read(ctx, &psfs().release)?;
                let input =
                    Image::new(w, h, bytes.as_chunks::<8>().0.iter().copied().map(f64::from_le_bytes).collect())?;
                drop(bytes);
                if scale < input_scale * 0.999 {
                    ctx.warn("PSF_UPSAMPLED","The requested grid is finer than the available PSF. Resampling cannot recover subpixel detail.");
                }
                meta["model"] = json!({"kind":psf.kind,"description":psf.description,"source_url":psf.source_url,
                    "attribution":psf.attribution,"source_sha256":psf.original.sha256,"input_scale_arcsec":input_scale,
                    "release":psfs().release,"asset":asset.asset,"sha256":asset.sha256});
                meta["detector"] = json!(psf.detector);
                if let Some(ext) = extension {
                    // A rotated bounding square has empty corners. Fit the unrotated
                    // detector image, then rotate the circularly tapered result.
                    let native = resample::resample(&input, input_scale, scale, 0., budget)?;
                    drop(input);
                    let (mut extended, info) = ext.apply(&native, budget).map_err(|e| e.at("/variant"))?;
                    drop(native);
                    meta["extension"] = json!(info);
                    meta["extended_size_pixels"] = json!(ext.size);
                    let note = if psf.kind == "empirical" {
                        "Only the halo is extrapolated. The empirical stamp is too small for reliable diffraction ray fitting."
                    } else {
                        "Reference wings are extrapolated. Fitted angles are before rotation. Check the taper at the final stretch."
                    };
                    ctx.warn("PSF_WINGS_MODELED", note);
                    if self.rotation_deg == 0. {
                        let sum = extended.sum();
                        for v in &mut extended.data {
                            *v /= sum;
                        }
                        extended
                    } else {
                        resample::resample(&extended, scale, scale, self.rotation_deg, budget)?
                    }
                } else {
                    let kernel = resample::resample(&input, input_scale, scale, self.rotation_deg, budget)?;
                    if self.rotation_deg.rem_euclid(90.) != 0. {
                        // Keep this value with the kernel so reusing a stored PSF
                        // gives the same cutoff diagnostic as an inline reference.
                        let ratio = input_scale / scale;
                        boundary = Some((w as f64 * ratio, h as f64 * ratio));
                    }
                    kernel
                }
            }
        };
        let (k, fwhm) = self.match_kernel(ctx, k, scale, &mut meta)?;
        if let Some((width, height)) = boundary {
            meta["boundary_peak"] = json!(rotated_boundary_peak(&k, width, height, self.rotation_deg));
        }
        meta["width"] = json!(k.width);
        meta["height"] = json!(k.height);
        let width = super::super::psf::measured_width(ctx, fwhm);
        meta["measured_fwhm_pixels"] = json!(width);
        meta["measured_fwhm_arcsec"] = json!(width.map(|w| w * scale));
        Ok((k, meta.clone(), meta))
    }
}

/// A rotated stamp is surrounded by zero padding. A nonzero output pixel
/// touches its true boundary if a corner reaches either edge in the input
/// coordinate frame. All distances here are in output pixels.
fn rotated_boundary_peak(kernel: &Image, width: f64, height: f64, angle: f64) -> f64 {
    let (sin, cos) = angle.rem_euclid(360.).to_radians().sin_cos();
    let radius = 0.5 * (cos.abs() + sin.abs());
    let mut peak = 0.0_f64;
    for (j, row) in kernel.data.chunks_exact(kernel.width).enumerate() {
        let y = j as f64 - (kernel.height / 2) as f64;
        for (i, &value) in row.iter().enumerate() {
            if value <= peak {
                continue;
            }
            let x = i as f64 - (kernel.width / 2) as f64;
            let u = x * cos + y * sin;
            let v = y * cos - x * sin;
            if u.abs() + radius >= width * 0.5 || v.abs() + radius >= height * 0.5 {
                peak = value;
            }
        }
    }
    peak
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotated_cutoff_follows_the_stamp_not_its_padded_bounding_box() {
        let mut input = Image::zeros(25, 25);
        input.data[12 * 25 + 12] = 100.;
        input.data[12 * 25 + 24] = 1.;
        for angle in [19., 45., -71.] {
            let k = resample::resample(&input, 1., 1., angle, u64::MAX).unwrap();
            assert!(k.data.chunks_exact(k.width).all(|r| r[0] == 0. && r[k.width - 1] == 0.));
            assert!(k.data[..k.width].iter().chain(&k.data[k.data.len() - k.width..]).all(|&v| v == 0.));
            let peak = rotated_boundary_peak(&k, 25., 25., angle);
            assert!(peak > 0.001 && peak <= 1. / 101. + 1e-12, "{angle}: {peak}");
        }
    }
}
