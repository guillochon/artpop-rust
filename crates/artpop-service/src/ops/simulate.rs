//! `simulate.run` and `simulate.scene` share an observation pipeline for
//! synthesized populations, stored sources and observed catalogs.
//!
//! Stages pass their compact in-memory state (`RecipePopulation`, `RecipeSource`,
//! shared `PreparedSpatial`, PSF kernel, and observation planes) directly without
//! redundant disk round-trips, run multi-band observations & FITS/PNG exports
//! concurrently, and support `outputs.retain` to optionally skip persisting
//! intermediate artifacts when only final products/exports are needed.

use crate::codec::{SourceData, SourceLoad, read_source_columns};
use crate::ops::Timings;
use crate::ops::catalog::{self, CatalogRequest};
use crate::ops::artifact::{export_fits_slice_in_memory, stream_recipe_population_csv, write_atomic};
use crate::ops::image::{RgbOverrideFields, RgbPreset, SmoothUnits, collect_rgb_warnings, render_smooth_components, resolve_rgb_options};
use crate::ops::imager::InstrumentSpec;
use crate::ops::population::{BuildRequest as PopulationRequest, MagFrame, build_recipe_population_opt, put_recipe_population};
pub use crate::ops::psf::PsfSpec;
use crate::ops::psf::resolve_psf_spec;
use crate::ops::source::{SpatialModelSpec, build_recipe_source, recipe_source_summary};
use crate::recipe::{PreparedSpatial, RecipePopulation, RecipeSource};
use crate::store::{AffineTransform, Bundle, Member};
use crate::types::{ArtifactInput, Geometry};
use crate::{Ctx, OpOutput};
use artpop_core::convolve::{self, Boundary, Method};
use artpop_core::error::{Error, Result};
use artpop_core::image::{Image, InvalidPolicy};
use artpop_core::imager;
use artpop_core::spatial::OutsidePolicy;
use artpop_io::preview::{Colormap, DisplayOptions, Origin, Stretch};
use rayon::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;

