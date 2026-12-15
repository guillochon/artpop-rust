//! Dust: per-pixel line-of-sight extinction distributions applied to sources.
//!
//! `dust.map-build` turns per-level light images into a compact `dust_map` artifact
//! ([`artpop_core::dust::DustMap`]). `source.build` takes `dust: {map, extinction_law}`; every resolved
//! star then draws its own `A_V` from its pixel's distribution and smooth light is dimmed by the pixel's
//! mean transmission, so resolved and unresolved light see the same dust.

use crate::codec::read_image;
use crate::store::{Member, Store};
use crate::types::ArtifactInput;
use crate::{Ctx, OpOutput};
use artpop_core::dust::DustMap;
use artpop_core::error::{Error, ErrorCode, Result};
use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

pub const KIND: &str = "dust_map";

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MapBuildRequest {
    /// Extinction levels `A_V,k` in magnitudes, strictly increasing (2 to 64 levels).
    pub av_levels: Vec<f64>,
    /// One image artifact per level: the light (any linear unit) that sits behind `A_V,k`, e.g. FITS planes
    /// imported with `artifact.import`. Images must share the source frame's width and height.
    pub light_images: Vec<ArtifactInput>,
}

pub fn map_build(ctx: &Ctx, req: MapBuildRequest) -> Result<OpOutput> {
    if req.light_images.len() != req.av_levels.len() {
        return Err(Error::new(ErrorCode::ShapeMismatch, "Give one light image per extinction level.").at("/light_images"));
    }
    let mut planes = Vec::with_capacity(req.light_images.len());
    for (k, a) in req.light_images.iter().enumerate() {
        let p = format!("/light_images/{k}");
        let l = ctx.store().load(&a.artifact_id, &p, &["image"])?;
        planes.push(read_image(&l, "image").map_err(|e| e.at(&p))?);
    }
    let (w, h) = (planes[0].width, planes[0].height);
    artpop_core::spatial::checked_pixels(w, h, ctx.config().limits.max_image_pixels)?;
    if planes.iter().any(|p| p.width != w || p.height != h) {
        return Err(Error::new(ErrorCode::ShapeMismatch, "All light images must have the same shape.").at("/light_images"));
    }
    let views: Vec<&[f64]> = planes.iter().map(|p| p.data.as_slice()).collect();
    let map = DustMap::from_light_planes(w, h, &req.av_levels, &views).map_err(|e| e.under("/light_images"))?;
    let totals: Vec<f64> = planes.iter().map(|p| p.data.iter().sum()).collect();
    let all: f64 = totals.iter().sum();
    let light_fraction: Vec<f64> = totals.iter().map(|t| if all > 0.0 { t / all } else { 0.0 }).collect();
    let summary = summarize(&map);
    let meta = json!({
        "width": w,
        "height": h,
        "av_levels": map.levels,
        "row_start": map.row_start,
        "rows": map.rows,
        "layout": "fractions[row - row_start][x][level], u8 quanta summing to 255",
        "light_fraction_per_level": light_fraction,
        "summary": summary,
    });
    let inputs = req.light_images.iter().map(|a| a.artifact_id.clone()).collect();
    let nl = map.levels.len();
    let shape = vec![map.rows, w, nl];
    let r = ctx.put(KIND, meta, vec![Member::u8_owned("fractions", map.fractions, shape)], inputs)?;
    Ok(OpOutput::new(json!({
        "dust_map_artifact_id": r.artifact_id,
        "width": w,
        "height": h,
        "levels": nl,
        "dusty_rows": [map.row_start, map.row_start + map.rows],
        "light_fraction_per_level": light_fraction,
        "summary": summary,
    }))
    .with(r))
}

fn summarize(m: &DustMap) -> serde_json::Value {
    let (mut max_av, mut sum_av, mut n) = (0.0f64, 0.0f64, 0usize);
    for r in 0..m.rows {
        for x in 0..m.width {
            let a = m.pixel_mean_av(x, m.row_start + r);
            max_av = max_av.max(a);
            sum_av += a;
            n += 1;
        }
    }
    json!({ "max_pixel_mean_av": max_av, "mean_av_in_dusty_rows": if n > 0 { sum_av / n as f64 } else { 0.0 } })
}

