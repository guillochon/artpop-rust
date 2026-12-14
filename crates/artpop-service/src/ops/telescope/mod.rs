//! Instrument reference data and the common telescope preset resolver.
//! Photometric zero points are in the pinned filter index. Detector kernels
//! and full curves are independent, on-demand downloads.
mod fetch;
mod library;
mod matching;
mod optics;
mod preset;
mod rubin;

pub use fetch::{FetchRequest, fetch};
use library::{Filter, Psf, filters, psfs};
pub use optics::{Reference, Variant};
pub use preset::{BandValue, Preset};

use crate::{Ctx, OpOutput};
use artpop_core::error::{Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum Instrument {
    #[serde(rename = "Roman_WFI", alias = "Roman")]
    Roman,
    #[serde(rename = "JWST_NIRCam", alias = "JWST")]
    Nircam,
    #[serde(rename = "HST_ACS_WFC", alias = "ACS_WFC")]
    Acs,
    #[serde(rename = "HST_WFC3_UVIS", alias = "WFC3_UVIS")]
    Uvis,
    #[serde(rename = "HST_WFC3_IR", alias = "WFC3_IR")]
    Ir,
    #[serde(rename = "Rubin_LSST", alias = "LSST", alias = "Rubin")]
    Rubin,
    #[serde(rename = "Subaru_HSC", alias = "HSC")]
    Hsc,
}

impl Instrument {
    fn ground(self) -> bool {
        matches!(self, Self::Rubin | Self::Hsc)
    }

    // Strip prefixes only in the context of this instrument. The same filter
    // label on different cameras does not imply identical photometry.
    fn matches(self, name: &str, short: &str) -> bool {
        let prefixes: &[&str] = match self {
            Self::Roman | Self::Nircam => return artpop_core::filters::bands_match(name, short),
            Self::Acs => &["ACS_WFC_", "HST_ACS_WFC_"],
            Self::Uvis => &["WFC3_UVIS_", "HST_WFC3_UVIS_"],
            Self::Ir => &["WFC3_IR_", "HST_WFC3_IR_"],
            Self::Rubin => &["LSST_", "Rubin_LSST_"],
            Self::Hsc => &["hsc_", "Subaru_HSC_"],
        };
        // A bare R, I or U can be Johnson photometry. Only a camera prefix
        // disambiguates these names from the lowercase survey passbands.
        let bare = if self.ground() { name == short } else { name.eq_ignore_ascii_case(short) };
        bare || prefixes.iter().any(|p| name.eq_ignore_ascii_case(&format!("{p}{short}")))
    }

    fn resolve(self, band: &str, detector: Option<&str>, path: &str) -> Result<Band> {
        let table = filters().entries.iter().filter(|f| f.instrument == self);
        let mut matching = table.clone().filter(|f| self.matches(band, &f.filter));
        let Some(first) = matching.next() else {
            let mut available: Vec<_> = table.map(|f| f.filter.clone()).collect();
            available.sort();
            available.dedup();
            return Err(Error::unknown_filter(path, band, &available));
        };
        let requested = detector.or(if self == Self::Roman { Some("SCA02") } else { None });
        let accepts = |d: &str| requested.is_none_or(|name| d.eq_ignore_ascii_case(name));
        let filter = std::iter::once(first)
            .chain(matching)
            .find(|f| f.detector.is_empty() || accepts(&f.detector))
            .ok_or_else(|| Error::invalid("/detector", "Detector unavailable for this filter. See telescope.list."))?;
        let psf =
            psfs().entries.iter().find(|p| p.instrument == self && p.filter == filter.filter && accepts(&p.detector));
        if detector.is_some() && psf.is_none() {
            return Err(Error::invalid("/detector", "No matching detector reference. See telescope.list."));
        }
        Ok(Band { filter, psf })
    }

    fn noise(self) -> f64 {
        match self {
            Self::Roman => 5.6,
            Self::Nircam => 6.,
            Self::Acs => 4.,
            Self::Uvis => 3.1,
            Self::Ir => 12.,
            Self::Rubin => 5.,
            Self::Hsc => 4.5,
        }
    }
}

#[derive(Debug, Copy, Clone)]
struct Band {
    filter: &'static Filter,
    psf: Option<&'static Psf>,
}

impl Band {
    fn scale(self) -> f64 {
        self.psf.map_or_else(
            || match self.filter.instrument {
                Instrument::Hsc => 0.168,
                Instrument::Rubin => 0.20,
                Instrument::Acs => 0.05,
                Instrument::Uvis => 0.04,
                Instrument::Ir => 0.13,
                Instrument::Roman => 0.11,
                Instrument::Nircam => {
                    if self.filter.pivot_nm > 2400. {
                        0.063
                    } else {
                        0.0311
                    }
                }
            },
            |p| p.pixel_scale_arcsec,
        )
    }

    // Illustrative observing conditions only. The measured throughput and the
    // assumed sky/seeing must be independently replaceable.
    fn sky(self) -> f64 {
        use Instrument::*;
        let b = self.filter.filter.as_str();
        self.filter.sky_sb_mag_arcsec2.unwrap_or_else(|| match self.filter.instrument {
            Rubin => match b {
                "u" => 23.05,
                "g" => 22.2,
                "r" => 21.2,
                "i" => 20.4,
                "z" => 19.6,
                _ => 18.6,
            },
            Hsc => match b {
                "g" => 22.1,
                "r" => 21.1,
                "i" => 20.3,
                "z" => 19.4,
                _ => 18.3,
            },
            Nircam => match b {
                "F070W" | "F090W" => 23.5,
                "F115W" | "F150W" | "F150W2" => 23.8,
                "F200W" | "F277W" => 24.0,
                "F444W" => 22.4,
                _ => 23.3,
            },
            Ir => 22.,
            Acs | Uvis => match b {
                "F275W" | "F336W" => 24.,
                "F435W" | "F438W" | "F475W" => 22.5,
                "F814W" | "F850LP" => 22.,
                _ => 22.2,
            },
            Roman => unreachable!("WFI release includes background rates"),
        })
    }

    fn seeing(self) -> Option<f64> {
        let b = self.filter.filter.as_str();
        match self.filter.instrument {
            Instrument::Rubin => Some(match b {
                "u" => 0.81,
                "g" => 0.77,
                "r" => 0.73,
                "i" => 0.71,
                "z" => 0.69,
                _ => 0.68,
            }),
            Instrument::Hsc => Some(match b {
                "g" => 0.75,
                "r" => 0.70,
                "i" => 0.60,
                "z" => 0.65,
                _ => 0.68,
            }),
            _ => None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListRequest {
    /// Omit for all instruments, including filters with calibration only.
    #[serde(default)]
    pub instrument: Option<Instrument>,
}

pub fn list(_ctx: &Ctx, req: ListRequest) -> Result<OpOutput> {
    let mut entries = Vec::new();
    for f in &filters().entries {
        if req.instrument.is_some_and(|i| i != f.instrument) {
            continue;
        }
        let band =
            f.instrument.resolve(&f.filter, (!f.detector.is_empty()).then_some(f.detector.as_str()), "/filter")?;
        let psf = band.psf;
        entries.push(json!({
            "instrument": f.instrument, "filter": f.filter, "detector":psf.map(|p|&p.detector),
            "psf_kind":psf.map(|p|p.kind.as_str()).or_else(||band.seeing().map(|_|"moffat")),
            "pixel_scale_arcsec":band.scale(),"zero_point_ab":f.zero_point_ab,"pivot_nm":f.pivot_nm,
            "sky_sb_mag_arcsec2":band.sky(),"read_noise_electrons":f.instrument.noise(),
            "diffraction_spikes":f.instrument == Instrument::Rubin,
            "seeing_fwhm_arcsec":band.seeing(),"native_download_bytes":psf.map(|p|p.native.wire_len()),
            "optical_grid":psf.is_some_and(|p|p.oversampled.is_some())
        }));
    }
    Ok(OpOutput::new(json!({"psf_release":psfs().release,"filter_release":filters().release,"bands":entries})))
}
