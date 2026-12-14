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
use artpop_core::error::{Error, Result, require_nonnegative, require_positive};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum BandValue<T = f64> {
    All(T),
    PerBand(indexmap::IndexMap<String, T>),
}

impl<T: Clone> BandValue<T> {
    // Resolve against just the references the preset will actually generate.
    // For example, a scalar leaves explicit PSFs alone, but naming an
    // overridden band in a map is almost certainly a mistake.
    fn resolve(
        &self,
        instrument: Instrument,
        bands: &[(usize, &str)],
        path: &str,
        validate: impl Fn(&T, &str) -> Result<()>,
    ) -> Result<Vec<Option<T>>> {
        if bands.is_empty() {
            return Err(Error::invalid(path, "This setting needs at least one telescope-generated PSF."));
        }
        match self {
            Self::All(value) => {
                validate(value, path)?;
                Ok(vec![Some(value.clone()); bands.len()])
            }
            Self::PerBand(map) => {
                if map.is_empty() {
                    return Err(Error::invalid(path, "Supply at least one filter value."));
                }
                let mut values = vec![None; bands.len()];
                for (name, value) in map {
                    let Some(i) = bands.iter().position(|(_, band)| instrument.matches(name, band)) else {
                        return Err(Error::invalid(path, format!("No telescope-generated PSF for filter {name}.")));
                    };
                    if values[i].replace(value.clone()).is_some() {
                        return Err(Error::invalid(path, format!("Duplicate aliases for filter {}.", bands[i].1)));
                    }
                    validate(value, &format!("{path}/{name}"))?;
                }
                Ok(values)
            }
        }
    }
}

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
    /// Odd side in output pixels before rotation, only for variant=extended (maximum 2047).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extended_size_pixels: Option<usize>,
    /// Additional Gaussian sigma in output pixels, scalar or partial filter map.
    #[serde(default, alias = "gaussian_blur_sigma_pixels", skip_serializing_if = "Option::is_none")]
    pub blur_sigma_pixels: Option<BandValue>,
    /// Broaden to a Gaussian core FWHM in arcsec, scalar or partial filter map.
    /// Mutually exclusive with blur_sigma_pixels. Omitted bands remain unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_fwhm_arcsec: Option<BandValue>,
    #[serde(default)]
    pub rotation_deg: f64,
    #[serde(default)]
    pub seeing_fwhm_arcsec: Option<f64>,
    /// Enable modeled diffraction on Rubin seeing PSFs (default true for Rubin).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diffraction_spikes: Option<bool>,
    /// Equal-weight Rubin exposure offsets, shared list or partial filter map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spike_rotations_deg: Option<BandValue<Vec<f64>>>,
    #[serde(default)]
    pub read_noise_electrons: Option<f64>,
    /// Override all default sky levels. Per-observation sky takes precedence.
    #[serde(default)]
    pub sky_sb_mag_arcsec2: Option<f64>,
}