pub fn load_map(store: &Store, id: &str, pointer: &str) -> Result<DustMap> {
    let l = store.load(id, pointer, &[KIND])?;
    let (w, h): (usize, usize) = (l.meta("width")?, l.meta("height")?);
    DustMap::from_parts(w, h, l.meta("av_levels")?, l.meta("row_start")?, l.meta("rows")?, l.u8s("fractions")?)
}

/// How `A_band / A_V` is obtained for each band of a source.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExtinctionLaw {
    /// Explicit `A_band / A_V` per band (bands without an entry are not attenuated by the map).
    Ratios { a_band_over_a_v: IndexMap<String, f64> },
    /// Cardelli, Clayton & Mathis (1989) at each filter's effective wavelength.
    Ccm89 {
        #[serde(default = "rv_mw")]
        r_v: f64,
    },
}

fn rv_mw() -> f64 {
    3.1
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DustSpec {
    /// A `dust_map` artifact from `dust.map-build`, matching the source frame.
    pub map: ArtifactInput,
    pub extinction_law: ExtinctionLaw,
}

/// Resolved dust attached to a stored source and its smooth components.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DustRef {
    pub dust_map_artifact_id: String,
    /// `A_band / A_V` per source band.
    pub a_band_over_a_v: IndexMap<String, f64>,
    /// Seed of the per-star level draws (16 hex digits).
    pub seed_hex: String,
}

impl DustRef {
    pub fn ratio(&self, band: &str) -> Option<f64> {
        self.a_band_over_a_v
            .get(band)
            .or_else(|| self.a_band_over_a_v.iter().find(|(k, _)| artpop_core::filters::bands_match(k, band)).map(|(_, v)| v))
            .copied()
    }
}

/// Validate a dust spec against a source frame and its bands.
pub fn resolve(ctx: &Ctx, spec: &DustSpec, bands: &[String], geometry: &crate::types::Geometry, seed: artpop_core::rng::Seed) -> Result<(DustRef, DustMap)> {
    let map = load_map(ctx.store(), &spec.map.artifact_id, "/dust/map/artifact_id")?;
    if map.width != geometry.width || map.height != geometry.height {
        return Err(Error::new(
            ErrorCode::ShapeMismatch,
            format!("Dust map is {}x{} but the source frame is {}x{}.", map.width, map.height, geometry.width, geometry.height),
        )
        .at("/dust/map"));
    }
    let mut ratios = IndexMap::new();
    match &spec.extinction_law {
        ExtinctionLaw::Ratios { a_band_over_a_v } => {
            for (k, v) in a_band_over_a_v {
                if !v.is_finite() || *v < 0.0 {
                    return Err(Error::invalid(&format!("/dust/extinction_law/a_band_over_a_v/{k}"), "Ratios must be finite and non-negative."));
                }
            }
            let mut missing = Vec::new();
            for b in bands {
                let r = a_band_over_a_v.get(b).or_else(|| a_band_over_a_v.iter().find(|(k, _)| artpop_core::filters::bands_match(k, b)).map(|(_, v)| v));
                match r {
                    Some(r) => {
                        ratios.insert(b.clone(), *r);
                    }
                    None => missing.push(b.as_str()),
                }
            }
            if !missing.is_empty() {
                ctx.warn("DUST_BAND_UNATTENUATED", format!("No A_band/A_V ratio for bands {}; the dust map does not dim them.", missing.join(", ")));
            }
        }
        ExtinctionLaw::Ccm89 { r_v } => {
            if !(r_v.is_finite() && *r_v > 0.0) {
                return Err(Error::invalid("/dust/extinction_law/r_v", "R_V must be positive."));
            }
            for b in bands {
                let info = artpop_core::filters::catalog()
                    .get(b)
                    .ok_or_else(|| Error::invalid("/dust/extinction_law", format!("Band {b} has no catalog wavelength; give explicit ratios.")))?;
                ratios.insert(b.clone(), artpop_core::dust::ccm89(info.lam_eff_angstrom, *r_v).map_err(|e| e.under("/dust"))?);
            }
        }
    }
    Ok((DustRef { dust_map_artifact_id: spec.map.artifact_id.clone(), a_band_over_a_v: ratios, seed_hex: seed.to_hex() }, map))
}

