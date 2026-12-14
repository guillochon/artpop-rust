//! Instrument descriptions and magnitude/count conversions.

use crate::types::{ArtifactInput, Quantity};
use crate::{Ctx, OpOutput};
use artpop_core::error::{Error, Result};
use artpop_core::filters::catalog;
use artpop_core::imager::{BandProperties, Calibration, Instrument, fnu_from_ab};
use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

fn d10() -> Quantity {
    Quantity::new(10.0, "m")
}
fn ab() -> String {
    "AB".into()
}

/// End-to-end optical+detector throughput fraction (defaults to `1.0` for ArtPop 0.1.2 parity).
///
/// Tracks whether the caller omitted `efficiency` so [`InstrumentSpec::build`] can warn about
/// implicit ideal 100% throughput while still copying the resolved `1.0` into `resolved_request`
/// and exposing a plain JSON `number` (default `1.0`, `exclusiveMinimum: 0`) in JSON Schema.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EfficiencySpec {
    value: f64,
    defaulted: bool,
}

impl EfficiencySpec {
    /// Construct an explicit caller-supplied efficiency value (will not emit `DEFAULT_IDEAL_EFFICIENCY`).
    pub fn explicit(value: f64) -> Self {
        Self { value, defaulted: false }
    }

    /// Numeric efficiency multiplier.
    pub fn value(&self) -> f64 {
        self.value
    }

    /// Whether `efficiency` was omitted and defaulted to `1.0`.
    pub fn is_defaulted(&self) -> bool {
        self.defaulted
    }
}

impl From<f64> for EfficiencySpec {
    fn from(value: f64) -> Self {
        Self::explicit(value)
    }
}

impl Default for EfficiencySpec {
    fn default() -> Self {
        Self { value: 1.0, defaulted: true }
    }
}

impl Serialize for EfficiencySpec {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_f64(self.value)
    }
}

impl<'de> Deserialize<'de> for EfficiencySpec {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        f64::deserialize(deserializer).map(Self::explicit)
    }
}

impl JsonSchema for EfficiencySpec {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Efficiency".into()
    }

    fn json_schema(_gen: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "number",
            "format": "double",
            "exclusiveMinimum": 0.0,
            "default": 1.0,
            "description": "End-to-end optical+detector throughput fraction (default 1.0 for ArtPop 0.1.2 parity). For physical, bandpasses, and dimensionless-throughput filter_curves (whose equivalent width divides out peak transmission), supply realistic end-to-end throughput or use kind=\"instrumental\" with published per-band AB zero points. For effective_area_m2 filter_curves, effective area already incorporates total throughput so 1.0 is physically exact and other positive values act as optional multiplicative flux corrections."
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BandWidth {
    pub dlam: Quantity,
    pub lam_eff: Quantity,
}

/// Exactly one calibration path (no silent precedence).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum InstrumentSpec {
    /// Bundled filter properties of one or more photometric systems (AB magnitudes).
    Physical {
        photometric_systems: Vec<String>,
        #[serde(default = "d10")]
        diameter: Quantity,
        #[serde(default)]
        efficiency: EfficiencySpec,
        #[serde(default)]
        read_noise_electrons: f64,
        #[serde(default = "ab")]
        magnitude_system: String,
    },
    /// Explicit band widths and effective wavelengths (AB magnitudes).
    Bandpasses {
        bands: IndexMap<String, BandWidth>,
        #[serde(default = "d10")]
        diameter: Quantity,
        #[serde(default)]
        efficiency: EfficiencySpec,
        #[serde(default)]
        read_noise_electrons: f64,
        #[serde(default = "ab")]
        magnitude_system: String,
    },
    /// Properties computed from a `filters.import` catalog (AB magnitudes).
    ///
    /// Dimensionless `throughput` curves divide out peak transmission (`dlam = int T dlam / max(T)`),
    /// so `efficiency` supplies the overall throughput scale. `effective_area_m2` curves already
    /// integrate aperture area and end-to-end throughput into exact AB zero points, so `efficiency = 1.0`
    /// is physically exact (and any other positive value applies a multiplicative flux-scaling factor
    /// without triggering `EFFICIENCY_ABOVE_UNITY`).
    FilterCurves {
        catalog: ArtifactInput,
        #[serde(default = "d10")]
        diameter: Quantity,
        #[serde(default)]
        efficiency: EfficiencySpec,
        #[serde(default)]
        read_noise_electrons: f64,
        #[serde(default = "ab")]
        magnitude_system: String,
    },
    /// Instrumental zero points: the magnitude giving 1 count per second.
    Instrumental {
        zero_points: IndexMap<String, f64>,
        #[serde(default = "ab")]
        magnitude_system: String,
        #[serde(default)]
        read_noise_electrons: f64,
    },
}

