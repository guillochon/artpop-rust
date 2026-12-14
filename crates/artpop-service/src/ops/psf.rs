//! PSF generation and import.

use crate::codec::{image_member, image_member_owned, read_image};
use crate::ops::image::load_psf;
use crate::types::{ArtifactInput, Quantity};
use crate::{Ctx, OpOutput};
use artpop_core::convolve::{self, Boundary, Method};
use artpop_core::error::{Error, ErrorCode, Result};
use artpop_core::image::Image;
use artpop_core::psf::diffraction::Pupil;
use artpop_core::psf::{Discretization, KernelOptions, Profile, kernel};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

fn size41() -> usize {
    41
}
fn alpha() -> f64 {
    4.765
}
fn center() -> Discretization {
    Discretization::Center
}
fn factor() -> usize {
    10
}
fn rel_tol() -> f64 {
    1e-10
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnalyticRequest {
    /// FWHM in an angular unit (with pixel_scale_arcsec) or in `pixel`.
    pub fwhm: Quantity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_scale_arcsec: Option<f64>,
    /// Odd kernel width (ArtPop default 41).
    #[serde(default = "size41")]
    pub width: usize,
    #[serde(default = "size41")]
    pub height: usize,
    /// Moffat power index (Trujillo et al. 2001 default 4.765).
    #[serde(default = "alpha")]
    pub alpha: f64,
    #[serde(default = "center")]
    pub mode: Discretization,
    /// Oversampling factor for `oversample`.
    #[serde(default = "factor")]
    pub factor: usize,
    /// Relative tolerance of `integrate` quadrature (Moffat).
    #[serde(default = "rel_tol")]
    pub integration_rel_tol: f64,
    /// Legacy synthetic spoke count (`2..=16`). Use kind=diffraction for physical struts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spider_vanes: Option<usize>,
    /// Fraction of total PSF flux placed in the diffraction spikes in `(0, 0.5)` (default `0.03` when `spider_vanes` is set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spider_fraction: Option<f64>,
    /// Orientation angle of the first diffraction spoke in degrees counterclockwise from +x (default `0.0`; e.g. `45.0` for diagonal Hubble spikes).
    #[serde(default)]
    pub spider_angle_deg: f64,
}

fn default_strut_width() -> f64 {
    0.01
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiffractionRequest {
    /// Clear outer aperture diameter in meters.
    pub diameter_m: f64,
    /// Monochromatic wavelength in nm, e.g. a measured bandpass pivot. Give this or filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wavelength_nm: Option<f64>,
    /// Bundled filter name. Uses its effective wavelength as a monochromatic approximation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    /// Detector scale in arcsec/pixel. Inherited from geometry for inline PSFs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_scale_arcsec: Option<f64>,
    /// Central obscuration diameter divided by outer diameter, in [0, 1).
    #[serde(default)]
    pub obscuration: f64,
    /// Up to 16 radial struts in degrees CCW from +x. Each gives a perpendicular spike pair.
    #[serde(default)]
    pub strut_angles_deg: Vec<f64>,
    /// Full strut width as a fraction of outer diameter.
    #[serde(default = "default_strut_width")]
    pub strut_width_fraction: f64,
    /// RMS pointing jitter per axis, in arcsec.
    #[serde(default)]
    pub jitter_sigma_arcsec: f64,
    #[serde(default = "size41")]
    pub width: usize,
    #[serde(default = "size41")]
    pub height: usize,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[schemars(transform = build_schema)]
pub enum BuildRequest {
    Gaussian(AnalyticRequest),
    Moffat(AnalyticRequest),
    /// Monochromatic pupil FFT with square-pixel integration and optional Gaussian jitter.
    Diffraction(DiffractionRequest),
    /// Pinned instrument kernel or analytic ground seeing, matched to each band.
    Reference(super::telescope::Reference),
}

// The registry adds its two envelope fields and additionalProperties=false at
// the root. Expose the variant fields there too, keeping the strict oneOf
// branches for both top-level and inline PSFs.
fn build_schema(schema: &mut schemars::Schema) {
    let mut properties = serde_json::Map::new();
    if let Some(variants) = schema.get_mut("oneOf").and_then(Value::as_array_mut) {
        for variant in variants {
            if let Some(fields) = variant["properties"].as_object_mut() {
                for (key, field) in fields.iter_mut().filter(|(key, _)| *key != "kind") {
                    properties.insert(key.clone(), std::mem::replace(field, json!({})));
                }
                fields.insert("schema_version".into(), json!({}));
                fields.insert("execution".into(), json!({}));
                if fields.contains_key("diameter_m") {
                    variant["oneOf"] = json!([
                        {"properties":{"wavelength_nm":{"type":"number"}},"required":["wavelength_nm"]},
                        {"properties":{"filter":{"type":"string"}},"required":["filter"]}
                    ]);
                }
            }
        }
    }
    properties.insert("kind".into(), json!({"type":"string","enum":["gaussian","moffat","diffraction","reference"]}));
    schema.insert("type".into(), json!("object"));
    schema.insert("required".into(), json!(["kind"]));
    schema.insert("properties".into(), Value::Object(properties));
    schema.insert("additionalProperties".into(), json!(false));
}

fn validate_spider(p: &AnalyticRequest) -> Result<()> {
    let (vanes, frac, angle_deg) = (p.spider_vanes, p.spider_fraction, p.spider_angle_deg);
    let Some(n_vanes) = vanes else {
        if frac.is_some() {
            return Err(Error::invalid("/spider_fraction", "spider_fraction requires spider_vanes to be set."));
        }
        return Ok(());
    };
    if !(2..=16).contains(&n_vanes) {
        return Err(Error::invalid("/spider_vanes", "spider_vanes must be between 2 and 16."));
    }
    if frac.is_some_and(|f| !(f > 0.0 && f < 0.5)) {
        return Err(Error::invalid("/spider_fraction", "spider_fraction must lie strictly in (0, 0.5)."));
    }
    if !angle_deg.is_finite() {
        return Err(Error::nonfinite("/spider_angle_deg", "spider_angle_deg must be finite."));
    }
    Ok(())
}

fn apply_spider_spikes(k: &mut Image, p: &AnalyticRequest) -> Option<Value> {
    let n_vanes = p.spider_vanes?;
    let f = p.spider_fraction.unwrap_or(0.03);
    let angle_deg = p.spider_angle_deg;
    let (w, h) = (k.width, k.height);
    let (cx, cy) = ((w / 2) as f64, (h / 2) as f64);
    let r_max = cx.min(cy).max(4.0);
    let base_rad = angle_deg.to_radians();
    let angles: Vec<(f64, f64, bool)> = if n_vanes.is_multiple_of(2) {
        let half = n_vanes / 2;
        (0..half)
            .map(|m| {
                let th = base_rad + (m as f64) * std::f64::consts::PI / (half as f64);
                (th.cos(), th.sin(), true)
            })
            .collect()
    } else {
        (0..n_vanes)
            .map(|m| {
                let th = base_rad + (m as f64) * std::f64::consts::TAU / (n_vanes as f64);
                (th.cos(), th.sin(), false)
            })
            .collect()
    };
    let sig_t = 0.60f64;
    let inv_2sig2 = 0.5 / (sig_t * sig_t);
    let mut spikes = vec![0.0f64; w * h];
    let mut sp_sum = 0.0f64;
    for y in 0..h {
        let dy = y as f64 - cy;
        for x in 0..w {
            let dx = x as f64 - cx;
            let r2 = dx * dx + dy * dy;
            if r2 < 0.25 {
                continue;
            }
            let r = r2.sqrt();
            let taper = (-(r / (r_max * 0.88)).powi(4)).exp();
            let radial = 1.0 / (1.0 + (r / 4.5).powf(1.55));
            let inner = 1.0 - (-r2 / (2.0 * 1.8 * 1.8)).exp();
            let mut acc = 0.0f64;
            for &(ca, sa, bidir) in &angles {
                let along = dx * ca + dy * sa;
                if bidir || along > 0.0 {
                    let perp = -dx * sa + dy * ca;
                    acc += (-perp * perp * inv_2sig2).exp();
                }
            }
            let v = acc * radial * taper * inner;
            spikes[y * w + x] = v;
            sp_sum += v;
        }
    }
    if sp_sum > 0.0 {
        let inv_sp = 1.0 / sp_sum;
        let core_sum = k.sum();
        let inv_core = if core_sum > 0.0 { 1.0 / core_sum } else { 1.0 };
        let mut tot = 0.0f64;
        for (dst, &sv) in k.data.iter_mut().zip(&spikes) {
            let v = (1.0 - f) * (*dst * inv_core) + f * (sv * inv_sp);
            *dst = v;
            tot += v;
        }
        if tot > 0.0 {
            let inv_t = 1.0 / tot;
            for dst in &mut k.data {
                *dst *= inv_t;
            }
        }
    }
    Some(json!({ "vanes": n_vanes, "fraction": f, "angle_deg": angle_deg }))
}

/// An inline PSF build request OR an existing imported PSF artifact (`"sha256:..."` or `{"artifact_id": "..."}`).
/// Custom `Deserialize` branches on string / `artifact_id` so invalid fields keep exact JSON paths.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum PsfSpec {
    Artifact(ArtifactInput),
    Build(BuildRequest),
}

impl<'de> Deserialize<'de> for PsfSpec {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let v = Value::deserialize(deserializer)?;
        let is_artifact = v.is_string() || v.as_object().is_some_and(|m| m.contains_key("artifact_id"));
        if is_artifact {
            ArtifactInput::deserialize(v).map(PsfSpec::Artifact).map_err(serde::de::Error::custom)
        } else {
            BuildRequest::deserialize(v).map(PsfSpec::Build).map_err(serde::de::Error::custom)
        }
    }
}

/// Bind only instrument references. Explicit optical wavelengths and reusable
/// user kernels can still be shared across different bands.
pub(super) fn bind_reference(spec: &mut Option<PsfSpec>, band: &str) -> Result<()> {
    if let Some(PsfSpec::Build(BuildRequest::Reference(reference))) = spec {
        reference.bind(band)?;
    }
    Ok(())
}

pub struct ResolvedPsf {
    pub artifact_id: Option<String>,
    pub kernel: Image,
    pub metadata: Value,
}

impl ResolvedPsf {
    /// Apply the kernel and record a dependency only if the PSF is stored.
    pub fn apply(&self, image: &mut Image, boundary: Boundary, method: Method, inputs: &mut Vec<String>) -> Result<Value> {
        let (out, info) = convolve::convolve(image, &self.kernel, boundary, method, true)?;
        *image = out;
        inputs.extend(self.artifact_id.iter().cloned());
        Ok(json!({ "psf_artifact_id": self.artifact_id, "info": info, "psf": self.metadata }))
    }
}

/// Resolve an artifact or inline PSF specification and summarize the effective kernel.
pub fn resolve_psf_spec(
    ctx: &Ctx,
    spec: PsfSpec,
    default_pixel_scale: Option<f64>,
    retain_psf: bool,
    pointer: &str,
    artifacts: &mut Vec<crate::store::ArtifactRef>,
) -> Result<(ResolvedPsf, Value)> {
    match spec {
        PsfSpec::Artifact(a) => {
            let (k, meta) = load_psf(ctx, &a.artifact_id, &format!("{pointer}/artifact_id"))?;
            if let (Some(psf_ps), Some(geom_ps)) = (meta.get("pixel_scale_arcsec").and_then(Value::as_f64), default_pixel_scale)
                && psf_ps > 0.0
                && geom_ps > 0.0
                && ((psf_ps - geom_ps).abs() / geom_ps) > 0.02
            {
                ctx.warn(
                    "PSF_PIXEL_SCALE_MISMATCH",
                    format!(
                        "PSF {} pixel scale ({psf_ps:.5}\"/px) differs from source geometry ({geom_ps:.5}\"/px); use psf.transform (bin_factor) if this is an oversampled kernel.",
                        a.artifact_id
                    ),
                );
            }
            let stage = json!({ "psf_artifact_id": a.artifact_id, "width": k.width, "height": k.height, "kind": meta.get("kind") });
            Ok((ResolvedPsf { artifact_id: Some(a.artifact_id), kernel: k, metadata: meta }, stage))
        }
        PsfSpec::Build(p) => {
            let (k, meta, mut stage) = make_kernel(ctx, p, default_pixel_scale).map_err(|e| e.under(pointer))?;
            let pid = if retain_psf {
                let r = ctx.put("psf", meta.clone(), vec![image_member("kernel", &k, "fraction")], vec![]).map_err(|e| e.under(pointer))?;
                let id = r.artifact_id.clone();
                stage["psf_artifact_id"] = json!(id);
                artifacts.push(r);
                Some(id)
            } else {
                None
            };
            Ok((ResolvedPsf { artifact_id: pid, kernel: k, metadata: meta }, stage))
        }
    }
}

fn resolve_pupil(p: &DiffractionRequest, default_pixel_scale: Option<f64>) -> Result<(Pupil, f64)> {
    let scale =
        p.pixel_scale_arcsec.or(default_pixel_scale).ok_or_else(|| Error::invalid("/pixel_scale_arcsec", "Diffraction requires a detector pixel scale."))?;
    let wavelength_nm = match (&p.filter, p.wavelength_nm) {
        (None, Some(w)) => w,
        (Some(name), None) => {
            let cat = artpop_core::filters::catalog();
            let f = cat.get(name).ok_or_else(|| Error::unknown_filter("/filter", name, &cat.filters.iter().map(|f| f.name.clone()).collect::<Vec<_>>()))?;
            f.lam_eff_angstrom / 10.0
        }
        _ => {
            return Err(Error::invalid("/wavelength_nm", "Give exactly one of wavelength_nm or filter (bundled effective wavelength)."));
        }
    };
    let pupil = Pupil {
        diameter_m: p.diameter_m,
        wavelength_nm,
        obscuration: p.obscuration,
        strut_angles_deg: p.strut_angles_deg.clone(),
        strut_width_fraction: p.strut_width_fraction,
        jitter_sigma_arcsec: p.jitter_sigma_arcsec,
    };
    Ok((pupil, scale))
}

impl AnalyticRequest {
    fn plan(&self, ctx: &Ctx, default_scale: Option<f64>, moffat: bool) -> Result<(f64, KernelOptions)> {
        let scale = self.pixel_scale_arcsec.or(default_scale);
        if let Some(s) = scale {
            artpop_core::error::require_positive(s, "/pixel_scale_arcsec", "Pixel scale")?;
        }
        let fwhm = crate::units::fwhm_pixels(&self.fwhm, scale, "/fwhm")?;
        if moffat && self.alpha <= 1.0 {
            return Err(Error::invalid("/alpha", "Moffat alpha must exceed 1 for a normalizable profile."));
        }
        let opts = KernelOptions { mode: self.mode, factor: self.factor, rel_tol: self.integration_rel_tol, ..Default::default() };
        let mut bytes = opts.workspace_bytes(self.width, self.height)?;
        validate_spider(self)?;
        if self.spider_vanes.is_some() {
            bytes = bytes.max(16 * (self.width * self.height) as u64);
        }
        if bytes > ctx.exec.max_memory_bytes {
            return Err(Error::new(ErrorCode::ResourceLimit, "Analytic PSF exceeds max_memory_bytes.").at("/width"));
        }
        Ok((fwhm, opts))
    }
}

/// Validate build work and return the bytes retained by the final kernel.
pub(super) fn preflight(ctx: &Ctx, req: &BuildRequest, default_scale: Option<f64>) -> Result<u64> {
    let pixels = match req {
        BuildRequest::Reference(p) => return p.preflight(ctx, default_scale),
        BuildRequest::Diffraction(p) => {
            let (pupil, scale) = resolve_pupil(p, default_scale)?;
            pupil.fft_sizes(p.width, p.height, scale, ctx.exec.max_memory_bytes)?;
            p.width * p.height
        }
        BuildRequest::Gaussian(p) | BuildRequest::Moffat(p) => {
            p.plan(ctx, default_scale, matches!(req, BuildRequest::Moffat(_)))?;
            p.width * p.height
        }
    };
    Ok((pixels * size_of::<f64>()) as u64)
}

fn make_kernel(ctx: &Ctx, req: BuildRequest, default_pixel_scale: Option<f64>) -> Result<(Image, Value, Value)> {
    let (k, mut meta, mut stage) = match req {
        BuildRequest::Reference(p) => p.make(ctx, default_pixel_scale)?,
        BuildRequest::Diffraction(p) => {
            let (pupil, scale) = resolve_pupil(&p, default_pixel_scale)?;
            let (k, info) = pupil.kernel(p.width, p.height, scale, ctx.exec.max_memory_bytes)?;
            if info.prenormalization_sum < 0.95 {
                ctx.warn("PSF_TRUNCATED", format!("The diffraction kernel contains {:.1}% of the modeled flux before normalization. Increase width and height to retain more of the wings.", 100.0 * info.prenormalization_sum));
            }
            let mut profile = json!(pupil);
            profile["kind"] = json!("diffraction");
            profile["filter"] = json!(p.filter);
            let mut meta = json!(info);
            meta["profile"] = profile;
            meta["kind"] = json!("diffraction");
            meta["pixel_scale_arcsec"] = json!(scale);
            meta["mode"] = json!("integrate");
            (k, meta.clone(), meta)
        }
        BuildRequest::Gaussian(ref p) | BuildRequest::Moffat(ref p) => {
            let ps = p.pixel_scale_arcsec.or(default_pixel_scale);
            let moffat = matches!(req, BuildRequest::Moffat(_));
            let (fwhm, opts) = p.plan(ctx, default_pixel_scale, moffat)?;
            let profile = if moffat { Profile::moffat_from_fwhm(fwhm, p.alpha) } else { Profile::gaussian_from_fwhm(fwhm) };
            let (mut k, info) = kernel(&profile, p.width, p.height, &opts)?;
            let spider = apply_spider_spikes(&mut k, p);
            if fwhm < 2.5 && matches!(p.mode, Discretization::Center | Discretization::LinearInterp) {
                ctx.warn(
                    "PSF_UNDERSAMPLED",
                    format!("PSF FWHM is {fwhm:.3} pixels. Use mode=integrate or mode=oversample with factor=10 to integrate over detector pixels."),
                );
            }
            let stage = json!({ "profile": profile, "fwhm_pixels": fwhm, "prenormalization_sum": info.prenormalization_sum, "spider": spider });
            let mut meta = stage.clone();
            meta["kind"] = stage["profile"]["kind"].clone();
            meta["pixel_scale_arcsec"] = json!(ps);
            meta["mode"] = json!(p.mode);
            meta["factor"] = json!(p.factor);
            meta["evaluations"] = json!(info.evaluations);
            (k, meta, stage)
        }
    };
    if let (Some(ps), Some(geom)) = (meta["pixel_scale_arcsec"].as_f64(), default_pixel_scale)
        && geom > 0.0
        && ((ps - geom).abs() / geom) > 0.02
    {
        ctx.warn("PSF_PIXEL_SCALE_MISMATCH", format!(
            "Inline PSF scale ({ps:.5} arcsec/pixel) differs from source geometry ({geom:.5} arcsec/pixel). Omit pixel_scale_arcsec to inherit the source scale."
        ));
    }
    let (cx, cy) = (k.width / 2, k.height / 2);
    meta["width"] = json!(k.width);
    meta["height"] = json!(k.height);
    meta["origin"] = json!([cx, cy]);
    meta["normalized"] = json!(true);
    stage["peak"] = json!(k.get(cx, cy));
    stage["sum"] = json!(k.sum());
    Ok((k, meta, stage))
}

pub fn build(ctx: &Ctx, req: BuildRequest) -> Result<OpOutput> {
    let (k, meta, mut stage) = make_kernel(ctx, req, None)?;
    let r = ctx.put("psf", meta, vec![image_member_owned("kernel", k, "fraction")], vec![])?;
    stage["psf_artifact_id"] = json!(r.artifact_id);
    Ok(OpOutput::new(stage).with(r))
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FitsInput {
    pub path: String,
    #[serde(default)]
    pub hdu: Option<usize>,
    #[serde(default)]
    pub extname: Option<String>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportRequest {
    #[serde(default)]
    pub fits: Option<FitsInput>,
    #[serde(default)]
    pub image: Option<ArtifactInput>,
    /// Small inline kernel `values_yx[y][x]`.
    #[serde(default)]
    pub values_yx: Option<Vec<Vec<f64>>>,
    /// Divide by the kernel sum (must be well away from zero).
    #[serde(default = "yes")]
    pub normalize: bool,
    /// Allow negative kernel values (generic image convolution only).
    #[serde(default)]
    pub allow_signed: bool,
}

/// Parse a numeric FITS header card value (e.g. `PIXELSCL= 0.11 / comment`).
fn parse_fits_card_f64(cards: &[String], key: &str) -> Option<f64> {
    for card in cards {
        let Some((lhs, rhs)) = card.split_once('=') else {
            continue;
        };
        if lhs.trim().eq_ignore_ascii_case(key) {
            let val = rhs.split('/').next().unwrap_or("").trim();
            if let Ok(v) = val.parse::<f64>()
                && v.is_finite()
            {
                return Some(v);
            }
        }
    }
    None
}

pub fn import(ctx: &Ctx, req: ImportRequest) -> Result<OpOutput> {
    let (img, source, pixel_scale_arcsec, oversamp): (Image, Value, Option<f64>, Option<f64>) = match (&req.fits, &req.image, &req.values_yx) {
        (Some(f), None, None) => {
            let p = ctx.read_path(&f.path, "/fits/path")?;
            let r = artpop_io::fits::read_image(&p, f.hdu, f.extname.as_deref()).map_err(|e| e.at("/fits"))?;
            let ps = parse_fits_card_f64(&r.cards, "PIXELSCL").filter(|&v| v > 0.0);
            let os = parse_fits_card_f64(&r.cards, "OVERSAMP").filter(|&v| v > 0.0);
            (r.image, json!({ "fits": p, "hdu": r.hdu_index, "image_type": r.image_type }), ps, os)
        }
        (None, Some(a), None) => {
            let l = ctx.store().load(&a.artifact_id, "/image/artifact_id", &["image", "psf"])?;
            let member = if l.manifest.kind == "psf" { "kernel" } else { "image" };
            let ps = l.manifest.metadata.get("pixel_scale_arcsec").and_then(Value::as_f64);
            let os = l.manifest.metadata.get("oversamp").and_then(Value::as_f64);
            (read_image(&l, member)?, json!({ "artifact_id": a.artifact_id }), ps, os)
        }
        (None, None, Some(rows)) => {
            let h = rows.len();
            let w = rows.first().map_or(0, |r| r.len());
            if h == 0 || w == 0 || rows.iter().any(|r| r.len() != w) {
                return Err(Error::new(ErrorCode::ShapeMismatch, "values_yx must be a nonempty rectangular array.").at("/values_yx"));
            }
            (Image::new(w, h, rows.iter().flatten().copied().collect())?, json!({ "inline": true }), None, None)
        }
        _ => {
            return Err(Error::invalid("", "Give exactly one of fits, image, or values_yx."));
        }
    };
    artpop_core::error::require_finite(&img.data, "/psf", "PSF")?;
    if !req.allow_signed && img.data.iter().any(|v| *v < 0.0) {
        return Err(Error::invalid("/allow_signed", "The PSF has negative values; set allow_signed for generic (non-physical) convolution."));
    }
    let sum = img.sum();
    let k = if req.normalize {
        if !sum.is_finite() || sum.abs() < 1.0 / 100.0 {
            return Err(
                Error::invalid("/normalize", "The kernel sum must be finite and sufficiently far from zero to normalize.").with_details(json!({ "sum": sum }))
            );
        }
        Image { data: img.data.iter().map(|v| v / sum).collect(), ..img }
    } else {
        img
    };
    if k.width % 2 == 0 || k.height % 2 == 0 {
        ctx.warn("EVEN_KERNEL", "Even-sized kernels are centered at index size/2 (Astropy convention); odd sizes avoid half-pixel shifts.");
    }
    let meta = json!({
        "kind": "empirical",
        "width": k.width,
        "height": k.height,
        "origin": [k.width / 2, k.height / 2],
        "pixel_scale_arcsec": pixel_scale_arcsec,
        "oversamp": oversamp,
        "normalized": req.normalize,
        "prenormalization_sum": sum,
        "signed": k.data.iter().any(|v| *v < 0.0),
        "source": source,
    });
    let r = ctx.put("psf", meta, vec![image_member("kernel", &k, "fraction")], req.image.iter().map(|a| a.artifact_id.clone()).collect())?;
    Ok(OpOutput::new(json!({
        "psf_artifact_id": r.artifact_id,
        "width": k.width,
        "height": k.height,
        "pixel_scale_arcsec": pixel_scale_arcsec,
        "oversamp": oversamp,
        "prenormalization_sum": sum,
    }))
    .with(r))
}

fn one_usize() -> usize {
    1
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TransformRequest {
    /// Existing PSF artifact (e.g. an imported NASA GSFC oversampled or detector PSF).
    pub psf: ArtifactInput,
    /// Optional explicit Gaussian blur sigma in input PSF pixels (mutually exclusive with `target_fwhm_pixels`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blur_sigma_pixels: Option<f64>,
    /// Optional target post-binning Gaussian FWHM in output pixels (solves for detector/drizzle blur automatically).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_fwhm_pixels: Option<f64>,
    /// Integer block-sum downsampling factor (e.g. `8` for 8x oversampled -> native detector pixels).
    #[serde(default = "one_usize")]
    pub bin_factor: usize,
    /// Optional centered crop `[width, height]` applied after binning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop_size: Option<[usize; 2]>,
    /// Extrapolate a measured halo and fixed-width spikes after blur, binning and crop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extend: Option<artpop_core::psf::wings::Extension>,
    /// Re-normalize the transformed kernel to unit sum (default true).
    #[serde(default = "yes")]
    pub normalize: bool,
}

/// Resolve detector-space dimensions without reading or transforming the kernel.
pub(super) fn transform_input(ctx: &Ctx, req: &TransformRequest) -> Result<crate::store::Loaded> {
    if req.blur_sigma_pixels.is_some() && req.target_fwhm_pixels.is_some() {
        return Err(Error::invalid("/target_fwhm_pixels", "Give at most one of blur_sigma_pixels or target_fwhm_pixels."));
    }
    let l = ctx.store().load(&req.psf.artifact_id, "/psf/artifact_id", &["psf"])?;
    if req.blur_sigma_pixels.is_some_and(|s| s < 0.0) {
        return Err(Error::invalid("/blur_sigma_pixels", "Blur sigma must be nonnegative."));
    }
    if req.target_fwhm_pixels.is_some_and(|t| t <= 0.0) {
        return Err(Error::invalid("/target_fwhm_pixels", "Target FWHM must be positive."));
    }
    let (w, h) = (l.meta::<usize>("width")?, l.meta::<usize>("height")?);
    if req.bin_factor == 0 || req.bin_factor > w.min(h) {
        return Err(Error::invalid("/bin_factor", "Use a positive factor that fits inside the PSF."));
    }
    if req.blur_sigma_pixels.is_some_and(|s| s > w.max(h) as f64) {
        return Err(Error::invalid("/blur_sigma_pixels", "Blur sigma exceeds the PSF extent."));
    }
    let binned = [w / req.bin_factor, h / req.bin_factor];
    if req.target_fwhm_pixels.is_some_and(|t| t > binned[0].max(binned[1]) as f64) {
        return Err(Error::invalid("/target_fwhm_pixels", "Target FWHM exceeds the binned PSF extent."));
    }
    let [cw, ch] = req.crop_size.unwrap_or(binned);
    if cw == 0 || ch == 0 || cw > binned[0] || ch > binned[1] {
        return Err(Error::invalid("/crop_size", "Use a positive crop within the binned PSF."));
    }
    if let Some(spec) = &req.extend {
        spec.validate(cw, ch, ctx.exec.max_memory_bytes).map_err(|e| e.under("/extend"))?;
    }
    Ok(l)
}

// A zero from the Gaussian fitter means insufficient samples.
pub(super) fn measured_width(ctx: &Ctx, width: f64) -> Option<f64> {
    if width > 0. && width.is_finite() {
        Some(width)
    } else {
        ctx.warn("PSF_UNDERSAMPLED", "Too few samples across the PSF core for a Gaussian FWHM fit. The measured width is unavailable.");
        None
    }
}

pub fn transform(ctx: &Ctx, req: TransformRequest) -> Result<OpOutput> {
    let l = transform_input(ctx, &req)?;
    let src = read_image(&l, "kernel")?;
    let src_ps = l.manifest.metadata.get("pixel_scale_arcsec").and_then(Value::as_f64);
    let out_ps = src_ps.map(|ps| ps * req.bin_factor as f64);
    let (applied_sigma, mut k) = if let Some(target) = req.target_fwhm_pixels {
        artpop_core::psf::solve_blur_sigma_for_fwhm(&src, target, req.bin_factor)?
    } else {
        let sig = req.blur_sigma_pixels.unwrap_or(0.0);
        let blurred = artpop_core::psf::gaussian_blur(&src, sig)?;
        (sig, artpop_core::psf::block_sum_bin(&blurred, req.bin_factor)?)
    };
    if let Some([cw, ch]) = req.crop_size {
        k = artpop_core::psf::center_crop(&k, cw, ch)?;
    }
    let mut extension = None;
    if let Some(spec) = &req.extend {
        let (extended, fit) = spec.apply(&k, ctx.exec.max_memory_bytes).map_err(|e| e.under("/extend"))?;
        k = extended;
        extension = Some(fit);
        ctx.warn("PSF_WINGS_MODELED", "The outer PSF is extrapolated. Inspect spike directions and the modeled flux before using this kernel for photometry.");
    }
    let sum = k.sum();
    if req.normalize {
        if !sum.is_finite() || sum.abs() < 1.0 / 100.0 {
            return Err(Error::invalid("/normalize", "Transformed kernel sum must be finite and sufficiently far from zero to normalize.")
                .with_details(json!({ "sum": sum })));
        }
        for v in &mut k.data {
            *v /= sum;
        }
    }
    let measured_fwhm = measured_width(ctx, artpop_core::psf::measure_gaussian_fwhm_pix(&k));
    if let Some(target) = req.target_fwhm_pixels
        && measured_fwhm.is_none_or(|width| (width - target).abs() > artpop_core::psf::BLUR_FIT_TOLERANCE_PIXELS)
    {
        ctx.warn(
            "TARGET_UNREACHABLE",
            format!("Could not match target_fwhm_pixels ({target:.3} px). Blur cannot sharpen the PSF. Inspect measured_fwhm_pixels."),
        );
    }
    if k.width.is_multiple_of(2) || k.height.is_multiple_of(2) {
        ctx.warn("EVEN_KERNEL", "Transformed kernel has even dimensions; crop to an odd size to avoid half-pixel shifts.");
    }
    let mut meta = json!({
        "kind": "transformed",
        "source_psf_artifact_id": req.psf.artifact_id,
        "blur_sigma_pixels": applied_sigma,
        "bin_factor": req.bin_factor,
        "pixel_scale_arcsec": out_ps,
        "width": k.width,
        "height": k.height,
        "origin": [k.width / 2, k.height / 2],
        "normalized": req.normalize,
        "prenormalization_sum": sum,
        "measured_fwhm_pixels": measured_fwhm,
    });
    if let Some(info) = &extension {
        meta["extension"] = json!(info);
    }
    let (width, height) = (k.width, k.height);
    let r = ctx.put("psf", meta, vec![image_member_owned("kernel", k, "fraction")], vec![req.psf.artifact_id.clone()])?;
    let mut result = json!({
        "psf_artifact_id": r.artifact_id,
        "width": width,
        "height": height,
        "pixel_scale_arcsec": out_ps,
        "applied_blur_sigma_pixels": applied_sigma,
        "measured_fwhm_pixels": measured_fwhm,
        "prenormalization_sum": sum,
    });
    if let Some(info) = extension {
        result["extension"] = json!(info);
    }
    Ok(OpOutput::new(result).with(r))
}
