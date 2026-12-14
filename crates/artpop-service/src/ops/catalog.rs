//! Observed photometry and angular morphology, with no stellar-population model.
use crate::codec::{SmoothComponent, SmoothProfile, SourceData};
use crate::types::Geometry;
use crate::{Ctx, OpOutput};
use artpop_core::error::{Error, ErrorCode, Result};
use artpop_core::filters::{MagSystem, bands_match};
use artpop_core::spatial::{Model, OutsidePolicy};
use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

fn one() -> f64 {
    1.0
}
fn ab() -> String {
    "AB".into()
}
fn retain() -> OutsidePolicy {
    OutsidePolicy::RetainMarked
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CatalogRow {
    /// Absolute pixel coordinates in the frame's coordinate convention.
    pub x: f64,
    pub y: f64,
    /// Observed apparent magnitudes integrated over the entire source, one per band.
    pub mags: IndexMap<String, f64>,
    /// Semi-major half-light radius. Omit or set to zero for a point source.
    #[serde(default)]
    pub r_eff_arcsec: f64,
    /// Sérsic index (default 1, exponential).
    #[serde(default = "one")]
    pub n: f64,
    /// Axis ratio b/a in [0.05, 1] for extended objects.
    #[serde(default = "one")]
    pub q: f64,
    /// Major-axis angle counterclockwise from +x, in degrees.
    #[serde(default)]
    pub theta_deg: f64,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SceneCsv {
    /// Numeric table with x, y and optional r_eff_arcsec, n, q, theta_deg columns.
    /// Zero radius marks a point. Unmapped columns are ignored.
    pub path: String,
    /// Band name to apparent magnitude column.
    pub magnitude_columns: IndexMap<String, String>,
    /// Comma or whitespace by default, or one explicit character.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delimiter: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CatalogRequest {
    pub geometry: Geometry,
    /// Inline point sources and Sérsic profiles. Supply rows or csv.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<CatalogRow>>,
    /// Numeric CSV or whitespace table for large scenes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub csv: Option<SceneCsv>,
    /// Common magnitude system (AB, Vega or ST).
    #[serde(default = "ab")]
    pub magnitude_system: String,
    /// Off-frame centers default to retain_marked. Smooth wings inside the frame
    /// are rendered, while off-frame points are excluded from the histogram.
    #[serde(default = "retain")]
    pub outside: OutsidePolicy,
}

impl CatalogRequest {
    pub fn prepare(self, ctx: &Ctx, max_rows: u64) -> Result<SourceData> {
        self.geometry.validate("/geometry", ctx.config().limits.max_image_pixels)?;
        let system = MagSystem::parse(&self.magnitude_system, "/magnitude_system")?;
        let mut scene = SourceData {
            geometry: self.geometry,
            bands: Vec::new(),
            magnitude_system: system.name().into(),
            x: vec![],
            y: vec![],
            inside: vec![],
            mags: vec![],
            component: vec![],
            star_index: vec![],
            labels: None,
            smooth: vec![],
            components: vec![],
            provenance: json!({"kind": "observed_catalog"}),
        };
        let check_count = |count: usize, path: &str| {
            if count == 0 {
                return Err(Error::invalid(path, "Give at least one catalog row."));
            }
            if count as u64 > max_rows || count > u32::MAX as usize {
                return Err(Error::new(ErrorCode::ResourceLimit, "Catalog exceeds execution.max_stars.")
                    .at(path)
                    .with_details(json!({"rows": count, "max_stars": max_rows})));
            }
            Ok(())
        };
        let mut outside = 0;
        let mut dropped = 0;
        let mut add = |r: usize, row: CatalogRow, path: &str| -> Result<()> {
            let CatalogRow { x, y, mags, r_eff_arcsec, n, q, theta_deg } = row;
            let p = format!("{path}/{r}");
            if r == 0 {
                scene.bands = mags.keys().cloned().collect();
                if scene.bands.is_empty() {
                    return Err(Error::invalid(&format!("{p}/mags"), "Supply at least one magnitude per object."));
                }
                for (i, b) in scene.bands.iter().enumerate() {
                    if b.trim().is_empty() || scene.bands[..i].iter().any(|a| bands_match(a, b)) {
                        return Err(Error::invalid(
                            &format!("{p}/mags"),
                            format!("Empty or duplicate band (including aliases): '{b}'."),
                        ));
                    }
                }
                scene.mags = vec![Vec::new(); scene.bands.len()];
            }
            if mags.len() != scene.bands.len() || !scene.bands.iter().all(|b| mags.contains_key(b)) {
                return Err(Error::invalid(&format!("{p}/mags"), "Every object must supply the same bands.")
                    .with_details(json!({"expected": scene.bands, "received": mags.keys().collect::<Vec<_>>()})));
            }
            for (b, &m) in &mags {
                if !m.is_finite() {
                    return Err(Error::nonfinite(&format!("{p}/mags/{b}"), "Apparent magnitude must be finite."));
                }
            }
            if !x.is_finite() || !y.is_finite() {
                return Err(Error::nonfinite(&p, "Catalog coordinates must be finite."));
            }
            if !r_eff_arcsec.is_finite() || r_eff_arcsec < 0.0 {
                return Err(Error::invalid(
                    &format!("{p}/r_eff_arcsec"),
                    "Radius must be finite and nonnegative. Use zero for a point source.",
                ));
            }
            let g = &scene.geometry;
            let inside = g.coordinates.inside(x, y, g.width, g.height);
            if !inside {
                outside += 1;
                match self.outside {
                    OutsidePolicy::Error => {
                        return Err(Error::new(ErrorCode::OutOfDomain, "Catalog center lies outside the frame.").at(&p));
                    }
                    OutsidePolicy::Drop => {
                        dropped += 1;
                        return Ok(());
                    }
                    OutsidePolicy::RetainMarked => {}
                }
            }
            let id = scene.components.len() as u32;
            if r_eff_arcsec == 0.0 {
                scene.x.push(x);
                scene.y.push(y);
                scene.inside.push(inside);
                scene.star_index.push(r as u64);
                scene.component.push(id);
                for (b, col) in scene.bands.iter().zip(&mut scene.mags) {
                    col.push(mags[b]);
                }
            } else {
                // The central quadrature resolves the minor axis out to 1.5/q
                // subcells, with a bounded refinement region of 64 subcells.
                if !(0.05..=1.0).contains(&q) {
                    return Err(Error::invalid(&format!("{p}/q"), "Pixel integration supports 0.05 <= q <= 1."));
                }
                let r_eff = r_eff_arcsec / g.pixel_scale("/geometry")?;
                let theta = theta_deg.to_radians();
                let ellip = 1.0 - q;
                let shape = Model::Sersic { x0: x, y0: y, amplitude: 1.0, r_eff, n, ellip, theta };
                shape.validate(&p, 0)?;
                scene.smooth.push(SmoothComponent {
                    component_id: id,
                    integrate_pixels: true,
                    label: format!("row-{r}"),
                    shape,
                    profile: SmoothProfile::Sersic { r_eff_arcsec, n, ellip, theta_rad: theta },
                    apparent_mag: mags.into_iter().map(|(b, m)| (b, Some(m))).collect(),
                });
            }
            scene.components.push(json!({"id": id, "row": r}));
            Ok(())
        };
        let count = match (self.rows, self.csv) {
            (Some(rows), None) => {
                let n = rows.len();
                check_count(n, "/rows")?;
                if n > ctx.config().limits.max_inline_values {
                    return Err(Error::new(ErrorCode::ResourceLimit, "Too many inline objects. Use csv.").at("/rows"));
                }
                for (i, row) in rows.into_iter().enumerate() {
                    add(i, row, "/rows")?;
                }
                n
            }
            (None, Some(csv)) => {
                let text = ctx.read_text(&csv.path, "/csv/path")?;
                let t = artpop_io::csv::parse(&text, crate::types::delimiter(&csv.delimiter, "/csv/delimiter")?)
                    .map_err(|e| e.under("/csv"))?;
                check_count(t.rows(), "/csv")?;
                let xs = t.require("x", "/csv/path")?;
                let ys = t.require("y", "/csv/path")?;
                let (re, n, q, pa) = (t.column("r_eff_arcsec"), t.column("n"), t.column("q"), t.column("theta_deg"));
                let bands = csv
                    .magnitude_columns
                    .iter()
                    .map(|(b, c)| Ok((b, t.require(c, &format!("/csv/magnitude_columns/{b}"))?)))
                    .collect::<Result<Vec<_>>>()?;
                for r in 0..t.rows() {
                    add(
                        r,
                        CatalogRow {
                            x: xs[r],
                            y: ys[r],
                            mags: bands.iter().map(|(b, col)| ((*b).clone(), col[r])).collect(),
                            r_eff_arcsec: re.map_or(0.0, |c| c[r]),
                            n: n.map_or(1.0, |c| c[r]),
                            q: q.map_or(1.0, |c| c[r]),
                            theta_deg: pa.map_or(0.0, |c| c[r]),
                        },
                        "/csv/rows",
                    )?;
                }
                scene.provenance["csv_sha256"] = json!(crate::store::sha256_hex(text.as_bytes()));
                scene.provenance["csv"] = json!(csv);
                t.rows()
            }
            _ => return Err(Error::invalid("", "Supply exactly one of rows or csv.")),
        };
        scene.provenance["rows"] = json!(count);
        scene.provenance["outside_centers"] = json!(outside);
        scene.provenance["outside_dropped"] = json!(dropped);
        scene.provenance["outside_policy"] = json!(self.outside);
        Ok(scene)
    }
}

pub fn summary(s: &SourceData) -> Value {
    json!({
        "geometry": s.geometry, "bands": s.bands, "magnitude_system": s.magnitude_system,
        "num_stars": s.len(), "inside": s.inside.iter().filter(|&&v| v).count(),
        "num_smooth_components": s.smooth.len(), "provenance": s.provenance,
    })
}

pub fn build(ctx: &Ctx, req: CatalogRequest) -> Result<OpOutput> {
    let source = req.prepare(ctx, ctx.exec.max_stars)?;
    let mut result = summary(&source);
    let a = super::source::put_source(ctx, source, vec![])?;
    result["source_artifact_id"] = json!(a.artifact_id);
    Ok(OpOutput::new(result).with(a))
}
