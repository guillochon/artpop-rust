use super::{Instrument, Reference, Variant, filters};
use crate::{
    Ctx,
    ops::{
        imager::InstrumentSpec,
        population::{BuildRequest as PopulationRequest, IsochroneInput},
        psf::{BuildRequest, PsfSpec},
        simulate::{ObservationSpec, OutputsSpec, SourceSpec},
    },
};
use artpop_core::error::{Error, Result, require_positive};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Populate calibrated exposures and per-band optics from the pinned library.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    pub instrument: Instrument,
    /// Ordered bands. Alternatively give observations with individual overrides.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<String>,
    /// Exposure per band in seconds. Can be overridden on an observation.
    #[serde(default)]
    pub exposure_s: Option<f64>,
    #[serde(default)]
    pub detector: Option<String>,
    #[serde(default)]
    pub variant: Variant,
    #[serde(default)]
    pub rotation_deg: f64,
    #[serde(default)]
    pub seeing_fwhm_arcsec: Option<f64>,
    #[serde(default)]
    pub read_noise_electrons: Option<f64>,
    /// Override all default sky levels. Per-observation sky takes precedence.
    #[serde(default)]
    pub sky_sb_mag_arcsec2: Option<f64>,
}

impl Preset {
    /// Expand short names only for MIST inputs and only within the selected
    /// camera. For example, ACS and UVIS both have a distinct F606W column.
    pub(crate) fn bind_mist(
        &mut self,
        population: &mut PopulationRequest,
        source: &mut SourceSpec,
        observations: &mut [ObservationSpec],
        outputs: &mut OutputsSpec,
    ) -> Result<()> {
        let IsochroneInput::Mist(mist) = &mut population.isochrone else { return Ok(()) };
        let prefix = match self.instrument {
            Instrument::Acs => "ACS_WFC_",
            Instrument::Uvis => "WFC3_UVIS_",
            Instrument::Ir => "WFC3_IR_",
            Instrument::Rubin => "LSST_",
            Instrument::Hsc => "hsc_",
            // These already have version-aware aliases in core::filters.
            Instrument::Roman | Instrument::Nircam => return Ok(()),
        };
        let columns: Vec<_> = filters()
            .entries
            .iter()
            .filter(|f| f.instrument == self.instrument)
            .map(|f| (&f.filter, format!("{prefix}{}", f.filter)))
            .collect();
        let expand = |name: &mut String| {
            if let Some((_, column)) = columns.iter().find(|(short, _)| self.instrument.matches(name, short)) {
                name.clone_from(column);
            }
        };
        for name in self
            .filters
            .iter_mut()
            .chain(observations.iter_mut().map(|o| &mut o.bandpass))
            .chain(mist.filters.iter_mut().flatten())
            .chain(outputs.rgb.iter_mut().filter_map(|r| r.bands.as_mut()).flatten())
        {
            expand(name);
        }
        if let Some(limit) = &mut population.mag_limit {
            expand(&mut limit.band);
        }
        if let crate::types::CountOrMass::TotalMag { band, .. } = &mut population.normalization {
            expand(band);
        }
        let expand_map = |map: &mut indexmap::IndexMap<String, f64>, path: &str| -> Result<()> {
            for (mut name, value) in std::mem::take(map) {
                expand(&mut name);
                if map.insert(name.clone(), value).is_some() {
                    return Err(Error::invalid(path, format!("Duplicate values for MIST column {name}.")));
                }
            }
            Ok(())
        };
        if let crate::types::Extinction::PerBand(map) = &mut population.extinction_mag {
            expand_map(map, "/population/extinction_mag")?;
        }
        if let Some(inline) = &mut source.inline_stars {
            for i in 0..inline.stars.len() {
                let path = inline.star_pointer("/source/inline_stars", i);
                expand_map(&mut inline.stars[i].mags, &format!("{path}/mags"))?;
            }
        }
        Ok(())
    }