impl Preset {
    /// Match aliases only within the chosen camera. Both ACS and UVIS have a
    /// distinct F606W column. Imported tables retain their actual column names.
    pub(crate) fn bind_columns(
        &mut self,
        population: Option<(&mut PopulationRequest, &mut SourceSpec)>,
        observations: &mut [ObservationSpec],
        outputs: &mut OutputsSpec,
        available: Option<&[String]>,
    ) -> Result<()> {
        if available.is_none() && !matches!(&population, Some((p,_)) if matches!(p.isochrone, IsochroneInput::Mist(_))) {
            return Ok(());
        }
        let prefix = match self.instrument {
            Instrument::Acs => "ACS_WFC_",
            Instrument::Uvis => "WFC3_UVIS_",
            Instrument::Ir => "WFC3_IR_",
            Instrument::Rubin => "LSST_",
            Instrument::Hsc => "hsc_",
            // These already have version-aware aliases in core::filters.
            Instrument::Roman | Instrument::Nircam if available.is_none() => return Ok(()),
            _ => "",
        };
        let columns: Vec<_> = filters()
            .entries
            .iter()
            .filter(|f| f.instrument == self.instrument)
            .filter_map(|f| {
                let name = if let Some(bands) = available {
                    let mut matches = bands.iter().filter(|b| self.instrument.matches(b, &f.filter));
                    let first = matches.next()?;
                    if matches.next().is_some() { return None; } // Ambiguous. Require an exact column.
                    first.clone()
                } else {
                    format!("{prefix}{}", f.filter)
                };
                Some((&f.filter, name))
            })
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
            .chain(outputs.rgb.iter_mut().filter_map(|r| r.bands.as_mut()).flatten())
        {
            expand(name);
        }
        let Some((population, source)) = population else { return Ok(()) };
        if let IsochroneInput::Mist(mist) = &mut population.isochrone {
            for filter in mist.filters.iter_mut().flatten() {
                expand(filter);
            }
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
                    return Err(Error::invalid(path, format!("Duplicate values for column {name}.")));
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

    pub(crate) fn bind_field_csv(&self, csv: &mut super::super::catalog::SceneCsv, observations: &[ObservationSpec]) -> Result<()> {
        let path = "/field/csv/magnitude_columns";
        for (name, column) in std::mem::take(&mut csv.magnitude_columns) {
            let observed = observations.iter().find(|o| filters().entries.iter().any(|f| {
                f.instrument == self.instrument && self.instrument.matches(&o.bandpass, &f.filter)
                    && self.instrument.matches(&name, &f.filter)
            }));
            let key = observed.map_or(name, |o| o.bandpass.clone());
            if csv.magnitude_columns.insert(key.clone(), column).is_some() {
                return Err(Error::invalid(path, format!("Duplicate field columns for {key}.")));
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
        if self.blur_sigma_pixels.is_some() && self.target_fwhm_arcsec.is_some() {
            return Err(Error::invalid(
                "/telescope/target_fwhm_arcsec",
                "Choose blur_sigma_pixels or target_fwhm_arcsec.",
            ));
        }
        let mut preset_bands = Vec::new();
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
                preset_bands.push((i, f.filter.as_str()));
            }
            ctx.note_data(f.curve.id(&filters().release));
            calibrations.push(json!({"bandpass":obs.bandpass,"filter":f.filter,"exposure_s":obs.exposure_s,
                "detector":band.psf.map(|p|&p.detector),"zero_point_ab":f.zero_point_ab,"pivot_nm":f.pivot_nm,
                "native_scale_arcsec":band.scale(),"sky_sb_mag_arcsec2":obs.sky_sb_mag_arcsec2,"preset_psf":preset_psf,
                "calibration":f.description,"source_url":f.source_url,"curve_sha256":f.curve.sha256}));
        }
        if self.extended_size_pixels.is_some() && (self.variant != Variant::Extended || preset_bands.is_empty()) {
            return Err(Error::invalid(
                "/telescope/extended_size_pixels",
                "Set variant=extended on a telescope-generated PSF.",
            ));
        }
        let widths = if let Some(sigma) = &self.blur_sigma_pixels {
            sigma.resolve(self.instrument, &preset_bands, "/telescope/blur_sigma_pixels", |v, p| {
                require_nonnegative(*v, p, "PSF matching value")
            })?
        } else if let Some(target) = &self.target_fwhm_arcsec {
            target.resolve(self.instrument, &preset_bands, "/telescope/target_fwhm_arcsec", |v, p| {
                require_positive(*v, p, "PSF matching value")
            })?
        } else {
            vec![None; preset_bands.len()]
        };
        if self.diffraction_spikes.is_some() && (self.instrument != Instrument::Rubin || preset_bands.is_empty()) {
            return Err(Error::invalid("/telescope/diffraction_spikes", "This option requires a Rubin preset PSF."));
        }
        let rotations = if let Some(angles) = &self.spike_rotations_deg {
            let path = "/telescope/spike_rotations_deg";
            if self.instrument != Instrument::Rubin || self.diffraction_spikes == Some(false) {
                return Err(Error::invalid(path, "Rotations require Rubin diffraction spikes."));
            }
            angles.resolve(self.instrument, &preset_bands, path, |v, p| {
                if !(1..=128).contains(&v.len()) {
                    return Err(Error::invalid(p, "Use 1 to 128 orientations."));
                }
                Ok(())
            })?
        } else {
            vec![None; preset_bands.len()]
        };
        for (((i, filter), width), spike_rotations_deg) in preset_bands.into_iter().zip(widths).zip(rotations) {
            observations[i].psf = Some(PsfSpec::Build(BuildRequest::Reference(Reference {
                instrument: self.instrument,
                filter: Some(filter.to_owned()),
                detector: self.detector.clone(),
                variant: self.variant,
                extended_size_pixels: self.extended_size_pixels,
                blur_sigma_pixels: self.blur_sigma_pixels.as_ref().and(width),
                target_fwhm_arcsec: self.target_fwhm_arcsec.as_ref().and(width),
                rotation_deg: self.rotation_deg,
                diffraction_spikes: self.diffraction_spikes,
                spike_rotations_deg,
                pixel_scale_arcsec: None,
                seeing_fwhm_arcsec: self.seeing_fwhm_arcsec,
            })));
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