/// A dust map loaded for rendering, with per-band level transmissions.
#[derive(Debug, Clone)]
pub struct LoadedDust {
    pub map: Arc<DustMap>,
    pub seed: u64,
    /// `A_band / A_V` per source band index (0 for unattenuated bands).
    pub ratios: Vec<f64>,
}

impl LoadedDust {
    pub fn load(store: &Store, r: &DustRef, bands: &[String]) -> Result<LoadedDust> {
        LoadedDust::from_map(r, load_map(store, &r.dust_map_artifact_id, "/source/dust")?, bands)
    }

    pub fn from_map(r: &DustRef, map: DustMap, bands: &[String]) -> Result<LoadedDust> {
        let seed = artpop_core::rng::Seed::parse(&r.seed_hex, "/source/dust/seed_hex")?.0;
        Ok(LoadedDust { map: Arc::new(map), seed, ratios: bands.iter().map(|b| r.ratio(b).unwrap_or(0.0)).collect() })
    }

    /// Add each star's drawn extinction to materialized magnitudes (`mags[band][star]`; empty bands are
    /// skipped). `index(j)` is star `j`'s generated index, the key of its draw.
    pub fn add_extinction(
        &self,
        coords: artpop_core::spatial::Coordinates,
        xs: &[f64],
        ys: &[f64],
        index: impl Fn(usize) -> u64 + Sync,
        mags: &mut [Vec<f64>],
    ) {
        use rayon::prelude::*;
        let n = xs.len();
        let levels: Vec<u8> = (0..n)
            .into_par_iter()
            .map(|j| self.map.draw_level(self.map.pixel_of(coords, xs[j], ys[j]), artpop_core::dust::star_uniform(self.seed, index(j))) as u8)
            .collect();
        for (b, col) in mags.iter_mut().enumerate() {
            if col.len() != n || self.ratios[b] == 0.0 {
                continue;
            }
            let a: Vec<f64> = self.map.levels.iter().map(|l| l * self.ratios[b]).collect();
            col.par_iter_mut().zip(levels.par_iter()).for_each(|(m, &k)| *m += a[k as usize]);
        }
    }

    /// Per-level flux factors for a band index.
    pub fn transmissions(&self, band: usize) -> Vec<f64> {
        self.map.transmissions(self.ratios[band])
    }

    /// Draw levels for stars at `(xs, ys)` with generated indices `index0..`.
    pub fn levels_into(&self, coords: artpop_core::spatial::Coordinates, xs: &[f64], ys: &[f64], index0: u64, out: &mut [u8]) {
        for (i, ((x, y), o)) in xs.iter().zip(ys).zip(out.iter_mut()).enumerate() {
            let px = self.map.pixel_of(coords, *x, *y);
            *o = self.map.draw_level(px, artpop_core::dust::star_uniform(self.seed, index0 + i as u64)) as u8;
        }
    }

    /// Multiply weights by each star's drawn transmission.
    pub fn attenuate(&self, levels: &[u8], trans: &[f64], weights: &mut [f64]) {
        for (w, &k) in weights.iter_mut().zip(levels) {
            *w *= trans[k as usize];
        }
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InspectRequest {
    pub map: ArtifactInput,
    /// Optional `A_band / A_V` to report the frame-mean transmission for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a_band_over_a_v: Option<f64>,
}

pub fn inspect(ctx: &Ctx, req: InspectRequest) -> Result<OpOutput> {
    let m = load_map(ctx.store(), &req.map.artifact_id, "/map/artifact_id")?;
    let mut out = json!({
        "width": m.width,
        "height": m.height,
        "av_levels": m.levels,
        "dusty_rows": [m.row_start, m.row_start + m.rows],
        "summary": summarize(&m),
    });
    if let Some(r) = req.a_band_over_a_v {
        let t = m.transmissions(r);
        let mut s = 0.0;
        for y in m.row_start..m.row_start + m.rows {
            for x in 0..m.width {
                s += m.pixel_transmission(x, y, &t);
            }
        }
        out["mean_transmission_in_dusty_rows"] = json!(if m.rows > 0 { s / (m.rows * m.width) as f64 } else { 1.0 });
    }
    Ok(OpOutput::new(out))
}