    pub(crate) fn apply(
        &self,
        ctx: &Ctx,
        observations: &mut Vec<ObservationSpec>,
        instrument: &mut Option<InstrumentSpec>,
        shared_psf: bool,
    ) -> Result<(f64, Value)> {
        if instrument.is_some() {
            return Err(Error::invalid("/instrument", "Use either telescope or a manual instrument specification."));
        }
        if !self.filters.is_empty() && !observations.is_empty() {
            return Err(Error::invalid(
                "/telescope/filters",
                "Use telescope.filters or observations to choose bands, not both.",
            ));
        }
        if let Some(s) = self.exposure_s {
            require_positive(s, "/telescope/exposure_s", "Exposure")?;
        }
        if let Some(seeing) = self.seeing_fwhm_arcsec {
            require_positive(seeing, "/telescope/seeing_fwhm_arcsec", "Seeing")?;
            if !self.instrument.ground() {
                return Err(Error::invalid("/telescope/seeing_fwhm_arcsec", "Seeing applies to ground surveys only."));
            }
        }
        let noise = self.read_noise_electrons.unwrap_or_else(|| self.instrument.noise());
        if noise < 0. {
            return Err(Error::invalid("/telescope/read_noise_electrons", "Read noise must be nonnegative."));
        }
        for f in &self.filters {
            observations.push(ObservationSpec {
                bandpass: f.clone(),
                psf: None,
                exposure_s: None,
                sky_sb_mag_arcsec2: None,
            });
        }
        if observations.is_empty() {
            return Err(Error::invalid("/telescope/filters", "Supply filters or observations."));
        }
        let mut scale = f64::INFINITY;
        let mut calibrations = Vec::new();
        let mut zero_points = indexmap::IndexMap::new();
        let mut seen = Vec::new();
        for (i, obs) in observations.iter_mut().enumerate() {
            let path = if self.filters.is_empty() {
                format!("/observations/{i}/bandpass")
            } else {
                format!("/telescope/filters/{i}")
            };
            let band = self
                .instrument
                .resolve(&obs.bandpass, self.detector.as_deref(), &path)
                .map_err(|e| if e.path.as_deref() == Some("/detector") { e.under("/telescope") } else { e })?;
            let f = band.filter;
            if seen.contains(&f.filter) {
                return Err(Error::invalid(&path, "Duplicate telescope filter or alias."));
            }
            seen.push(f.filter.clone());
            scale = scale.min(band.scale());
            zero_points.insert(obs.bandpass.clone(), f.zero_point_ab);
            obs.exposure_s = obs.exposure_s.or(self.exposure_s);
            obs.sky_sb_mag_arcsec2 = obs.sky_sb_mag_arcsec2.or(self.sky_sb_mag_arcsec2).or(Some(band.sky()));
            let preset_psf = !shared_psf && obs.psf.is_none();
            if preset_psf {
                if band.psf.is_none() && !self.instrument.ground() {
                    return Err(Error::invalid(
                        &path,
                        "This band has calibration only. Supply a PSF or select a band with a reference in telescope.list.",
                    ));
                }
                obs.psf = Some(PsfSpec::Build(BuildRequest::Reference(Reference {
                    instrument: self.instrument,
                    filter: Some(f.filter.clone()),
                    detector: self.detector.clone(),
                    variant: self.variant,
                    rotation_deg: self.rotation_deg,
                    pixel_scale_arcsec: None,
                    seeing_fwhm_arcsec: self.seeing_fwhm_arcsec,
                })));
            }
            ctx.note_data(f.curve.id(&filters().release));
            calibrations.push(json!({"bandpass":obs.bandpass,"filter":f.filter,"exposure_s":obs.exposure_s,
                "detector":band.psf.map(|p|&p.detector),"zero_point_ab":f.zero_point_ab,"pivot_nm":f.pivot_nm,
                "native_scale_arcsec":band.scale(),"sky_sb_mag_arcsec2":obs.sky_sb_mag_arcsec2,"preset_psf":preset_psf,
                "calibration":f.description,"source_url":f.source_url,"curve_sha256":f.curve.sha256}));
        }
        *instrument = Some(InstrumentSpec::Instrumental {
            zero_points,
            magnitude_system: "AB".into(),
            read_noise_electrons: noise,
        });
        Ok((
            scale,
            json!({"instrument":self.instrument,"read_noise_electrons":noise,"filter_release":filters().release,
            "bands":calibrations,"assumptions":"Single effective exposure per band. Sky and read noise are representative unless overridden."}),
        ))
    }
}
