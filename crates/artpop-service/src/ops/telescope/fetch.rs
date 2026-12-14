use super::{Instrument, filters, library::Filter, psfs};
use crate::{
    Ctx, OpOutput,
    ops::filters::{CurveInput, ImportRequest, TransmissionKind, import},
};
use artpop_core::error::{Error, ErrorCode, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::io::Read;

#[derive(Debug, Copy, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Sampling {
    /// Skip PSFs and only import the requested filter curves.
    None,
    #[default]
    Native,
    /// Native kernels and optical grids where available. Recommended before offline resampling.
    Both,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FetchRequest {
    pub instrument: Instrument,
    pub filters: Vec<String>,
    #[serde(default)]
    pub detector: Option<String>,
    #[serde(default)]
    pub psfs: Sampling,
    /// Create a filters artifact for use with instrument.kind=filter_curves.
    #[serde(default = "yes")]
    pub curves: bool,
}

impl Filter {
    fn curve(&self, ctx: &Ctx, name: &str) -> Result<CurveInput> {
        let bytes = self.curve.read(ctx, &filters().release)?;
        let invalid = || Error::new(ErrorCode::DataCorrupt, format!("Invalid {} reference curve.", self.filter));
        let (wave, area) = if self.instrument.ground() {
            // Fetch original observatory data directly. Read only the indexed
            // HSC member, never extract an archive onto the filesystem.
            let text = if self.instrument == Instrument::Hsc {
                let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(bytes.as_slice()));
                let member = self.profile_id.as_deref().ok_or_else(invalid)?;
                let mut contents = String::new();
                for row in tar.entries().map_err(|_| invalid())? {
                    let entry = row.map_err(|_| invalid())?;
                    if entry.path_bytes().as_ref() == member.as_bytes() {
                        entry.take(1024 * 1024).read_to_string(&mut contents).map_err(|_| invalid())?;
                        break;
                    }
                }
                contents
            } else {
                String::from_utf8(bytes).map_err(|_| invalid())?
            };
            let divisor = if self.instrument == Instrument::Hsc { 1e4 } else { 1e3 };
            let aperture = self.collecting_area_m2.ok_or_else(invalid)?;
            let mut wave = Vec::new();
            let mut area = Vec::new();
            for line in text.lines().map(str::trim).filter(|s| !s.is_empty() && !s.starts_with('#')) {
                let mut values = line.split_whitespace().filter_map(|s| s.parse::<f64>().ok());
                wave.push(values.next().ok_or_else(invalid)? / divisor);
                area.push(values.next().ok_or_else(invalid)? * aperture);
            }
            (wave, area)
        } else {
            let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
            let table = artpop_io::csv::parse(text, None)?;
            (table.require("wave", "/filters")?.to_vec(), table.require("trans", "/filters")?.to_vec())
        };
        Ok(CurveInput {
            name: name.into(),
            path: None,
            wavelength: Some(wave),
            transmission: Some(area),
            wavelength_unit: "um".into(),
            wavelength_column: "wave".into(),
            transmission_column: "trans".into(),
            transmission_kind: TransmissionKind::EffectiveAreaM2,
        })
    }
}

impl FetchRequest {
    fn bands(&self) -> Result<Vec<super::Band>> {
        if self.filters.is_empty() {
            return Err(Error::invalid("/filters", "Select at least one band from telescope.list."));
        }
        if !self.curves && (self.psfs == Sampling::None || self.instrument.ground()) {
            return Err(Error::invalid(
                "/curves",
                "There are no assets to download. Ground seeing is generated offline.",
            ));
        }
        let mut bands = Vec::new();
        for (i, name) in self.filters.iter().enumerate() {
            let path = format!("/filters/{i}");
            let b = self.instrument.resolve(name, self.detector.as_deref(), &path)?;
            if bands.iter().any(|x: &super::Band| x.filter.filter == b.filter.filter) {
                return Err(Error::invalid(&path, "Duplicate filter or alias."));
            }
            if self.psfs != Sampling::None && !self.instrument.ground() && b.psf.is_none() {
                return Err(Error::invalid(
                    &path,
                    "Only calibration is available. Set psfs to none for curve-only downloads.",
                ));
            }
            bands.push(b);
        }
        Ok(bands)
    }

    pub(crate) fn preflight(&self, ctx: &Ctx) -> Result<()> {
        for b in self.bands()? {
            if self.curves {
                b.filter.curve.check_budget(ctx)?;
            }
            if self.psfs != Sampling::None
                && let Some(p) = b.psf
            {
                p.native.check_budget(ctx)?;
                if self.psfs == Sampling::Both
                    && let Some(a) = &p.oversampled
                {
                    a.check_budget(ctx)?;
                }
            }
        }
        Ok(())
    }
}

pub fn fetch(ctx: &Ctx, req: FetchRequest) -> Result<OpOutput> {
    let bands = req.bands()?;
    let mut curves = Vec::new();
    let mut files = Vec::new();
    for (name, band) in req.filters.iter().zip(bands) {
        if req.psfs != Sampling::None
            && let Some(p) = band.psf
        {
            let optical = p.oversampled.as_ref().filter(|_| req.psfs == Sampling::Both);
            for a in std::iter::once(&p.native).chain(optical) {
                a.read(ctx, &psfs().release)?;
                files.push(json!({"filter":name,"id":a.id(&psfs().release),"path":a.path(ctx,&psfs().release)?}));
            }
        }
        if req.curves {
            curves.push(band.filter.curve(ctx, name)?);
            let a = &band.filter.curve;
            files.push(json!({"filter":name,"id":a.id(&filters().release),"path":a.path(ctx,&filters().release)?}));
        }
    }
    let mut result = if curves.is_empty() {
        OpOutput::new(json!({}))
    } else {
        import(ctx, ImportRequest { curves, magnitude_system: "AB".into() })?
    };
    result.result["files"] = json!(files);
    Ok(result)
}