fn retain_outside() -> OutsidePolicy {
    OutsidePolicy::RetainMarked
}
fn yes() -> bool {
    true
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceSpec {
    pub spatial_model: SpatialModelSpec,
    pub geometry: Geometry,
    /// Shift `[dx, dy]` in pixels relative to the frame model center (`((width - 1)/2, (height - 1)/2)`
    /// for `pixel-centers-v1`, or `(width/2, height/2)` for `artpop-0.1.2`); `+x` points right and `+y`
    /// points upward in `origin: "lower"` images (increasing row index).
    #[serde(default)]
    pub offset_pixels: [f64; 2],
    #[serde(default = "retain_outside")]
    pub outside: OutsidePolicy,
    #[serde(default)]
    pub label_type: Option<String>,
    #[serde(default = "yes")]
    pub smooth_light: bool,
    /// Optional foreground/field stars injected directly on top of the simulated source before PSF convolution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_stars: Option<crate::ops::source::InlineStarsInput>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ObservationSpec {
    pub bandpass: String,
    /// Required for artificial observations.
    #[serde(default)]
    pub exposure_s: Option<f64>,
    #[serde(default)]
    pub sky_sb_mag_arcsec2: Option<f64>,
    /// Optional per-band PSF (imported artifact or analytic spec); overrides top-level `psf`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub psf: Option<PsfSpec>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RenderKind {
    Ideal,
    Artificial,
}

fn zpt27() -> f64 {
    27.0
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenderSpec {
    pub kind: RenderKind,
    /// Default to zero padding for a telescope preset, wrap otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boundary: Option<Boundary>,
    #[serde(default = "zpt27")]
    pub output_zpt: f64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExportKind {
    Fits,
    Png,
    Csv,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RetainKind {
    Isochrone,
    Population,
    Source,
    Psf,
    Observations,
}

fn default_rgb_filename() -> String {
    "composite.png".into()
}
fn default_rgb_preset() -> RgbPreset {
    RgbPreset::Galaxy
}
fn default_rgb_max_size() -> usize {
    1200
}
fn default_rgb_origin() -> Origin {
    Origin::Lower
}

/// Directly render a presentation-grade color RGB PNG from the simulated bands in memory
/// (no intermediate FITS files required).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimulateRgbSpec {
    /// Output PNG filename inside `outputs.directory` (default: `"composite.png"`).
    #[serde(default = "default_rgb_filename")]
    pub filename: String,
    /// Named rendering preset (`balanced`, `cluster`, `galaxy`, `wide_mosaic`, `lupton`; default: `galaxy`).
    #[serde(default = "default_rgb_preset")]
    pub preset: RgbPreset,
    /// Optional ordered subset of observed bandpasses to composite (default: all observations).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bands: Option<Vec<String>>,
    /// Maximum output side in pixels (default: `1200`).
    #[serde(default = "default_rgb_max_size")]
    pub max_size: usize,
    /// Image vertical origin (`lower` FITS convention [default] or `upper`).
    #[serde(default = "default_rgb_origin")]
    pub origin: Origin,
    /// Optional explicit asinh stretch scale (omit to use automatic scale-invariant `auto_stretch`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stretch: Option<f64>,
    /// Optional asinh softening Q (overrides preset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q: Option<f64>,
    /// Flux floor subtracted from every scaled band before combining luminance (`I_k * eff_scale_k - minimum`; negative values preserve two-sided sky grain).
    #[serde(default)]
    pub minimum: f64,
    /// Optional perceptual OKLab saturation multiplier (overrides preset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saturation: Option<f64>,
    /// Optional Malin diffuse-light HDR compression strength (overrides preset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr_diffuse_strength: Option<f64>,
    /// Optional hue endpoints `[blue_deg, red_deg]` (overrides preset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hue_range: Option<[f64; 2]>,
    /// Optional explicit `auto_stretch` override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_stretch: Option<bool>,
    /// Fit asinh Q and stretch together to preserve bright and faint structure.
    /// Explicit q, stretch or auto_stretch=false take precedence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_dynamic_range: Option<bool>,
    /// Optional per-band multiplicative flux scales (matching `bands` or `observations` order).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scales: Option<Vec<f64>>,
    /// Optional white-balance override (`stars`, `region`, `percentile`, `color`, `none`, or omit/null to keep preset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub white_balance: Option<artpop_io::preview::WhiteBalance>,
    /// Set `true` to disable white balancing from the preset.
    #[serde(default)]
    pub disable_white_balance: bool,
    /// Optional full-frame block sky subtraction override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_sky: Option<bool>,
    /// Optional black-point offset in units of luminance sky sigma (positive clips faint sky; negative e.g. `-1.8` preserves two-sided sky grain).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub black_sigma: Option<f64>,
    /// Optional chroma-only PSF matching override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub psf_match_chroma: Option<bool>,
    /// Optional diffuse-light HDR smoothing scale (output pixels).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr_diffuse_scale: Option<f64>,
    /// Optional percentile of the diffuse-light HDR model above which compression engages (default `99.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr_diffuse_ref_percentile: Option<f64>,
    /// Optional soft highlight roll-off knee in `(0, 1)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr_highlight_rolloff: Option<f64>,
    /// Optional chroma-only Gaussian smoothing sigma (output pixels).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chroma_sigma: Option<f64>,
    /// Optional display gamma (`> 1` brightens midtones).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gamma: Option<f64>,
    /// Optional shadow neutralization threshold in `(0, 1)` (`0` disables).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub neutral_shadows: Option<f64>,
    /// Optional bright star-core desaturation threshold in `(0, 1)` (`0` disables).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desaturate_cores: Option<f64>,
    /// Optional bright-star halo taming.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tame_halos: Option<artpop_io::preview::HaloTaming>,
    /// Set `true` to disable bright-star halo taming from the preset (e.g. `cluster` or `wide_mosaic`).
    #[serde(default)]
    pub disable_tame_halos: bool,
    /// Optional native-pixel crop region `{x0, y0, width, height}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<artpop_io::preview::CropRegion>,
    /// Output PNG channel bit depth: `8` (default) or `16`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<u8>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct OutputsSpec {
    /// Directory for exported files (omit to keep artifacts only).
    #[serde(default)]
    pub directory: Option<String>,
    /// Artifacts to retain in the store (default: all four stages; pass `[]` to skip disk artifacts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retain: Option<Vec<RetainKind>>,
    #[serde(default)]
    pub export_formats: Vec<ExportKind>,
    /// Optional subset of FITS planes to export for artificial observations
    /// (e.g. `["image"]` for clean calibrated band FITS only; default exports `image`, `source_counts`, `raw_counts`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fits_planes: Option<Vec<String>>,
    /// Render a presentation-grade RGB composite PNG directly from the simulated bands (default: none).
    /// When set with `outputs.directory` and empty `export_formats`, FITS files are NOT written unless requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rgb: Option<SimulateRgbSpec>,
    /// Also export variance planes for artificial observations.
    #[serde(default)]
    pub include_variance: bool,
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunRequest {
    pub population: PopulationRequest,
    pub source: SourceSpec,
    /// Optional AB field stars, galaxies, CSV overlays and patchy foreground extinction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<super::field::FieldSpec>,
    /// Shared PSF (analytic, per-band reference or imported PSF artifact); `pixel_scale_arcsec` defaults to source geometry's.
    #[serde(default)]
    pub psf: Option<PsfSpec>,
    #[serde(default)]
    pub instrument: Option<InstrumentSpec>,
    /// Telescope calibration, sky, plate scale and per-band PSFs. Replaces instrument.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telescope: Option<super::telescope::Preset>,
    #[serde(default)]
    pub observations: Vec<ObservationSpec>,
    /// Telescope presets default to an artificial exposure and a zero-padded boundary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render: Option<RenderSpec>,
    #[serde(default)]
    pub outputs: OutputsSpec,
}

/// Render an observed catalog or any previously built or composed source.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum SceneInput {
    Artifact(ArtifactInput),
    Catalog(Box<CatalogRequest>),
}

impl<'de> Deserialize<'de> for SceneInput {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        if v.is_string() || v.get("artifact_id").is_some() {
            ArtifactInput::deserialize(v).map(Self::Artifact).map_err(serde::de::Error::custom)
        } else {
            CatalogRequest::deserialize(v).map(|r| Self::Catalog(Box::new(r))).map_err(serde::de::Error::custom)
        }
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SceneRequest {
    /// A source artifact ID or an inline source.catalog request (geometry and rows or csv).
    pub source: SceneInput,
    /// Optional AB field stars, galaxies, CSV overlays and patchy foreground extinction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<super::field::FieldSpec>,
    #[serde(default)]
    pub psf: Option<PsfSpec>,
    #[serde(default)]
    pub instrument: Option<InstrumentSpec>,
    /// Telescope calibration, sky, plate scale and per-band PSFs. Replaces instrument.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telescope: Option<super::telescope::Preset>,
    #[serde(default)]
    pub observations: Vec<ObservationSpec>,
    /// Telescope presets default to an artificial exposure and a zero-padded boundary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render: Option<RenderSpec>,
    /// As in simulate.run, excluding population CSV exports and population/isochrone retention.
    #[serde(default)]
    pub outputs: OutputsSpec,
}

enum Input {
    Population(Box<(PopulationRequest, SourceSpec)>),
    Catalog(Box<CatalogRequest>),
    Stored(Box<crate::store::Loaded>),
}

struct Plan {
    field: Option<super::field::FieldSpec>,
    telescope: Option<super::telescope::Preset>,
    input: Input,
    psf: Option<PsfSpec>,
    instrument: Option<InstrumentSpec>,
    observations: Vec<ObservationSpec>,
    render: RenderSpec,
    outputs: OutputsSpec,
}

enum PreparedSource {
    Recipe(Box<RecipeSource>, PreparedSpatial),
    Catalog(Box<SourceData>),
}

pub fn run(ctx: &Ctx, req: RunRequest) -> Result<OpOutput> {
    render_plan(ctx, population_plan(req)?, Action::Render)
}

fn resolve_render(render: Option<RenderSpec>, telescope: bool) -> Result<RenderSpec> {
    match render {
        Some(r) => Ok(r),
        None if telescope => Ok(RenderSpec { kind: RenderKind::Artificial, boundary: None, output_zpt: zpt27() }),
        None => Err(Error::invalid("/render", "Supply a render specification or telescope preset.")),
    }
}

impl RunRequest {
    pub(crate) fn bind_filters(&mut self) -> Result<()> {
        if let Some(preset) = &mut self.telescope {
            preset.bind_columns(Some((&mut self.population, &mut self.source)), &mut self.observations, &mut self.outputs, None)?;
        }
        Ok(())
    }
}

fn population_plan(mut req: RunRequest) -> Result<Plan> {
    req.bind_filters()?;
    let RunRequest { population, source, field, psf, instrument, observations, render, outputs, telescope } = req;
    let render = resolve_render(render, telescope.is_some())?;
    Ok(Plan { field, input: Input::Population(Box::new((population, source))), psf, instrument, observations, render, outputs, telescope })
}

pub fn scene(ctx: &Ctx, req: SceneRequest) -> Result<OpOutput> {
    render_plan(ctx, scene_plan(ctx, req)?, Action::Render)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action { Render, Validate, Estimate }

pub(super) fn preflight(ctx: &Ctx, op: &str, v: Value, action: Action) -> Result<Value> {
    let plan = if op == "simulate.scene" { scene_plan(ctx, crate::parse_request(v, "")?)? } else { population_plan(crate::parse_request(v, "")?)? };
    render_plan(ctx, plan, action).map(|out| out.result)
}

fn scene_plan(ctx: &Ctx, req: SceneRequest) -> Result<Plan> {
    let SceneRequest { source, field, psf, instrument, observations, render, outputs, telescope } = req;
    let render = resolve_render(render, telescope.is_some())?;
    if outputs.export_formats.contains(&ExportKind::Csv) {
        return Err(Error::invalid("/outputs/export_formats", "Population CSV export is only available with simulate.run."));
    }
    if outputs.retain.as_ref().is_some_and(|v| v.iter().any(|k| matches!(k, RetainKind::Isochrone | RetainKind::Population))) {
        return Err(Error::invalid("/outputs/retain", "A scene can retain source, psf and observations."));
    }
    // Retain one manifest across filter binding, geometry checks and loading.
    // A large catalog can carry thousands of component descriptions.
    let input = match source {
        SceneInput::Catalog(c) => Input::Catalog(c),
        SceneInput::Artifact(a) => {
            let source = ctx.store().load(&a.artifact_id, "/source/artifact_id", &["source"])?;
            RecipeSource::check_replay_limit(&source, ctx.exec.max_stars)?;
            Input::Stored(Box::new(source))
        }
    };
    Ok(Plan { field, input, psf, instrument, observations, render, outputs, telescope })
}

fn prepare_population(
    ctx: &Ctx,
    population: &mut PopulationRequest,
    source: &SourceSpec,
    observations: &[ObservationSpec],
    retains: impl Fn(RetainKind) -> bool,
    stages: &mut serde_json::Map<String, Value>,
    artifacts: &mut Vec<crate::store::ArtifactRef>,
) -> Result<(PreparedSource, String, RecipePopulation, String)> {
    // 1. Population (O(1)-RAM streaming build, ~50 KB self-contained recipe).
    // When an inline MIST isochrone omits `filters` and the isochrone artifact is not retained,
    // automatically restrict conversion to only the bands actually used by this simulation
    // (avoids MISSING_ZEROPOINT / mixed-system failures on unrelated columns like JWST NIRCAM_F140W or Gaia_G_MAW).
    if !retains(RetainKind::Isochrone)
        && let crate::ops::population::IsochroneInput::Mist(ref mut m) = population.isochrone
        && m.filters.is_none()
    {
        let mut needed: Vec<String> = Vec::new();
        let mut push_band = |b: &str| {
            if !needed.iter().any(|x| artpop_core::filters::bands_match(x, b)) {
                needed.push(b.to_string());
            }
        };
        for obs in observations {
            push_band(&obs.bandpass);
        }
        if let Some(ref ml) = population.mag_limit {
            push_band(&ml.band);
        }
        if let crate::types::CountOrMass::TotalMag { ref band, .. } = population.normalization {
            push_band(band);
        }
        if let crate::types::Extinction::PerBand(ref map) = population.extinction_mag {
            for k in map.keys() {
                push_band(k);
            }
        }
        if !needed.is_empty() {
            m.filters = Some(needed);
        }
    }
    let persist_iso = retains(RetainKind::Isochrone) || retains(RetainKind::Population) || retains(RetainKind::Source);
    let (rp, iso_id, iso_ref) = build_recipe_population_opt(ctx, population, "component-0", persist_iso).map_err(|e| e.under("/population"))?;
    if retains(RetainKind::Isochrone)
        && let Some(i) = iso_ref
    {
        artifacts.push(i);
    }
    let pop_ref = if retains(RetainKind::Population) || retains(RetainKind::Source) {
        let r = put_recipe_population(ctx, &rp, vec![iso_id.clone()]).map_err(|e| e.under("/population"))?;
        let id = r.artifact_id.clone();
        if retains(RetainKind::Population) {
            artifacts.push(r);
        }
        id
    } else {
        format!("ephemeral-pop:{iso_id}")
    };
    let mut pop_stage = json!({
        "filters": rp.filters,
        "magnitude_system": rp.magnitude_system,
        "num_components": rp.components.len(),
        "num_stars_discrete": rp.num_stars,
        "total_mass_msun": rp.components.iter().map(|c| c.total_mass).sum::<f64>(),
        "isochrone_artifact_id": iso_id,
    });
    if retains(RetainKind::Population) {
        pop_stage["population_artifact_id"] = json!(pop_ref);
    }
    stages.insert("population".into(), pop_stage);

    // 2. Source (build once in memory, retaining the prepared Sérsic/grid table
    //    to share across all band observations!).
    let (rs, prep_spatial) = build_recipe_source(
        ctx,
        &rp,
        &pop_ref,
        &source.spatial_model,
        &source.geometry,
        source.offset_pixels,
        source.outside,
        source.label_type.as_deref(),
        source.smooth_light,
    )
    .map_err(|e| e.under("/source"))?;
    let mut src_stage = recipe_source_summary(&rs);
    let src_id = if retains(RetainKind::Source) {
        let (meta, members) = crate::recipe::source_recipe_bundle(
            &rs.geometry,
            &rs.bands,
            &rs.magnitude_system,
            rs.num_stars,
            rs.inside_count,
            rs.labels.as_ref(),
            &rs.smooth,
            &rs.components,
            rs.provenance.clone(),
            &rs.recipe,
            &rs.isochrones,
            rs.grid_weights.as_ref(),
        );
        let r = ctx.put("source", meta, members, vec![pop_ref.clone()]).map_err(|e| e.under("/source"))?;
        let id = r.artifact_id.clone();
        src_stage["source_artifact_id"] = json!(id);
        src_stage["population_artifact_id"] = json!(pop_ref);
        artifacts.push(r);
        id
    } else {
        format!("ephemeral-src:{pop_ref}")
    };
    stages.insert("source".into(), src_stage);

    Ok((PreparedSource::Recipe(Box::new(rs), prep_spatial), src_id, rp, pop_ref))
}

/// Read only the metadata needed for camera binding and early checks.
/// Native MIST columns and missing zero points can change the final system.
struct Photometry {
    bands: Option<Vec<String>>,
    system: Option<String>,
}

impl Input {
    fn photometry(&self, ctx: &Ctx) -> Result<Photometry> {
        use super::population::IsochroneInput;
        let (bands, system) = match self {
            Input::Population(build) => match &build.0.isochrone {
                IsochroneInput::Artifact(a) => {
                    let iso = ctx.store().load(&a.artifact_id, "/population/isochrone/artifact_id", &["isochrone"])?;
                    (Some(iso.meta("filters")?), Some(iso.meta("magnitude_system")?))
                }
                IsochroneInput::Mist(m) => {
                    let fixed = !m.magnitude_system.eq_ignore_ascii_case("native")
                        && m.missing_zeropoint == super::isochrone::MissingZeropoint::Error;
                    (m.filters.clone(), fixed.then(|| m.magnitude_system.clone()))
                }
            },
            Input::Catalog(c) => {
                let bands = c.rows.as_ref().and_then(|r| r.first()).map(|r| r.mags.keys().cloned().collect())
                    .or_else(|| c.csv.as_ref().map(|v| v.magnitude_columns.keys().cloned().collect()));
                (bands, Some(c.magnitude_system.clone()))
            }
            Input::Stored(source) => (Some(source.meta("bands")?), Some(source.meta("magnitude_system")?)),
        };
        Ok(Photometry { bands, system })
    }
}

fn check_photometry(system: &str, field: bool, telescope: bool) -> Result<()> {
    if !system.eq_ignore_ascii_case("AB") {
        if field {
            return Err(Error::new(artpop_core::ErrorCode::UnitMismatch, "A field requires a source in AB magnitudes.").at("/field"));
        }
        if telescope && system != "unspecified" {
            return Err(Error::new(artpop_core::ErrorCode::UnitMismatch,
                "Telescope calibrations use AB magnitudes. Supply source photometry in AB.").at("/telescope"));
        }
    }
    Ok(())
}

// Resolve band names before constructing per-band PSFs. MIST short names
// were expanded by population_plan, so only bind against imported columns.
fn resolve_optics(ctx: &Ctx, req: &mut Plan, available: Option<&[String]>) -> Result<Option<Value>> {
    let mut telescope_stage = None;
    if let Some(telescope) = &mut req.telescope {
        if let Some(names) = available
            && !matches!(&req.input, Input::Population(p) if matches!(p.0.isochrone, super::population::IsochroneInput::Mist(_)))
        {
            let pop = match &mut req.input {
                Input::Population(build) => Some((&mut build.0, &mut build.1)),
                _ => None,
            };
            telescope.bind_columns(pop, &mut req.observations, &mut req.outputs, Some(names))?;
        }
        let (scale, stage) = telescope.apply(ctx, &mut req.observations, &mut req.instrument, req.psf.is_some())?;
        match &mut req.input {
            Input::Population(build) => { build.1.geometry.pixel_scale_arcsec.get_or_insert(scale); }
            Input::Catalog(c) => { c.geometry.pixel_scale_arcsec.get_or_insert(scale); }
            Input::Stored(_) => (),
        }
        if let Some(csv) = req.field.as_mut().and_then(|f| f.csv.as_mut()) {
            telescope.bind_field_csv(csv, &req.observations)?;
        }
        telescope_stage = Some(stage);
    }
    // A top-level reference is a template. Materialize it once per actual
    // observation, respecting any more specific per-band PSF override.
    let reference = if matches!(req.psf, Some(PsfSpec::Build(super::psf::BuildRequest::Reference(_)))) {
        req.psf.take()
    } else { None };
    for (i, obs) in req.observations.iter_mut().enumerate() {
        if obs.psf.is_none() && let Some(PsfSpec::Build(super::psf::BuildRequest::Reference(template))) = &reference {
            obs.psf = Some(PsfSpec::Build(super::psf::BuildRequest::Reference(template.clone())));
        }
        super::psf::bind_reference(&mut obs.psf, &obs.bandpass)
            .map_err(|e| e.under(&format!("/observations/{i}/psf")))?;
    }
    Ok(telescope_stage)
}

fn render_plan(ctx: &Ctx, mut req: Plan, action: Action) -> Result<OpOutput> {
    let validate_only = action != Action::Render;
    let photometry = req.input.photometry(ctx)?;
    let mut telescope_stage = resolve_optics(ctx, &mut req, photometry.bands.as_deref())?;
    let stored_geometry: Geometry;
    let (geometry, source_spec) = match &req.input {
        Input::Population(build) => (&build.1.geometry, Some(&build.1)),
        Input::Catalog(c) => (&c.geometry, None),
        Input::Stored(source) => {
            stored_geometry = source.meta("geometry")?;
            (&stored_geometry, None)
        }
    };
    if let Some(stage) = telescope_stage.as_mut() {
        stage["pixel_scale_arcsec"] = json!(geometry.pixel_scale("/source/geometry")?);
    }
    if req.observations.is_empty() {
        return Err(Error::invalid("/observations", "Give at least one observation."));
    }
    if req.render.kind == RenderKind::Artificial && req.instrument.is_none() {
        return Err(Error::invalid("/instrument", "Artificial observations need an instrument."));
    }
    if req.outputs.directory.is_none() && !req.outputs.export_formats.is_empty() {
        ctx.warn("EXPORTS_SKIPPED", "outputs.export_formats was given without outputs.directory; only artifacts were produced.");
    }
    if req.outputs.directory.is_some() && req.outputs.export_formats.is_empty() && req.outputs.rgb.is_none() {
        req.outputs.export_formats.push(ExportKind::Fits);
    }
    // Validate `outputs.fits_planes` and `outputs.rgb` upfront before running heavy compute.
    if let Some(ref fps) = req.outputs.fits_planes {
        const VALID_PLANES: &[&str] = &["image", "source_counts", "raw_counts", "expected_variance_counts", "expected_variance_calibrated"];
        for (i, fp) in fps.iter().enumerate() {
            if !VALID_PLANES.contains(&fp.as_str()) {
                return Err(Error::invalid(&format!("/outputs/fits_planes/{i}"), format!("Unknown FITS plane '{fp}'."))
                    .with_details(json!({ "available": VALID_PLANES })));
            }
        }
    }
    let rgb_resolved: Option<(Vec<usize>, f64, f64, artpop_io::preview::RgbAdvancedOptions)> = if let Some(ref rgb) = req.outputs.rgb {
        if rgb.filename.is_empty() || rgb.filename.contains('/') || rgb.filename.contains('\\') || rgb.filename.contains("..") {
            return Err(Error::invalid("/outputs/rgb/filename", "outputs.rgb.filename must be a plain filename without path separators."));
        }
        let indices: Vec<usize> = match &rgb.bands {
            Some(bs) => {
                if bs.len() < 2 {
                    return Err(Error::invalid("/outputs/rgb/bands", "outputs.rgb.bands needs at least 2 bandpasses."));
                }
                let mut idxs = Vec::with_capacity(bs.len());
                for (bi, b) in bs.iter().enumerate() {
                    let pos = req
                        .observations
                        .iter()
                        .position(|o| o.bandpass == *b || artpop_core::filters::bands_match(&o.bandpass, b))
                        .ok_or_else(|| Error::invalid(&format!("/outputs/rgb/bands/{bi}"), format!("RGB band '{b}' is not in observations.")))?;
                    idxs.push(pos);
                }
                idxs
            }
            None => {
                if req.observations.len() < 2 {
                    return Err(Error::invalid("/outputs/rgb", "outputs.rgb requires at least 2 observed bands."));
                }
                (0..req.observations.len()).collect()
            }
        };
        if let Some(ref sc) = rgb.scales {
            if sc.len() != indices.len() {
                return Err(Error::invalid("/outputs/rgb/scales", format!("outputs.rgb.scales length ({}) must match band count ({}).", sc.len(), indices.len())));
            }
            for (si, &v) in sc.iter().enumerate() {
                if !(v > 0.0 && v.is_finite()) {
                    return Err(Error::invalid(&format!("/outputs/rgb/scales/{si}"), "Band scales must be finite and positive."));
                }
            }
        }
        let (q, stretch, adv) = resolve_rgb_options(
            Some(rgb.preset),
            &RgbOverrideFields {
                q: rgb.q,
                stretch: rgb.stretch,
                minimum: rgb.minimum,
                hue_range: rgb.hue_range,
                auto_sky: rgb.auto_sky,
                auto_stretch: rgb.auto_stretch,
                auto_dynamic_range: rgb.auto_dynamic_range,
                black_sigma: rgb.black_sigma,
                psf_match_chroma: rgb.psf_match_chroma,
                white_balance: rgb.white_balance.as_ref(),
                disable_white_balance: rgb.disable_white_balance,
                hdr_diffuse_strength: rgb.hdr_diffuse_strength,
                hdr_diffuse_scale: rgb.hdr_diffuse_scale,
                hdr_diffuse_ref_percentile: rgb.hdr_diffuse_ref_percentile,
                hdr_highlight_rolloff: rgb.hdr_highlight_rolloff,
                chroma_sigma: rgb.chroma_sigma,
                saturation: rgb.saturation,
                gamma: rgb.gamma,
                neutral_shadows: rgb.neutral_shadows,
                desaturate_cores: rgb.desaturate_cores,
                tame_halos: rgb.tame_halos.as_ref(),
                disable_tame_halos: rgb.disable_tame_halos,
                crop: rgb.crop,
                bit_depth: rgb.bit_depth,
            },
        );
        artpop_io::preview::validate_multiband_rgb_options(
            q,
            stretch,
            rgb.minimum,
            Some((geometry.width, geometry.height)),
            &adv,
        )
        .map_err(|e| e.under("/outputs/rgb"))?;
        Some((indices, q, stretch, adv))
    } else {
        None
    };
    geometry.validate("/source/geometry", ctx.config().limits.max_image_pixels)?;
    // All bands are deposited together. Artificial observations also
    // require a second image plane. Check this lower bound before loading
    // catalogs, sampling populations or building PSFs.
    let pixels = geometry.width as u64 * geometry.height as u64;
    let num_bands = req.observations.len() as u64;
    let planes = if req.render.kind == RenderKind::Artificial { 2 } else { 1 };
    let working_image_bytes = (pixels * 8 * planes).saturating_mul(num_bands);
    if working_image_bytes > ctx.exec.max_memory_bytes {
        return Err(Error::new(artpop_core::ErrorCode::ResourceLimit, "Band images exceed execution.max_memory_bytes.")
            .at("/source/geometry")
            .with_details(json!({"required_bytes":working_image_bytes,"max_memory_bytes":ctx.exec.max_memory_bytes})));
    }
    if source_spec.is_some_and(|s| s.offset_pixels.iter().any(|v| !v.is_finite())) {
        return Err(Error::nonfinite("/source/offset_pixels", "Offsets must be finite."));
    }
    for (i, obs) in req.observations.iter().enumerate() {
        if obs.bandpass.trim().is_empty() || obs.bandpass.contains(['/', '\\', ':', '\0']) {
            return Err(Error::invalid(&format!("/observations/{i}/bandpass"), "Supply a nonempty band name without path separators."));
        }
        if req.outputs.directory.is_some() && req.outputs.export_formats.iter().any(|e| matches!(e, ExportKind::Fits | ExportKind::Png))
            && req.observations[..i].iter().any(|other| other.bandpass == obs.bandpass)
        {
            return Err(Error::invalid(&format!("/observations/{i}/bandpass"), "Duplicate band would overwrite another observation's files."));
        }
        if req.render.kind == RenderKind::Artificial && !obs.exposure_s.is_some_and(|s| s > 0.0) {
            return Err(Error::invalid(&format!("/observations/{i}/exposure_s"), "Artificial observations need a positive exposure_s."));
        }
    }
    // PSFs stay in memory together through the per-band render. Count a
    // shared kernel once and each independently built or loaded override.
    let kernel_bytes = |spec: &Option<PsfSpec>| match spec {
        Some(PsfSpec::Build(psf)) => super::psf::preflight(ctx, psf, geometry.pixel_scale_arcsec),
        Some(PsfSpec::Artifact(a)) => {
            let l = ctx.store().load(&a.artifact_id, "/artifact_id", &["psf"])?;
            Ok(l.meta::<u64>("width")?.saturating_mul(l.meta("height")?).saturating_mul(8))
        }
        None => Ok(0),
    };
    let mut psf_bytes = kernel_bytes(&req.psf).map_err(|e| e.under("/psf"))?;
    for (i, obs) in req.observations.iter().enumerate() {
        let bytes = kernel_bytes(&obs.psf).map_err(|e| e.under(&format!("/observations/{i}/psf")))?;
        psf_bytes = psf_bytes.saturating_add(bytes);
    }
    let available = (ctx.exec.max_memory_bytes - working_image_bytes).checked_sub(psf_bytes)
        .ok_or_else(|| Error::new(artpop_core::ErrorCode::ResourceLimit,
            "Band images and PSFs together exceed execution.max_memory_bytes.").at("/observations"))?;
    let calibrated = telescope_stage.is_some() && req.render.kind == RenderKind::Artificial;
    if let Some(system) = &photometry.system {
        check_photometry(system, req.field.is_some(), calibrated)?;
    }
    let field = req.field.take().map(|f| {
        f.prepare(ctx, geometry, &req.observations, telescope_stage.as_ref(), validate_only, available)
    }).transpose()?;
    // Resolve output directory and preflight `overwrite: false` BEFORE running heavy simulation stages.
    let out_dir_path: Option<(String, PathBuf)> = match &req.outputs.directory {
        Some(raw) => Some((raw.clone(), ctx.read_path(raw, "/outputs/directory")?)),
        None => None,
    };
    let want_fits = out_dir_path.is_some() && req.outputs.export_formats.contains(&ExportKind::Fits);
    let want_png = out_dir_path.is_some() && req.outputs.export_formats.contains(&ExportKind::Png);
    let want_csv = out_dir_path.is_some() && req.outputs.export_formats.contains(&ExportKind::Csv);
    let want_rgb = req.outputs.rgb.is_some();
    let want_fits_plane = |name: &str, default_on: bool| -> bool {
        match &req.outputs.fits_planes {
            Some(list) => list.iter().any(|p| p == name),
            None => default_on,
        }
    };
    if let Some((_, ref dir_path)) = out_dir_path
        && !validate_only
        && !req.outputs.overwrite
    {
        let mut planned: Vec<PathBuf> = Vec::new();
        for obs in &req.observations {
            if want_fits {
                if want_fits_plane("image", true) {
                    planned.push(dir_path.join(format!("{}_image.fits", obs.bandpass)));
                }
                if req.render.kind == RenderKind::Artificial {
                    if want_fits_plane("source_counts", true) {
                        planned.push(dir_path.join(format!("{}_source_counts.fits", obs.bandpass)));
                    }
                    if want_fits_plane("raw_counts", true) {
                        planned.push(dir_path.join(format!("{}_raw_counts.fits", obs.bandpass)));
                    }
                    if want_fits_plane("expected_variance_counts", req.outputs.include_variance) {
                        planned.push(dir_path.join(format!("{}_expected_variance_counts.fits", obs.bandpass)));
                    }
                    if want_fits_plane("expected_variance_calibrated", req.outputs.include_variance) {
                        planned.push(dir_path.join(format!("{}_expected_variance_calibrated.fits", obs.bandpass)));
                    }
                }
            }
            if want_png {
                planned.push(dir_path.join(format!("{}_preview.png", obs.bandpass)));
            }
        }
        if let Some(ref rgb) = req.outputs.rgb {
            planned.push(dir_path.join(&rgb.filename));
        }
        if want_csv {
            planned.push(dir_path.join("population.csv"));
        }
        if let Some(existing) = planned.into_iter().find(|p| p.exists()) {
            return Err(Error::new(
                artpop_core::ErrorCode::IoError,
                format!("Output file {} already exists; set outputs.overwrite = true to replace it.", existing.display()),
            )
            .at("/outputs/overwrite"));
        }
    }

    // Upfront validation of `source.inline_stars` BEFORE running heavy population/deposition work.
    struct PreparedInline {
        xs: Vec<f64>,
        ys: Vec<f64>,
        inside: Vec<bool>,
        band_mags: Vec<Vec<f64>>,
        total: usize,
        outside_marked: u64,
        outside_dropped: u64,
        magnitude_system: Option<String>,
        digest: String,
    }
    let prepared_inline: Option<PreparedInline> = if let Some(source) = source_spec && let Some(ref inl) = source.inline_stars {
        if inl.stars.len() > ctx.config().limits.max_inline_values {
            return Err(Error::new(artpop_core::ErrorCode::ResourceLimit, "Inline stars exceed max_inline_values; use a CSV catalog.").at("/source/inline_stars"));
        }
        let mut xs = Vec::with_capacity(inl.stars.len());
        let mut ys = Vec::with_capacity(inl.stars.len());
        let mut inside = Vec::with_capacity(inl.stars.len());
        let mut band_mags: Vec<Vec<f64>> = vec![Vec::with_capacity(inl.stars.len()); req.observations.len()];
        let (mut outside_marked, mut outside_dropped) = (0u64, 0u64);
        let g = geometry;
        for (r, star) in inl.stars.iter().enumerate() {
            let sp = inl.star_pointer("/source/inline_stars", r);
            let x = star.x + source.offset_pixels[0];
            let y = star.y + source.offset_pixels[1];
            if !x.is_finite() || !y.is_finite() {
                return Err(Error::nonfinite(&sp, "Inline star coordinate is not finite."));
            }
            let ins = g.coordinates.inside(x, y, g.width, g.height);
            if !ins {
                match source.outside {
                    OutsidePolicy::Error => return Err(Error::new(artpop_core::ErrorCode::OutOfDomain, format!("Inline star {r} lies outside the frame.")).at("/source/outside")),
                    OutsidePolicy::Drop => {
                        outside_dropped += 1;
                        continue;
                    }
                    OutsidePolicy::RetainMarked => {
                        outside_marked += 1;
                    }
                }
            }
            for (bi, obs) in req.observations.iter().enumerate() {
                let m = star
                    .mags
                    .get(&obs.bandpass)
                    .or_else(|| star.mags.iter().find(|(k, _)| artpop_core::filters::bands_match(k, &obs.bandpass)).map(|(_, v)| v))
                    .copied()
                    .ok_or_else(|| {
                        Error::invalid(
                            &format!("{sp}/mags"),
                            format!("Inline star {r} is missing magnitude for observed bandpass '{}'.", obs.bandpass),
                        )
                    })?;
                if !m.is_finite() {
                    return Err(Error::nonfinite(&format!("{sp}/mags/{}", obs.bandpass), "Inline star magnitude must be finite."));
                }
                band_mags[bi].push(m);
            }
            xs.push(x);
            ys.push(y);
            inside.push(ins);
        }
        use sha2::{Digest, Sha256};
        use std::fmt::Write as _;
        let mut digest = String::from("sha256:");
        for b in Sha256::digest(serde_json::to_vec(&inl.stars).unwrap_or_default()) {
            let _ = write!(digest, "{b:02x}");
        }
        Some(PreparedInline {
            xs,
            ys,
            inside,
            band_mags,
            total: inl.stars.len(),
            outside_marked,
            outside_dropped,
            magnitude_system: inl.magnitude_system.clone(),
            digest,
        })
    } else {
        None
    };

    if validate_only {
        let mut estimate = json!({
            "image_pixels": pixels, "num_bands": num_bands,
            "working_image_bytes": working_image_bytes, "working_psf_bytes": psf_bytes,
        });
        match req.input {
            Input::Population(build) => {
                let (pop, source) = *build;
                super::source::preflight_spatial(&source.spatial_model, &source.geometry, source.offset_pixels, source.outside, &pop, ctx.exec.max_grid_pixels)
                    .map_err(|e| if e.path.as_deref().is_some_and(|p| p.starts_with("/population")) { e } else { e.under("/source") })?;
                if action == Action::Estimate {
                    super::system::estimate_simulation_stars(ctx, &pop, &mut estimate);
                }
            }
            Input::Catalog(c) => {
                let catalog = c.prepare(ctx, ctx.exec.max_stars).map_err(|e| e.under("/source"))?;
                estimate["catalog_rows_retained"] = json!(catalog.components.len());
            }
            Input::Stored(_) => estimate["catalog_rows_retained"] = Value::Null,
        }
        if let Some(bands) = photometry.bands {
            for (i, obs) in req.observations.iter().enumerate() {
                if artpop_core::filters::find_band(&bands, &obs.bandpass).is_none() {
                    return Err(Error::unknown_filter(&format!("/observations/{i}/bandpass"), &obs.bandpass, &bands));
                }
            }
        }
        if let Some(f) = field {
            estimate["field"] = json!({"stars":f.info["stars"], "galaxies":f.info["galaxies"], "area_arcmin2":f.info["area_arcmin2"],
                "csv_rows":f.info["csv"]["rows"], "working_bytes_estimate":f.info["working_bytes_estimate"]});
        }
        return Ok(OpOutput::new(estimate));
    }

    let retain_all = req.outputs.retain.is_none();
    let retains = |k: RetainKind| retain_all || req.outputs.retain.as_ref().is_some_and(|v| v.contains(&k));

    let mut artifacts = Vec::new();
    let mut stages = serde_json::Map::new();

    if let Some(stage) = telescope_stage {
        stages.insert("telescope".into(), stage);
    }
    let is_scene = !matches!(req.input, Input::Population(_));
    let (prepared, src_id, population_output) = match req.input {
        Input::Population(build) => {
            let (mut pop, source) = *build;
            let (prepared, id, rp, pop_id) = prepare_population(ctx, &mut pop, &source, &req.observations, retains, &mut stages, &mut artifacts)?;
            (prepared, id, Some((rp, pop_id)))
        }
        Input::Catalog(c) => {
            let s = c.prepare(ctx, ctx.exec.max_stars).map_err(|e| e.under("/source"))?;
            let mut summary = catalog::summary(&s);
            let id = if retains(RetainKind::Source) {
                let a = super::source::put_source(ctx, s.clone(), vec![])?;
                summary["source_artifact_id"] = json!(a.artifact_id);
                artifacts.push(a.clone());
                a.artifact_id
            } else {
                "ephemeral-catalog".to_owned()
            };
            stages.insert("source".into(), summary);
            (PreparedSource::Catalog(Box::new(s)), id, None)
        }
        Input::Stored(source) => {
            let id = source.manifest.artifact_id.clone();
            let (prepared, mut summary) = if let Some(rs) = RecipeSource::try_load(&source)? {
                let prep = rs.recipe.spatial.prepare(rs.grid_weights.as_ref(), ctx.exec.max_grid_pixels)?;
                let summary = recipe_source_summary(&rs);
                (PreparedSource::Recipe(Box::new(rs), prep), summary)
            } else {
                let load = SourceLoad { bands: Some(req.observations.iter().map(|o| o.bandpass.clone()).collect()), ..Default::default() };
                let s = read_source_columns(&source, &load)?;
                let summary = catalog::summary(&s);
                (PreparedSource::Catalog(Box::new(s)), summary)
            };
            summary["source_artifact_id"] = json!(id);
            stages.insert("source".into(), summary);
            (prepared, id, None)
        }
    };
    let (geometry, magnitude_system, bands, smooth_components) = match &prepared {
        PreparedSource::Recipe(s, _) => (&s.geometry, s.magnitude_system.as_str(), &s.bands, &s.smooth),
        PreparedSource::Catalog(s) => (&s.geometry, s.magnitude_system.as_str(), &s.bands, &s.smooth),
    };

    // A MIST request can resolve to native or mixed photometry. Always
    // inspect the actual system before fetching optics or adding AB light.
    check_photometry(magnitude_system, field.is_some(), calibrated)?;
    if let Some(f) = &field {
        stages.insert("field".into(), f.info.clone());
    }

    // 3. PSF(s): resolve shared PSF (analytic or imported artifact) plus any per-band overrides.
    let psf_in_mem: Option<(String, Image, Value)> = match req.psf.take() {
        Some(spec) => {
            let (resolved, stage) = resolve_psf_spec(ctx, spec, geometry.pixel_scale_arcsec, retains(RetainKind::Psf), "/psf", &mut artifacts)?;
            stages.insert("psf".into(), stage);
            Some(resolved)
        }
        None => None,
    };
    let mut reference_stages = Vec::new();
    let mut per_band_psfs: Vec<Option<(String, Image, Value)>> = Vec::with_capacity(req.observations.len());
    for (i, obs) in req.observations.iter_mut().enumerate() {
        let band_psf = match obs.psf.take() {
            Some(spec) => {
                let (resolved, stage) = resolve_psf_spec(ctx, spec, geometry.pixel_scale_arcsec, retains(RetainKind::Psf), &format!("/observations/{i}/psf"), &mut artifacts)?;
                if stage["kind"] == "reference" {
                    reference_stages.push(json!({"bandpass":obs.bandpass,"psf":stage}));
                }
                Some(resolved)
            }
            None => None,
        };
        per_band_psfs.push(band_psf);
    }

    if !reference_stages.is_empty() {
        stages.insert("reference_psfs".into(), Value::Array(reference_stages));
    }
    let retain_obs = retains(RetainKind::Observations);

    // 4. Fused multi-band deposition (draws positions, masses, and isochrone
    //    brackets ONCE across all requested bands!) followed by parallel
    //    per-band smooth + convolve + noise + store + direct in-memory exports.
    let inst_built = match req.render.kind {
        RenderKind::Ideal => None,
        RenderKind::Artificial => {
            let inst = req.instrument.as_ref().unwrap().build(ctx, "/instrument")?;
            if !inst.magnitude_system.eq_ignore_ascii_case(magnitude_system) && magnitude_system != "unspecified" {
                return Err(Error::new(
                    artpop_core::ErrorCode::UnitMismatch,
                    format!("Source magnitudes are {} but the instrument expects {}.", magnitude_system, inst.magnitude_system),
                )
                .at("/instrument/magnitude_system"));
            }
            Some(inst)
        }
    };
    let obs_seed = if req.render.kind == RenderKind::Artificial { Some(ctx.seed()?) } else { None };
    let mut band_specs: Vec<(usize, f64)> = Vec::with_capacity(req.observations.len());
    for (i, obs) in req.observations.iter().enumerate() {
        let p = format!("/observations/{i}");
        let bi = artpop_core::filters::find_band(bands, &obs.bandpass)
            .ok_or_else(|| Error::unknown_filter(&format!("{p}/bandpass"), &obs.bandpass, bands))?;
        let scale = match req.render.kind {
            RenderKind::Ideal => 10f64.powf(0.4 * req.render.output_zpt),
            RenderKind::Artificial => inst_built
                .as_ref()
                .unwrap()
                .mag_count_scale(&obs.bandpass, obs.exposure_s.unwrap())
                .map_err(|e| e.under(&p))?,
        };
        band_specs.push((bi, scale));
    }

    // Verify `source.inline_stars.magnitude_system` matches the population/instrument magnitude system.
    if let Some(ref inl) = prepared_inline
        && let Some(ref inl_ms) = inl.magnitude_system
    {
        if magnitude_system != "unspecified" && !inl_ms.eq_ignore_ascii_case(magnitude_system) {
            return Err(Error::new(
                artpop_core::ErrorCode::UnitMismatch,
                format!("Inline stars are in '{}' but the source population is '{}'.", inl_ms, magnitude_system),
            )
            .at("/source/inline_stars/magnitude_system"));
        }
        if let Some(ref inst) = inst_built
            && !inl_ms.eq_ignore_ascii_case(&inst.magnitude_system)
        {
            return Err(Error::new(
                artpop_core::ErrorCode::UnitMismatch,
                format!("Inline stars are in '{}' but the instrument expects '{}'.", inl_ms, inst.magnitude_system),
            )
            .at("/source/inline_stars/magnitude_system"));
        }
    }

    let t_dep = std::time::Instant::now();
    let mut deposited = match &prepared {
        PreparedSource::Recipe(rs, prep) => rs.deposit_multi_band_streaming(
            &band_specs, geometry.coordinates, geometry.width, geometry.height,
            Some(prep), ctx.exec.max_grid_pixels, InvalidPolicy::Error,
        )?,
        PreparedSource::Catalog(s) => {
            let outside = s.inside.iter().filter(|&&v| !v).count();
            band_specs.par_iter().map(|&(b, scale)| {
                let weights: Vec<f64> = s.mags[b].iter().map(|m| scale * 10f64.powf(-0.4 * m)).collect();
                let (image, stats) = artpop_core::image::deposit(
                    geometry.coordinates, geometry.width, geometry.height, &s.x, &s.y, Some(&weights), Some(&s.inside), InvalidPolicy::Error,
                )?;
                Ok((image, stats, outside))
            }).collect::<Result<Vec<_>>>()?
        }
    };

    // Optional foreground/field inline stars deposited directly on top of every band before PSF convolution.
    let mut inline_meta: Option<Value> = None;
    if let Some(ref inl) = prepared_inline {
        let mut deposited_count = 0u64;
        if !inl.xs.is_empty() {
            for (bi, (img, _, _)) in deposited.iter_mut().enumerate() {
                let scale = band_specs[bi].1;
                let weights: Vec<f64> = inl.band_mags[bi].iter().map(|&m| scale * 10f64.powf(-0.4 * m)).collect();
                let (add_img, add_st) = artpop_core::image::deposit(
                    geometry.coordinates,
                    geometry.width,
                    geometry.height,
                    &inl.xs,
                    &inl.ys,
                    Some(&weights),
                    Some(&inl.inside),
                    InvalidPolicy::Error,
                )?;
                for (d, a) in img.data.iter_mut().zip(&add_img.data) {
                    *d += a;
                }
                if bi == 0 {
                    deposited_count = add_st.deposited;
                }
            }
        }
        let info = json!({
            "count": inl.total,
            "deposited": deposited_count,
            "outside_marked": inl.outside_marked,
            "outside_dropped": inl.outside_dropped,
            "magnitude_system": inl.magnitude_system.as_deref().unwrap_or(magnitude_system),
            "digest": inl.digest,
        });
        stages.insert("inline_stars".into(), info.clone());
        if let Some(Value::Object(src_stage)) = stages.get_mut("source") {
            src_stage.insert("inline_stars".into(), info.clone());
        }
        inline_meta = Some(info);
    }
    let dep_ms_each = t_dep.elapsed().as_secs_f64() * 1000.0 / req.observations.len() as f64;

    let store = ctx.store();
    let unit = format!("flux (zpt={})", req.render.output_zpt);
    let psf_ref = psf_in_mem.as_ref();
    let per_band_ref = per_band_psfs.as_slice();
    let include_variance = req.outputs.include_variance;
    let overwrite = req.outputs.overwrite;
    let output_zpt = req.render.output_zpt;
    let boundary = req.render.boundary.unwrap_or(if req.telescope.is_some() { Boundary::Fill } else { Boundary::Wrap });
    let render_kind = req.render.kind;

    let inline_meta_ref = inline_meta.as_ref();
    let fits_planes_ref = req.outputs.fits_planes.as_deref();
    struct BandOutput {
        entry: Value,
        artifacts: Vec<crate::store::ArtifactRef>,
        rgb: Option<(String, Image, Option<f64>)>,
        edge: f64,
        sky: f64,
        read_noise: f64,
    }
    let band_outputs: Result<Vec<BandOutput>> = req
        .observations
        .par_iter()
        .zip(deposited.into_par_iter())
        .enumerate()
        .map(|(i, (obs, (mut img, st, marked_outside)))| -> Result<BandOutput> {
            let p = format!("/observations/{i}");
            let mut timings = Timings::start();
            timings.0.push(("deposit", dep_ms_each));
            let mut stats = serde_json::to_value(&st).unwrap();
            stats["marked_outside_excluded"] = json!(marked_outside);

            let mut band_arts = Vec::new();
            let kernel = per_band_ref[i].as_ref().or(psf_ref);
            // Attribute the light already in this frame, before the common
            // extinction screen and PSF. Include source.inline_stars in the target.
            let mut target_signal = st.deposited_signal;
            let mut field_signal = 0.;
            if let Some(f) = &field {
                if inline_meta_ref.is_some() {
                    target_signal = img.sum();
                }
                field_signal = f.points(i, &obs.bandpass, band_specs[i].1, &mut img)?;
            }
            let edge = if render_kind == RenderKind::Artificial && (st.deposited > 0 || inline_meta_ref.is_some() || field.is_some()) {
                kernel.map_or(0.0, |(_, k, meta)| {
                    let peak = field.as_ref().and_then(|f| f.screened_peak(i, &img));
                    super::observe::point_edge_signal(&img, k, meta, peak)
                })
            } else { 0.0 };
            let units = match render_kind {
                RenderKind::Ideal => SmoothUnits::Flux { zpt: output_zpt },
                RenderKind::Artificial => SmoothUnits::Counts { instrument: inst_built.as_ref().unwrap(), exposure_s: obs.exposure_s.unwrap(), zpt: output_zpt },
            };
            let smooth = render_smooth_components(store, smooth_components, geometry, &obs.bandpass, None, &units, &mut img).map_err(|e| e.under(&p))?;
            if let Some(f) = &field {
                target_signal += super::field::smooth_flux(&smooth);
                field_signal += f.finish(store, i, &obs.bandpass, &units, &mut img).map_err(|e| e.under("/field"))?;
            }
            timings.lap("smooth");

            let mut inputs = vec![src_id.clone()];
            let mut convolution = Value::Null;
            if let Some((pid, k, kmeta)) = kernel {
                let (out, info) = convolve::convolve(&img, k, boundary, Method::Auto, true).map_err(|e| e.under(&p))?;
                img = out;
                convolution = json!({ "psf_artifact_id": pid, "info": info, "psf": kmeta });
                inputs.push(pid.clone());
            }
            timings.lap("convolve");

            let (oid, meta, mut summary, src_opt, raw_opt, ideal_opt, sky, cal, rn2) = match render_kind {
                RenderKind::Ideal => {
                    let sum = img.sum();
                    let (width, height) = (img.width, img.height);
                    let mut meta = json!({
                        "kind": "ideal",
                        "bandpass": obs.bandpass,
                        "zpt": output_zpt,
                        "magnitude_system": magnitude_system,
                        "unit": unit,
                        "width": width,
                        "height": height,
                        "geometry": geometry,
                        "histogram": stats,
                        "smooth_components": smooth,
                        "convolution": convolution,
                        "boundary": boundary,
                        "planes": { "image": unit },
                    });
                    if let Some(f) = &field {
                        meta["field"] = f.info.clone();
                    }
                    if let Some(im) = inline_meta_ref {
                        meta["inline_stars"] = im.clone();
                    }
                    let (oid, ideal_keep) = if retain_obs {
                        let shared = std::sync::Arc::new(img.data);
                        let (a, _) = store.put(Bundle {
                            kind: "observation",
                            created_by: "observe.ideal".into(),
                            inputs,
                            metadata: meta.clone(),
                            members: vec![Member::f64_shared("image", std::sync::Arc::clone(&shared), vec![height, width], Some(&unit))],
                        })?;
                        timings.lap("store");
                        let id = a.artifact_id.clone();
                        band_arts.push(a);
                        (Some(id), (want_fits || want_png || want_rgb).then_some((width, height, shared)))
                    } else {
                        (None, Some((width, height, std::sync::Arc::new(img.data))))
                    };
                    let mut res = json!({
                        "observation_artifact_id": oid,
                        "bandpass": obs.bandpass,
                        "zpt": output_zpt,
                        "width": width,
                        "height": height,
                        "image_sum": sum,
                        "histogram": stats,
                        "smooth_components": smooth,
                        "timings_ms": timings.json(),
                    });
                    if oid.is_none() {
                        res.as_object_mut().unwrap().remove("observation_artifact_id");
                    }
                    (oid, meta, res, None, None, ideal_keep, 0.0, 1.0, 0.0)
                }
                RenderKind::Artificial => {
                    let inst = inst_built.as_ref().unwrap();
                    let exposure_s = obs.exposure_s.unwrap();
                    let clamped = imager::sanitize_expected(&mut img).map_err(|e| e.under(&p))?;
                    let sky = match obs.sky_sb_mag_arcsec2 {
                        Some(sb) => inst.sb_to_counts_per_pixel(sb, &obs.bandpass, exposure_s, geometry.pixel_scale("/source/geometry")?).map_err(|e| e.under(&p))?,
                        None => 0.0,
                    };
                    let raw = imager::realize_counts(&img, sky, inst.read_noise, obs_seed.unwrap(), &obs.bandpass).map_err(|e| e.under(&p))?;
                    timings.lap("noise");
                    let cal = inst.calibration_factor(&obs.bandpass, exposure_s, output_zpt).map_err(|e| e.under(&p))?;
                    let rn2 = inst.read_noise * inst.read_noise;
                    let (expected_sum, raw_sum) = rayon::join(|| img.sum(), || raw.sum());
                    let (width, height) = (img.width, img.height);
                    let shape = vec![height, width];
                    let planes = json!({
                        "image": unit,
                        "source_counts": "counts",
                        "raw_counts": "counts",
                        "expected_variance_counts": "counts^2",
                        "expected_variance_calibrated": format!("({unit})^2"),
                    });
                    let mut meta = json!({
                        "kind": "artificial",
                        "bandpass": obs.bandpass,
                        "zpt": output_zpt,
                        "magnitude_system": magnitude_system,
                        "unit": unit,
                        "exposure_s": exposure_s,
                        "sky_sb_mag_arcsec2": obs.sky_sb_mag_arcsec2,
                        "sky_counts": sky,
                        "calibration": cal,
                        "read_noise": inst.read_noise,
                        "instrument": inst,
                        "width": width,
                        "height": height,
                        "geometry": geometry,
                        "histogram": stats,
                        "smooth_components": smooth,
                        "convolution": convolution,
                        "boundary": boundary,
                        "negative_residuals_clamped": clamped,
                        "noise": { "poisson": artpop_core::rng::POISSON_ALGORITHM, "normal": artpop_core::rng::NORMAL_ALGORITHM, "blocks": artpop_core::rng::BLOCK_ALGORITHM, "streams": ["observe.shot_noise/<band>/block<k>", "observe.read_noise/<band>/block<k>"] },
                        "planes": planes,
                    });
                    if let Some(f) = &field {
                        meta["field"] = f.info.clone();
                    }
                    if let Some(im) = inline_meta_ref {
                        meta["inline_stars"] = im.clone();
                    }
                    timings.lap("planes");
                    let (oid, src_keep, raw_keep) = if retain_obs {
                        let src_arc = std::sync::Arc::new(img.data);
                        let raw_arc = std::sync::Arc::new(raw.data);
                        let members = vec![
                            Member::derived_f64("image", "raw_counts", shape.clone(), Some(&unit), AffineTransform { add1: -sky, add2: 0.0, mul: cal }),
                            Member::f64_shared("source_counts", std::sync::Arc::clone(&src_arc), shape.clone(), Some("counts")),
                            Member::f64_shared("raw_counts", std::sync::Arc::clone(&raw_arc), shape.clone(), Some("counts")),
                            Member::derived_f64("expected_variance_counts", "source_counts", shape.clone(), Some("counts^2"), AffineTransform { add1: sky, add2: rn2, mul: 1.0 }),
                            Member::derived_f64("expected_variance_calibrated", "source_counts", shape, Some(&format!("({unit})^2")), AffineTransform { add1: sky, add2: rn2, mul: cal * cal }),
                        ];
                        let (a, _) = store.put(Bundle { kind: "observation", created_by: "observe.artificial".into(), inputs, metadata: meta.clone(), members })?;
                        timings.lap("store");
                        let id = a.artifact_id.clone();
                        band_arts.push(a);
                        let (sk, rk) = if want_fits || want_png || want_rgb { (Some((width, height, src_arc)), Some((width, height, raw_arc))) } else { (None, None) };
                        (Some(id), sk, rk)
                    } else {
                        (None, Some((width, height, std::sync::Arc::new(img.data))), Some((width, height, std::sync::Arc::new(raw.data))))
                    };
                    let mut res = json!({
                        "observation_artifact_id": oid,
                        "bandpass": obs.bandpass,
                        "zpt": output_zpt,
                        "exposure_s": exposure_s,
                        "sky_counts": sky,
                        "calibration": cal,
                        "read_noise": inst.read_noise,
                        "width": width,
                        "height": height,
                        "psf_edge_counts": edge,
                        "expected_source_counts": expected_sum,
                        "raw_counts_sum": raw_sum,
                        "histogram": stats,
                        "smooth_components": smooth,
                        "planes": planes,
                        "timings_ms": timings.json(),
                    });
                    if oid.is_none() {
                        res.as_object_mut().unwrap().remove("observation_artifact_id");
                    }
                    (oid, meta, res, src_keep, raw_keep, None, sky, cal, rn2)
                }
            };

            if field.is_some() {
                let total = target_signal + field_signal;
                summary["field_flux_fraction_before_dust"] = json!((total > 0.).then(|| field_signal / total));
            }
            // Large field catalogs can have tens of thousands of profiles.
            // Keep complete per-object diagnostics in retained observations.
            if is_scene && smooth.len() > 100 {
                summary.as_object_mut().unwrap().remove("smooth_components");
                summary["num_smooth_components"] = json!(smooth.len());
                summary["smooth_flux_in_frame"] = json!(super::field::smooth_flux(&smooth));
            }
            let mut entry = json!({ "bandpass": obs.bandpass, "observation_artifact_id": oid, "summary": summary });
            let keep_plane = |name: &str, default_on: bool| -> bool {
                match fits_planes_ref {
                    Some(list) => list.iter().any(|p| p == name),
                    None => default_on,
                }
            };
            if let Some((ref dir_raw, ref dir_path)) = out_dir_path {
                let mut files = Vec::new();
                if want_fits {
                    struct FitsJob<'a> {
                        raw_dest: String,
                        path: PathBuf,
                        width: usize,
                        height: usize,
                        slice: &'a [f64],
                        affine: Option<AffineTransform>,
                        plane: String,
                        unit: String,
                    }
                    let mut jobs: Vec<FitsJob<'_>> = Vec::new();
                    match render_kind {
                        RenderKind::Ideal => {
                            if keep_plane("image", true) {
                                let (w, h, ref data) = *ideal_opt.as_ref().unwrap();
                                let name = format!("{}_image.fits", obs.bandpass);
                                jobs.push(FitsJob { raw_dest: format!("{dir_raw}/{name}"), path: dir_path.join(&name), width: w, height: h, slice: data.as_slice(), affine: None, plane: "image".into(), unit: unit.clone() });
                            }
                        }
                        RenderKind::Artificial => {
                            let (w, h, ref sc) = *src_opt.as_ref().unwrap();
                            let (_, _, ref rc) = *raw_opt.as_ref().unwrap();
                            if keep_plane("image", true) {
                                let n_img = format!("{}_image.fits", obs.bandpass);
                                jobs.push(FitsJob { raw_dest: format!("{dir_raw}/{n_img}"), path: dir_path.join(&n_img), width: w, height: h, slice: rc.as_slice(), affine: Some(AffineTransform { add1: -sky, add2: 0.0, mul: cal }), plane: "image".into(), unit: unit.clone() });
                            }
                            if keep_plane("source_counts", true) {
                                let n_sc = format!("{}_source_counts.fits", obs.bandpass);
                                jobs.push(FitsJob { raw_dest: format!("{dir_raw}/{n_sc}"), path: dir_path.join(&n_sc), width: w, height: h, slice: sc.as_slice(), affine: None, plane: "source_counts".into(), unit: "counts".into() });
                            }
                            if keep_plane("raw_counts", true) {
                                let n_rc = format!("{}_raw_counts.fits", obs.bandpass);
                                jobs.push(FitsJob { raw_dest: format!("{dir_raw}/{n_rc}"), path: dir_path.join(&n_rc), width: w, height: h, slice: rc.as_slice(), affine: None, plane: "raw_counts".into(), unit: "counts".into() });
                            }
                            if keep_plane("expected_variance_counts", include_variance) {
                                let n_vc = format!("{}_expected_variance_counts.fits", obs.bandpass);
                                jobs.push(FitsJob { raw_dest: format!("{dir_raw}/{n_vc}"), path: dir_path.join(&n_vc), width: w, height: h, slice: sc.as_slice(), affine: Some(AffineTransform { add1: sky, add2: rn2, mul: 1.0 }), plane: "expected_variance_counts".into(), unit: "counts^2".into() });
                            }
                            if keep_plane("expected_variance_calibrated", include_variance) {
                                let n_vcal = format!("{}_expected_variance_calibrated.fits", obs.bandpass);
                                jobs.push(FitsJob { raw_dest: format!("{dir_raw}/{n_vcal}"), path: dir_path.join(&n_vcal), width: w, height: h, slice: sc.as_slice(), affine: Some(AffineTransform { add1: sky, add2: rn2, mul: cal * cal }), plane: "expected_variance_calibrated".into(), unit: format!("({unit})^2") });
                            }
                        }
                    }
                    let oid_ref = oid.as_deref();
                    jobs.par_iter().try_for_each(|j| -> Result<()> {
                        export_fits_slice_in_memory(&j.path, overwrite, j.width, j.height, j.slice, j.affine, oid_ref, &j.plane, &j.unit, &meta, false)?;
                        Ok(())
                    })?;
                    files.extend(jobs.into_iter().map(|j| j.raw_dest));
                }
                if want_png {
                    let opts = DisplayOptions { percentile_low: 0.1, percentile_high: 99.9, stretch: Stretch::Linear, colormap: Colormap::GrayR, origin: Origin::Lower, max_size: 1024 };
                    let (png, info) = match render_kind {
                        RenderKind::Ideal => {
                            let (w, h, ref data) = *ideal_opt.as_ref().unwrap();
                            artpop_io::preview::render_png_slice(w, h, data, &opts)?
                        }
                        RenderKind::Artificial => {
                            // Apply affine calibration inside PNG rendering without cloning the full raw plane!
                            let (w, h, ref rc) = *raw_opt.as_ref().unwrap();
                            artpop_io::preview::render_png_affine(w, h, rc, -sky, cal, &opts)?
                        }
                    };
                    let png_name = format!("{}_preview.png", obs.bandpass);
                    write_atomic(&dir_path.join(&png_name), &png, overwrite)?;
                    if retain_obs
                        && let Some(ref obs_id) = oid
                    {
                        let pmeta = json!({ "source": { "artifact_id": obs_id, "plane": Value::Null }, "display": opts, "info": info, "media_type": "image/png" });
                        let (pr, _) = store.put(Bundle { kind: "preview", created_by: "image.preview".into(), inputs: vec![obs_id.clone()], metadata: pmeta, members: vec![Member::file("png", png, "image/png")] })?;
                        band_arts.push(pr);
                    }
                    files.push(format!("{dir_raw}/{png_name}"));
                }
                entry["exports"] = json!(files);
            }
            let rgb_plane = if want_rgb {
                let (cal_img, known_sig) = match render_kind {
                    RenderKind::Ideal => {
                        let (w, h, ref data) = *ideal_opt.as_ref().unwrap();
                        (Image { width: w, height: h, data: data.as_ref().clone() }, None)
                    }
                    RenderKind::Artificial => {
                        let (w, h, ref rc) = *raw_opt.as_ref().unwrap();
                        let mut data = rc.as_ref().clone();
                        AffineTransform { add1: -sky, add2: 0.0, mul: cal }.apply_slice_in_place(&mut data);
                        let sig = cal.abs() * (sky + rn2).max(0.0).sqrt();
                        (Image { width: w, height: h, data }, Some(sig))
                    }
                };
                Some((obs.bandpass.clone(), cal_img, known_sig))
            } else {
                None
            };
            Ok(BandOutput { entry, artifacts: band_arts, rgb: rgb_plane, edge, sky, read_noise: rn2.sqrt() })
        })
        .collect();

    let mut observations = Vec::with_capacity(req.observations.len());
    let mut rgb_planes: Vec<Option<(String, Image, Option<f64>)>> = Vec::with_capacity(req.observations.len());
    for (obs, band) in req.observations.iter().zip(band_outputs?) {
        super::observe::warn_psf_edge(ctx, &obs.bandpass, band.edge, band.sky, band.read_noise);
        observations.push(band.entry);
        artifacts.extend(band.artifacts);
        rgb_planes.push(band.rgb);
    }

    if field.is_some() {
        let dominant: Vec<_> = observations.iter().filter_map(|obs| {
            let fraction = obs["summary"]["field_flux_fraction_before_dust"].as_f64()?;
            (fraction > 0.8).then(|| format!("{} ({:.1}%)", obs["bandpass"].as_str().unwrap(), 100. * fraction))
        }).collect();
        if !dominant.is_empty() {
            ctx.warn("FIELD_DOMINATES", format!(
                "The field supplies over 80% of the in-frame light before foreground extinction and convolution in {}. Check the target luminosity, bright-star counts and field magnitude limits.",
                dominant.join(", ")));
        }
    }

    let mut rgb_preview_id: Option<String> = None;
    let mut rgb_path_out: Option<String> = None;
    if let (Some(rgb_spec), Some((indices, q, stretch, adv))) = (&req.outputs.rgb, &rgb_resolved) {
        let mut band_names = Vec::with_capacity(indices.len());
        let mut band_inputs = Vec::with_capacity(indices.len());
        for (bi, &idx) in indices.iter().enumerate() {
            let (bp, img, known_sig) = rgb_planes[idx].as_ref().unwrap();
            band_names.push(bp.clone());
            band_inputs.push(artpop_io::preview::BandInput {
                image: img,
                scale: rgb_spec.scales.as_ref().map_or(1.0, |sc| sc[bi]),
                wavelength_um: artpop_io::preview::filter_wavelength_um(bp),
                hue_deg: None,
                known_sky_sigma: *known_sig,
                label: Some(bp.as_str()),
            });
        }
        let identity_3band = matches!(rgb_spec.preset, RgbPreset::Lupton) && band_inputs.len() == 3 && adv.hue_range.is_none();
        let (png, diag) = artpop_io::preview::render_multiband_rgb(&band_inputs, identity_3band, *q, *stretch, rgb_spec.minimum, rgb_spec.origin, rgb_spec.max_size.clamp(16, 8192), adv)
            .map_err(|e| e.under("/outputs/rgb"))?;
        let rgb_scales: Vec<f64> = band_inputs.iter().map(|b| b.scale).collect();
        for (code, msg) in collect_rgb_warnings(&[], &rgb_scales, adv, &diag) {
            ctx.warn(code, msg);
        }
        let png_bytes = png.len();
        if let Some((ref dir_raw, ref dir_path)) = out_dir_path {
            let dest = dir_path.join(&rgb_spec.filename);
            write_atomic(&dest, &png, overwrite)?;
            rgb_path_out = Some(format!("{dir_raw}/{}", rgb_spec.filename));
        }
        if retain_obs || out_dir_path.is_none() {
            let obs_inputs: Vec<String> = indices
                .iter()
                .filter_map(|&idx| observations[idx]["observation_artifact_id"].as_str().map(String::from))
                .collect();
            let pmeta = json!({
                "bands": band_names,
                "preset": rgb_spec.preset,
                "q": diag.resolved_q,
                "stretch": diag.resolved_stretch,
                "minimum": rgb_spec.minimum,
                "origin": rgb_spec.origin,
                "advanced": adv,
                "diagnostics": diag,
                "media_type": "image/png"
            });
            let (pr, _) = store.put(Bundle { kind: "preview", created_by: "image.rgb".into(), inputs: obs_inputs, metadata: pmeta, members: vec![Member::file("png", png, "image/png")] })?;
            rgb_preview_id = Some(pr.artifact_id.clone());
            artifacts.push(pr);
        }
        stages.insert(
            "rgb".into(),
            json!({
                "path": rgb_path_out,
                "preview_artifact_id": rgb_preview_id,
                "bytes": png_bytes,
                "width": diag.width,
                "height": diag.height,
                "bands": band_names,
                "preset": rgb_spec.preset,
                "diagnostics": diag,
            }),
        );
    }

    if let Some((ref dir_raw, ref dir_path)) = out_dir_path
        && req.outputs.export_formats.contains(&ExportKind::Csv)
        && let Some((rp, _)) = &population_output
    {
        let mut cols = vec!["star_id".into(), "component".into(), "initial_mass".into(), "current_mass".into()];
        cols.extend(rp.filters.iter().cloned());
        stream_recipe_population_csv(&dir_path.join("population.csv"), req.outputs.overwrite, rp, &cols, MagFrame::Apparent)?;
        stages.insert("population_csv".into(), json!(format!("{dir_raw}/population.csv")));
    }

    stages.insert("observations".into(), json!(observations));
    let mut res = json!({
        "population_artifact_id": population_output.as_ref().filter(|_| retains(RetainKind::Population)).map(|(_, id)| id),
        "source_artifact_id": if retains(RetainKind::Source) { json!(src_id) } else { Value::Null },
        "psf_artifact_id": psf_in_mem.filter(|_| !is_scene || retains(RetainKind::Psf)).map(|(id, _, _)| id),
        "stages": stages,
    });
    if let Some(p) = rgb_path_out {
        res["rgb_path"] = json!(p);
    }
    if let Some(pid) = rgb_preview_id {
        res["rgb_preview_artifact_id"] = json!(pid);
    }
    let mut out = OpOutput::new(res);
    out.artifacts = artifacts;
    Ok(out)
}
