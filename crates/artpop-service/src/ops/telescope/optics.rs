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
    /// Counterclockwise from +x towards +y in the image plane.
    #[serde(default)]
    pub rotation_deg: f64,
    /// Omit to inherit the scene scale or use the native plate scale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_scale_arcsec: Option<f64>,
    /// Override the Moffat seeing FWHM for ground-based instruments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seeing_fwhm_arcsec: Option<f64>,
}

enum Model {
    Ground { seeing: f64, side: usize },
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

    fn plan(&self, ctx: &Ctx, geom: Option<f64>) -> Result<(Band, f64, Model)> {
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
        if let Some(default) = band.seeing() {
            if self.variant != Variant::Native || self.rotation_deg != 0. {
                return Err(Error::invalid(
                    "/variant",
                    "Ground references use circular Moffat seeing. Omit variant and rotation_deg.",
                ));
            }
            let seeing = self.seeing_fwhm_arcsec.unwrap_or(default);
            require_positive(seeing, "/seeing_fwhm_arcsec", "Seeing")?;
            let side = ((12. * seeing / scale).ceil() as usize | 1).max(31);
            if side > 2047 || (side * side * 8) as u64 > budget {
                return Err(Error::new(ErrorCode::ResourceLimit, "Seeing kernel exceeds 2047 pixels or memory limit.")
                    .at("/pixel_scale_arcsec"));
            }
            return Ok((band, scale, Model::Ground { seeing, side }));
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
        let extension = if self.variant == Variant::Extended {
            let size = (2 * side + 1).max(255);
            let ext = Extension { size, halo_slope: 3., spike_slope: 2., spike_angles_deg: None };
            ext.validate(side, side, budget.saturating_sub((8 * side * side) as u64)).map_err(|e| e.at("/variant"))?;
            if self.rotation_deg != 0. {
                resample::output_size(size, size, scale, scale, self.rotation_deg, budget)?;
            }
            Some(ext)
        } else {
            None
        };
        Ok((band, scale, Model::Space { psf, asset, input_scale, extension }))
    }

    pub(crate) fn preflight(&self, ctx: &Ctx, geom: Option<f64>) -> Result<()> {
        self.plan(ctx, geom).map(|_| ())
    }

    pub(crate) fn make(&self, ctx: &Ctx, geom: Option<f64>) -> Result<(Image, Value, Value)> {
        let (band, scale, model) = self.plan(ctx, geom)?;
        let budget = ctx.exec.max_memory_bytes;
        let mut meta = json!({"kind":"reference","instrument":self.instrument,"filter":band.filter.filter,
            "variant":self.variant,"rotation_deg":self.rotation_deg,"pixel_scale_arcsec":scale});
        let k = match model {
            Model::Ground { seeing, side } => {
                let mode = if seeing / scale < 1.5 { Discretization::Integrate } else { Discretization::Oversample };
                let options = KernelOptions { mode, factor: 8, ..Default::default() };
                let profile = Profile::moffat_from_fwhm(seeing / scale, 3.5);
                let (k, info) = psf::kernel(&profile, side, side, &options)?;
                meta["model"] = json!({"kind":"moffat","seeing_fwhm_arcsec":seeing,"alpha":3.5,"mode":mode,"oversample":(mode == Discretization::Oversample).then_some(8)});
                meta["prenormalization_sum"] = json!(info.prenormalization_sum);
                if seeing / scale < 1.5 {
                    ctx.warn("PSF_UNDERSAMPLED", "The seeing FWHM is below 1.5 pixels. Check the output scale.");
                }
                k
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
                    ctx.warn("PSF_WINGS_MODELED","Reference wings are extrapolated. Fitted angles are before rotation. Check the taper at the final stretch.");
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
                    resample::resample(&input, input_scale, scale, self.rotation_deg, budget)?
                }
            }
        };
        meta["width"] = json!(k.width);
        meta["height"] = json!(k.height);
        meta["measured_fwhm_pixels"] = json!(psf::measure_gaussian_fwhm_pix(&k));
        Ok((k, meta.clone(), meta))
    }
}