fn warn_physical_efficiency(ctx: &Ctx, efficiency: EfficiencySpec) {
    if efficiency.is_defaulted() {
        ctx.warn(
            "DEFAULT_IDEAL_EFFICIENCY",
            "instrument.efficiency was omitted and defaulted to 1.0 (ideal 100% throughput, ArtPop 0.1.2 parity). Set instrument.efficiency explicitly (even 1.0 if ideal throughput is intended), or use kind=\"instrumental\" with published per-band AB zero points or effective_area_m2 filter_curves for realistic telescope SNR.",
        );
    } else if efficiency.value() > 1.0 {
        ctx.warn(
            "EFFICIENCY_ABOVE_UNITY",
            format!(
                "instrument.efficiency is {} (> 1.0, exceeding 100% photon throughput); physical end-to-end throughput lies in (0, 1].",
                efficiency.value()
            ),
        );
    }
}

impl InstrumentSpec {
    pub fn build(&self, ctx: &Ctx, pointer: &str) -> Result<Instrument> {
        let meters = |q: &Quantity| -> Result<f64> { crate::units::length_m(q, &format!("{pointer}/diameter")) };
        let (inst, warn_eff) = match self {
            InstrumentSpec::Physical { photometric_systems, diameter, efficiency, read_noise_electrons, magnitude_system } => {
                let cat = catalog();
                let mut bands = Vec::new();
                for (i, s) in photometric_systems.iter().enumerate() {
                    let fs = cat.system_filters(s).ok_or_else(|| {
                        Error::invalid(&format!("{pointer}/photometric_systems/{i}"), format!("Unknown photometric system '{s}'."))
                            .with_details(json!({ "available": cat.systems }))
                    })?;
                    bands.extend(fs.into_iter().map(|f| BandProperties {
                        name: f.name.clone(),
                        dlam_angstrom: f.dlam_angstrom,
                        lam_eff_angstrom: f.lam_eff_angstrom,
                    }));
                }
                (
                    Instrument {
                        calibration: Calibration::Physical { bands, diameter_m: meters(diameter)?, efficiency: efficiency.value },
                        read_noise: *read_noise_electrons,
                        magnitude_system: magnitude_system.clone(),
                    },
                    Some(*efficiency),
                )
            }
            InstrumentSpec::Bandpasses { bands, diameter, efficiency, read_noise_electrons, magnitude_system } => {
                let b = bands
                    .iter()
                    .map(|(n, w)| {
                        Ok(BandProperties {
                            name: n.clone(),
                            dlam_angstrom: crate::units::wavelength_angstrom(&w.dlam, &format!("{pointer}/bands/{n}/dlam"))?,
                            lam_eff_angstrom: crate::units::wavelength_angstrom(&w.lam_eff, &format!("{pointer}/bands/{n}/lam_eff"))?,
                        })
                    })
                    .collect::<Result<_>>()?;
                (
                    Instrument {
                        calibration: Calibration::Physical { bands: b, diameter_m: meters(diameter)?, efficiency: efficiency.value },
                        read_noise: *read_noise_electrons,
                        magnitude_system: magnitude_system.clone(),
                    },
                    Some(*efficiency),
                )
            }
            InstrumentSpec::FilterCurves { catalog: c, diameter, efficiency, read_noise_electrons, magnitude_system } => {
                let l = ctx.store().load(&c.artifact_id, &format!("{pointer}/catalog/artifact_id"), &["filters"])?;
                let entries: Vec<serde_json::Value> = l.meta("filters")?;
                let with_zp = entries.iter().filter(|e| e.get("ab_zero_point").and_then(|v| v.as_f64()).is_some()).count();
                if with_zp > 0 && with_zp < entries.len() {
                    return Err(Error::invalid(
                        &format!("{pointer}/catalog"),
                        "Filter catalog mixes effective_area_m2 and dimensionless throughput curves; import them in separate catalogs.",
                    ));
                }
                // If every curve was imported as an effective area in m^2, use its exact integrated
                // AB zero point directly (matches synphot/Pandeia without top-hat peak approximations).
                // Effective area already incorporates full throughput, so efficiency=1.0 is physically exact.
                if with_zp > 0 {
                    if !magnitude_system.eq_ignore_ascii_case("AB") {
                        return Err(Error::invalid(
                            &format!("{pointer}/magnitude_system"),
                            "Effective-area filter curves yield AB zero points and require magnitude_system = \"AB\" (convert Vega/ST magnitudes first).",
                        ));
                    }
                    artpop_core::error::require_positive(efficiency.value, &format!("{pointer}/efficiency"), "Efficiency")?;
                    let eff_off = 2.5 * efficiency.value.log10();
                    let zero_points =
                        entries.iter().map(|e| (e["name"].as_str().unwrap_or_default().to_string(), e["ab_zero_point"].as_f64().unwrap() + eff_off)).collect();
                    (
                        Instrument {
                            calibration: Calibration::Instrumental { zero_points },
                            read_noise: *read_noise_electrons,
                            magnitude_system: magnitude_system.clone(),
                        },
                        None,
                    )
                } else {
                    let bands = entries
                        .iter()
                        .map(|e| BandProperties {
                            name: e["name"].as_str().unwrap_or_default().to_string(),
                            dlam_angstrom: e["dlam_angstrom"].as_f64().unwrap_or(f64::NAN),
                            lam_eff_angstrom: e["lam_eff_angstrom"].as_f64().unwrap_or(f64::NAN),
                        })
                        .collect();
                    (
                        Instrument {
                            calibration: Calibration::Physical { bands, diameter_m: meters(diameter)?, efficiency: efficiency.value },
                            read_noise: *read_noise_electrons,
                            magnitude_system: magnitude_system.clone(),
                        },
                        Some(*efficiency),
                    )
                }
            }
            InstrumentSpec::Instrumental { zero_points, magnitude_system, read_noise_electrons } => (
                Instrument {
                    calibration: Calibration::Instrumental { zero_points: zero_points.iter().map(|(k, v)| (k.clone(), *v)).collect() },
                    read_noise: *read_noise_electrons,
                    magnitude_system: magnitude_system.clone(),
                },
                None,
            ),
        };
        inst.validate().map_err(|mut e| {
            // `Instrument::validate` roots paths at `/instrument/...`; rebase cleanly onto `pointer`
            // without duplicating `/instrument/instrument/...`.
            if let Some(ref p) = e.path
                && let Some(rest) = p.strip_prefix("/instrument")
            {
                e.path = Some(format!("{pointer}{rest}"));
                e
            } else {
                e.under(pointer)
            }
        })?;
        if let Some(eff) = warn_eff {
            warn_physical_efficiency(ctx, eff);
        }
        Ok(inst)
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InspectRequest {
    pub instrument: InstrumentSpec,
}

pub fn inspect(ctx: &Ctx, req: InspectRequest) -> Result<OpOutput> {
    let inst = req.instrument.build(ctx, "/instrument")?;
    let mode = match &inst.calibration {
        Calibration::Physical { .. } => "physical",
        Calibration::Instrumental { .. } => "instrumental_zero_point",
    };
    Ok(OpOutput::new(
        json!({ "valid": true, "calibration_mode": mode, "bands": inst.bands(), "aperture_area_cm2": inst.area_cm2(), "read_noise_electrons": inst.read_noise, "magnitude_system": inst.magnitude_system, "instrument": inst }),
    ))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConvertMode {
    /// Magnitudes -> expected counts.
    MagCounts,
    /// Surface brightness (mag/arcsec^2) -> counts per pixel.
    SkyCounts,
    /// Counts -> flux at `zpt`.
    Calibration,
    /// AB magnitudes -> f_nu in erg/s/cm^2/Hz.
    AbFnu,
}

fn zpt27() -> f64 {
    27.0
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConvertRequest {
    #[serde(default)]
    pub instrument: Option<InstrumentSpec>,
    pub mode: ConvertMode,
    #[serde(default)]
    pub band: Option<String>,
    #[serde(default)]
    pub values: Vec<f64>,
    #[serde(default)]
    pub exposure_s: Option<f64>,
    #[serde(default)]
    pub pixel_scale_arcsec: Option<f64>,
    #[serde(default = "zpt27")]
    pub zpt: f64,
}

pub fn convert(ctx: &Ctx, req: ConvertRequest) -> Result<OpOutput> {
    if req.mode == ConvertMode::AbFnu {
        return Ok(OpOutput::new(
            json!({ "mode": req.mode, "unit": "erg s^-1 cm^-2 Hz^-1", "values": req.values.iter().map(|m| fnu_from_ab(*m)).collect::<Vec<_>>() }),
        ));
    }
    let inst = req.instrument.as_ref().ok_or_else(|| Error::invalid("/instrument", "This conversion needs an instrument."))?.build(ctx, "/instrument")?;
    let band = req.band.as_deref().ok_or_else(|| Error::invalid("/band", "band is required."))?;
    let t = req.exposure_s.ok_or_else(|| Error::invalid("/exposure_s", "exposure_s is required."))?;
    let out = match req.mode {
        ConvertMode::MagCounts => json!({ "unit": "counts", "values": inst.mag_to_counts(&req.values, band, t)? }),
        ConvertMode::SkyCounts => {
            let ps = req.pixel_scale_arcsec.ok_or_else(|| Error::invalid("/pixel_scale_arcsec", "pixel_scale_arcsec is required."))?;
            let v: Vec<f64> = req.values.iter().map(|sb| inst.sb_to_counts_per_pixel(*sb, band, t, ps)).collect::<Result<_>>()?;
            json!({ "unit": "counts/pixel", "values": v, "note": "includes the pixel area (pixel_scale^2) for both calibration modes" })
        }
        ConvertMode::Calibration => json!({ "unit": "flux at zpt per count", "calibration": inst.calibration_factor(band, t, req.zpt)? }),
        ConvertMode::AbFnu => unreachable!(),
    };
    Ok(OpOutput::new(json!({ "mode": req.mode, "band": band, "exposure_s": t, "result": out })))
}
