//! One-shot agent simulation brief generator (`artpop-rust generate '<description>'`).
//!
//! Emits a self-contained, environment-aware playbook so a coding agent can go from a
//! single command (`uvx artpop-rust generate '<object to simulate>'`) straight to a
//! visually verified PNG (and optional calibrated FITS files) without installing
//! `artpop-rust` globally or restarting the agent.

use crate::setup;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct InstalledDataset {
    pub dataset_id: String,
    pub version: String,
    pub photometric_system: String,
    pub files: u64,
    pub complete: bool,
}

impl InstalledDataset {
    fn to_json(&self) -> Value {
        json!({
            "dataset_id": self.dataset_id,
            "version": self.version,
            "photometric_system": self.photometric_system,
            "files": self.files,
            "complete": self.complete,
        })
    }
}

#[derive(Debug, Clone)]
pub struct GenerateOptions {
    pub prompt: String,
    pub output: Option<PathBuf>,
    pub fits: bool,
    pub workspace: Option<PathBuf>,
    pub cwd: PathBuf,
    pub home: Option<PathBuf>,
    pub cli_cmd: String,
    pub is_uvx: bool,
    pub data_dir: Option<PathBuf>,
    pub artifact_dir: PathBuf,
    pub installed_datasets: Vec<InstalledDataset>,
}

/// Reject obvious non-PNG file extensions on `--output` (e.g. `renders/gc.jpg`,
/// `out.fits`) while still allowing directory names that contain dots (`./run-v2.5`).
pub fn validate_output_arg(p: &Path) -> Result<(), String> {
    if p.is_dir() {
        return Ok(());
    }
    let Some(ext) = p.extension().and_then(|e| e.to_str()) else {
        return Ok(());
    };
    let lower = ext.to_ascii_lowercase();
    if lower == "png" {
        return Ok(());
    }
    let unsupported_file_ext = matches!(
        lower.as_str(),
        "jpg"
            | "jpeg"
            | "webp"
            | "gif"
            | "bmp"
            | "tif"
            | "tiff"
            | "svg"
            | "pdf"
            | "fits"
            | "fit"
            | "fts"
            | "json"
            | "txt"
            | "md"
            | "csv"
    );
    if unsupported_file_ext {
        return Err(format!(
            "--output '{}' has unsupported file extension '.{ext}'; artpop-rust renders PNG images (use a '.png' filename or pass a directory path).",
            p.display()
        ));
    }
    Ok(())
}

/// Detect whether the natural-language prompt asks for FITS files (avoiding false
/// positives like "benefits" or explicit negations like "no FITS" / "without FITS").
pub fn prompt_mentions_fits(prompt: &str) -> bool {
    let cleaned = prompt.replace(['\'', '\u{2019}'], "");
    let tokens: Vec<String> = cleaned
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_ascii_lowercase())
        .collect();
    for (idx, tok) in tokens.iter().enumerate() {
        if tok == "fits" {
            let window: Vec<&str> = tokens[idx.saturating_sub(3)..idx]
                .iter()
                .map(String::as_str)
                .filter(|t| !matches!(*t, "the" | "any" | "a"))
                .collect();
            let prev = window.last().copied();
            let prev2 = window.len().checked_sub(2).map(|i| window[i]);
            let negated = matches!(prev, Some("no" | "without" | "skip" | "omit" | "not"))
                || (matches!(prev, Some("keep" | "save" | "write" | "export" | "include" | "output"))
                    && matches!(prev2, Some("not" | "dont" | "no" | "never")));
            if !negated {
                return true;
            }
        }
    }
    false
}

fn has_word(lower: &str, word: &str) -> bool {
    let bytes = lower.as_bytes();
    let wlen = word.len();
    let mut start = 0;
    while let Some(pos) = lower[start..].find(word) {
        let abs = start + pos;
        let before_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let after = abs + wlen;
        let after_ok = after == bytes.len() || !bytes[after].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

/// Infer the primary MIST v2.5 photometric system from the prompt when an observatory is named.
pub fn detect_observatory(prompt: &str) -> Option<&'static str> {
    let lower = prompt.to_ascii_lowercase();
    let roman_words = ["roman", "wfi", "wfirst", "f062", "f087", "f106", "f129", "f146", "f158", "f184", "f213"];
    if roman_words.iter().any(|w| has_word(&lower, w)) {
        return Some("Roman");
    }
    if ["jwst", "nircam", "webb"].iter().any(|w| has_word(&lower, w)) {
        return Some("JWST");
    }
    if has_word(&lower, "uvis") || has_word(&lower, "wfc3") {
        return Some(if has_word(&lower, "ir") { "HST_WFC3_IR" } else { "HST_WFC3_UVIS" });
    }
    if ["hubble", "hst", "acs", "hudf"].iter().any(|w| has_word(&lower, w)) {
        return Some("HST_ACS_WFC");
    }
    if ["subaru", "hsc"].iter().any(|w| has_word(&lower, w)) {
        return Some("HSC");
    }
    if ["lsst", "rubin"].iter().any(|w| has_word(&lower, w)) {
        return Some("LSST");
    }
    None
}

/// Detect obvious out-of-scope targets (planets, gas nebulae, black holes) so the
/// brief flags them up front per Section 1.
pub fn detect_out_of_scope(prompt: &str) -> Option<&'static str> {
    let lower = prompt.to_ascii_lowercase();
    let solar_system = [
        "jupiter", "saturn", "mars", "venus", "mercury", "neptune", "uranus", "pluto", "exoplanet", "solar system",
        "comet", "asteroid", "lunar",
    ];
    if solar_system.iter().any(|w| has_word(&lower, w)) {
        return Some(
            "Solar System objects and planets are out of scope for artpop-rust (which simulates stellar populations). Explain this concisely and offer the closest stellar scene instead (e.g. a rich Milky Way starfield or open cluster).",
        );
    }
    let gas_or_bh = [
        "black hole", "accretion disk", "emission nebula", "planetary nebula", "orion nebula", "carina nebula",
        "pillars of creation", "supernova remnant",
    ];
    if gas_or_bh.iter().any(|w| has_word(&lower, w)) {
        return Some(
            "Emission/gas nebulae and black-hole accretion disks are out of scope for artpop-rust (which models resolved/unresolved stellar populations). Explain this concisely and offer the closest physically faithful stellar scene (e.g. the young Trapezium star cluster or a nuclear star cluster).",
        );
    }
    None
}

fn default_rgb_preset(prompt: &str) -> &'static str {
    let lower = prompt.to_ascii_lowercase();
    // A stellar system may sit in a galaxy scene. Prefer the galaxy
    // preset for groups and fields containing globular-cluster systems.
    let galaxy_words = ["galaxy cluster", "cluster of galaxies", "galaxy group", "group of galaxies",
        "galaxy clusters", "galaxies", "abell", "coma cluster", "virgo cluster", "perseus cluster",
        "fornax cluster", "bullet cluster", "galaxy with", "galaxy and", "globular cluster system", "globular cluster halo"];
    let stellar_words = ["globular", "open cluster", "star cluster", "stellar cluster", "young cluster",
        "double cluster", "nuclear cluster", "m13", "47 tuc", "omega cen", "persei", "pleiades", "r136"];
    if galaxy_words.iter().any(|w| has_word(&lower, w)) {
        "galaxy"
    } else if stellar_words.iter().any(|w| has_word(&lower, w)) {
        "cluster"
    } else {
        "galaxy"
    }
}

fn needs_scene_checklist(lower: &str) -> bool {
    [
        "deep field", "deep-field", "deep survey", "survey field", "hudf", "extragalactic", "high redshift",
        "high-redshift", "high-z", "galaxy", "galaxies", "udg", "udgs", "dwarf spheroidal", "abell",
        "coma cluster", "virgo cluster", "perseus cluster", "fornax cluster", "bullet cluster",
        "m31", "andromeda", "m51", "m83", "m87", "m101", "df2",
    ].iter().any(|word| has_word(lower, word))
}

const SCENE_CHECKLIST: &[&str] = &[
    "Check background number counts and colors against the intended depth. `source.catalog` accepts observed-frame magnitudes directly. The optional `field_galaxies.py` samples a uniform field up to z = 2. Supply higher-redshift colors, intergalactic absorption and clustering externally.",
    "Convert physical half-light radii to angular sizes using the angular diameter distance at each redshift. With apparent magnitudes and `r_eff_arcsec`, omit any extra surface-brightness dimming.",
    "Match a processed observation with telescope.blur_sigma_pixels or target_fwhm_arcsec when measured. Inspect the brightest star at full resolution in each band. Check PSF wings and spike directions. For `PSF_EDGE_VISIBLE`, prefer a wider measured PSF or try `psf.transform` with `{\"extend\":{\"size\":255}}` and inspect the extrapolation.",
    "For galaxy clusters, decide whether to add globular clusters and ultra-diffuse galaxies. Supply their counts, positions and luminosities in the catalog or via `source.compose`.",
    "Add foreground stars explicitly if the field needs them. For quick illustrative context use field.preset=deep or galactic. For measured neighbors use field.csv and check the density and colors against the sightline.",
    "Save the request and response with the seed, input catalogs and PSFs. Record which scene components were approximated or omitted.",
];

/// Recommend companion bundled skills relevant to the user's description.
pub fn recommend_skills(prompt: &str) -> Vec<&'static str> {
    let lower = prompt.to_ascii_lowercase();
    let mut rec = Vec::new();
    if detect_observatory(prompt) == Some("Roman") {
        rec.push("observatory-roman-wfi");
    }
    let scene_words = [
        "globular", "cluster", "m13", "47 tuc", "omega cen", "double cluster", "persei", "pleiades", "spiral",
        "whirlpool", "m51", "m83", "m101", "edge-on", "disk", "elliptical", "m87", "dwarf", "udg", "ultra-diffuse",
        "df2", "deep field", "hudf", "abell", "galaxies", "markarian", "virgo", "group", "interacting", "starfield", "halo", "bulge",
    ];
    if needs_scene_checklist(&lower) || scene_words.iter().any(|w| has_word(&lower, w)) {
        rec.push("astro-scene-modeling");
    }
    let rgb_words = [
        "rgb", "color", "colour", "hdr", "stretch", "mosaic", "deep field", "hudf", "group", "cluster", "galaxy",
    ];
    if rgb_words.iter().any(|w| has_word(&lower, w)) {
        rec.push("astro-rgb-rendering");
    }
    rec
}

/// Strip YAML frontmatter (`--- ... ---`) from a bundled `SKILL.md`.
pub fn strip_frontmatter(md: &str) -> &str {
    let rest = if let Some(r) = md.strip_prefix("---\n") {
        r
    } else if let Some(r) = md.strip_prefix("---\r\n") {
        r
    } else {
        return md;
    };
    if let Some(end) = rest.find("\n---\n") {
        rest[end + 5..].trim_start_matches(['\r', '\n'])
    } else if let Some(end) = rest.find("\r\n---\r\n") {
        rest[end + 7..].trim_start_matches(['\r', '\n'])
    } else {
        md
    }
}

fn is_cli_subcommand_token(tok: &str) -> bool {
    if tok.starts_with("--") || tok.starts_with("<domain>") {
        return true;
    }
    matches!(
        tok,
        "init"
            | "setup"
            | "skill"
            | "skills"
            | "rgb"
            | "clean"
            | "mcp"
            | "batch"
            | "invoke"
            | "operations"
            | "example"
            | "generate"
            | "worker"
            | "data"
            | "simulate"
            | "telescope"
            | "source"
            | "population"
            | "observe"
            | "image"
            | "psf"
            | "filters"
            | "isochrone"
            | "imf"
            | "spatial"
            | "artifact"
            | "system"
            | "job"
    )
}

/// Adapt copy-pasteable `artpop-rust <subcommand>` CLI examples inside bundled skill
/// markdown to `cli_cmd` (e.g. `uvx artpop-rust`), leaving prose mentions (`artpop-rust`),
/// directory names (`./artpop-rust-simulation`), and already-prefixed `uvx artpop-rust`
/// commands untouched.
pub fn rewrite_skill_cli_commands(body: &str, cli_cmd: &str) -> String {
    if cli_cmd == "artpop-rust" {
        return body.to_string();
    }
    const NEEDLE: &str = "artpop-rust ";
    let mut out = String::with_capacity(body.len() + 256);
    let mut cursor = 0;
    while let Some(rel) = body[cursor..].find(NEEDLE) {
        let pos = cursor + rel;
        let before = &body[..pos];
        let prev_char = before.chars().next_back();
        let prev_ok = prev_char.is_none_or(|c| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_' | '/' | '.'));
        let already_prefixed = before.ends_with("uvx ") || before.ends_with(&format!("{cli_cmd} "));

        let after_start = pos + NEEDLE.len();
        let next_tok_end = body[after_start..]
            .find(|c: char| c.is_whitespace() || matches!(c, '`' | '\'' | '"' | ')' | ']' | ',' | ';'))
            .map_or(body.len(), |i| after_start + i);
        let next_tok = &body[after_start..next_tok_end];

        if prev_ok && !already_prefixed && is_cli_subcommand_token(next_tok) {
            out.push_str(&body[cursor..pos]);
            out.push_str(cli_cmd);
            out.push(' ');
            cursor = after_start;
        } else {
            out.push_str(&body[cursor..after_start]);
            cursor = after_start;
        }
    }
    out.push_str(&body[cursor..]);
    out
}

pub fn shell_quote_arg(s: &str) -> String {
    let is_safe = |c: char| {
        c.is_ascii_alphanumeric()
            || matches!(c, '/' | '.' | '-' | '_' | ':')
            || (cfg!(windows) && matches!(c, '\\' | '~'))
    };
    if !s.is_empty() && s.chars().all(is_safe) {
        s.to_string()
    } else if cfg!(windows) {
        format!("\"{}\"", s.replace('"', "\\\""))
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn resolve_rel(cwd: &Path, p: &Path) -> PathBuf {
    let abs = if p.is_absolute() { p.to_path_buf() } else { cwd.join(p) };
    artpop_service::config::normalize(&abs)
}

fn is_png_path(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("png"))
}

fn is_initialized_workspace(dir: &Path) -> bool {
    dir.join(".agents/skills/simulate-astro-object/SKILL.md").is_file()
}

/// Walk `cwd` and its ancestors for a project-scoped initialized workspace, stopping
/// before `$HOME` (where `~/.agents/skills` holds global skills) and `/`.
fn find_enclosing_workspace(cwd: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let norm_home = home.map(artpop_service::config::normalize);
    let mut cur = Some(artpop_service::config::normalize(cwd));
    while let Some(dir) = cur {
        if dir.parent().is_none() || norm_home.as_ref().is_some_and(|h| *h == dir) {
            break;
        }
        if is_initialized_workspace(&dir) {
            return Some(dir);
        }
        cur = dir.parent().map(Path::to_path_buf);
    }
    None
}

fn mist_fetch_cmd(cli_cmd: &str, system: &str) -> String {
    format!("{cli_cmd} data fetch --set photometric_system={system} --set rotation=0.4 --set 'alpha_enhancements=[0.0,0.4]'")
}

/// Use filter spellings that are also accepted by the corresponding MIST tables.
fn telescope_snippet(obs: Option<&str>) -> Value {
    let (instrument, filters, seconds) = match obs {
        Some("Roman") => ("Roman_WFI", "F062 F106 F184", 1200),
        Some("JWST") => ("JWST_NIRCam", "F090W F200W F444W", 1200),
        Some("HST_ACS_WFC") => ("HST_ACS_WFC", "ACS_WFC_F606W ACS_WFC_F814W", 1200),
        Some("HST_WFC3_UVIS") => ("HST_WFC3_UVIS", "WFC3_UVIS_F438W WFC3_UVIS_F555W WFC3_UVIS_F814W", 1200),
        Some("HST_WFC3_IR") => ("HST_WFC3_IR", "WFC3_IR_F105W WFC3_IR_F125W WFC3_IR_F160W", 1200),
        Some("HSC") => ("Subaru_HSC", "hsc_g hsc_r hsc_i", 900),
        _ => ("Rubin_LSST", "LSST_g LSST_r LSST_i", 900),
    };
    json!({"instrument":instrument, "filters":filters.split_whitespace().collect::<Vec<_>>(), "exposure_s":seconds})
}

fn roman_observatory_hints() -> Value {
    // WFI02 pivot wavelengths in the bundled reference. The example pupil
    // approximates six distinct spike axes, not a calibrated optical model.
    let observation = |band: &str, wavelength_nm: f64, sky: f64| json!({
        "bandpass": band, "exposure_s": 1200, "sky_sb_mag_arcsec2": sky,
        "psf": {
            "kind": "diffraction", "diameter_m": 2.4, "wavelength_nm": wavelength_nm,
            "obscuration": 0.32, "strut_angles_deg": [19, 78, 139, 223, 282, 342],
            "width": 101, "height": 101
        }
    });
    json!({
        "photometric_system": "Roman",
        "pixel_scale_arcsec": 0.11,
        "instrument": {
            "kind": "instrumental",
            "zero_points": { "F062": 26.607, "F106": 26.352, "F184": 25.913 },
            "read_noise_electrons": 5.6
        },
        "observations": [
            observation("F062", 628.03, 22.8),
            observation("F106", 1063.4, 22.5),
            observation("F184", 1841.96, 22.2)
        ]
    })
}

/// Render both the human/agent Markdown simulation brief and its structured JSON representation.
pub fn render_brief(opts: &GenerateOptions) -> (String, Value) {
    let wants_fits = opts.fits || prompt_mentions_fits(&opts.prompt);
    let enclosing_ws = if opts.workspace.is_none() {
        find_enclosing_workspace(&opts.cwd, opts.home.as_deref())
    } else {
        None
    };
    let target_workspace = match &opts.workspace {
        Some(ws) => resolve_rel(&opts.cwd, ws),
        None => enclosing_ws.clone().unwrap_or_else(|| opts.cwd.join("artpop-rust-simulation")),
    };
    let workspace_initialized = is_initialized_workspace(&target_workspace);
    let workspace_display = opts
        .workspace
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| {
            if let Some(ref enc) = enclosing_ws {
                if *enc == opts.cwd {
                    ".".to_string()
                } else {
                    enc.display().to_string()
                }
            } else {
                "./artpop-rust-simulation".to_string()
            }
        });
    let workspace_cmd_arg = shell_quote_arg(&workspace_display);

    let recommended = recommend_skills(&opts.prompt);
    let detected_obs = detect_observatory(&opts.prompt);
    let out_of_scope_hint = detect_out_of_scope(&opts.prompt);
    let scene_checklist = if out_of_scope_hint.is_none() && needs_scene_checklist(&opts.prompt.to_ascii_lowercase()) {
        SCENE_CHECKLIST
    } else {
        &[]
    };
    let telescope = out_of_scope_hint.is_none().then(|| telescope_snippet(detected_obs));
    let observatory_hints = if out_of_scope_hint.is_none() && detected_obs == Some("Roman") {
        Some(roman_observatory_hints())
    } else {
        None
    };
    let preset = default_rgb_preset(&opts.prompt);
    let cmd = &opts.cli_cmd;
    let resolved_output = opts.output.as_ref().map(|p| resolve_rel(&opts.cwd, p));
    let default_action = if resolved_output.is_some() && opts.workspace.is_none() {
        "use_output_path"
    } else if workspace_initialized {
        "use_existing"
    } else {
        "init"
    };
    let default_output_dir = match &resolved_output {
        Some(p) if is_png_path(p) => p.parent().map(Path::to_path_buf).unwrap_or_else(|| opts.cwd.clone()),
        Some(p) => p.clone(),
        None => target_workspace.join("output"),
    };
    let output_dir_for_snippet = match &resolved_output {
        Some(p) if is_png_path(p) => p.parent().map(|d| d.display().to_string()).unwrap_or_else(|| ".".to_string()),
        Some(p) => p.display().to_string(),
        None if workspace_initialized => target_workspace.join("output").display().to_string(),
        None => format!("{workspace_display}/output"),
    };
    let output_filename_for_snippet = match &resolved_output {
        Some(p) if is_png_path(p) => p.file_name().and_then(|s| s.to_str()).unwrap_or("composite.png").to_string(),
        _ => "composite.png".to_string(),
    };
    let mut outputs_snippet = json!({
        "directory": output_dir_for_snippet,
        "retain": [],
        "overwrite": true,
        "rgb": {
            "filename": output_filename_for_snippet,
            "preset": preset,
            "auto_dynamic_range": true,
            "max_size": 1200
        }
    });
    if wants_fits {
        outputs_snippet["export_formats"] = json!(["fits"]);
        outputs_snippet["fits_planes"] = json!(["image"]);
    }

    let obs_sys = detected_obs.unwrap_or("<SYS>");
    let obs_already_installed = detected_obs.is_some_and(|sys| {
        opts.installed_datasets
            .iter()
            .any(|d| d.complete && d.version == "2.5" && d.photometric_system.eq_ignore_ascii_case(sys))
    });

    let mut md = String::with_capacity(24 * 1024);
    md.push_str("# artpop-rust One-Shot Simulation Brief\n\n");
    if out_of_scope_hint.is_some() {
        md.push_str(
            "> **For your coding agent:** **Scope check required before simulating.** This request appears outside `artpop-rust`'s stellar-population scope. \
             Explain concisely what `artpop-rust` models (Section 1 below) and offer the closest physically faithful stellar substitute instead of fabricating a non-stellar object.\n\n",
        );
    } else if opts.is_uvx {
        md.push_str(&format!(
            "> **For your coding agent:** Execute this simulation end-to-end right now in the current session using `{cmd}`. \
             Do **not** run `uv tool install artpop-rust`, do **not** ask the user to restart their agent, and do **not** finish before visually inspecting the rendered PNG.\n\n"
        ));
    } else {
        md.push_str(&format!(
            "> **For your coding agent:** Execute this simulation end-to-end right now in the current session using `{cmd}`. \
             Do **not** reinstall `artpop-rust`, do **not** ask the user to restart their agent, and do **not** finish before visually inspecting the rendered PNG.\n\n"
        ));
    }

    md.push_str("## Target Simulation\n\n");
    if let Some(hint) = out_of_scope_hint {
        md.push_str(&format!("> **Scope check:** {hint}\n\n"));
    }
    md.push_str(&format!("- **Object / scene:** {}\n", opts.prompt));
    if out_of_scope_hint.is_none() {
        if wants_fits {
            md.push_str(
                "- **Deliverables:** A visually inspected, auto-stretched RGB PNG **plus** calibrated FITS science images \
                 (`<band>_image.fits` with `PIXSCALE` and WCS headers — keep `export_formats` and `fits_planes` nested **inside** `outputs`).\n",
            );
        } else {
            md.push_str(
                "- **Deliverable:** A visually inspected, auto-stretched RGB PNG only (omit `export_formats` and set `\"retain\": []` in `simulate.run` so no leftover FITS or artifact clutter is written).\n",
            );
        }
        if let Some(ref resolved_out) = resolved_output {
            if is_png_path(resolved_out) {
                md.push_str(&format!(
                    "- **Output PNG:** `{}` (create parent directories if needed).\n",
                    resolved_out.display()
                ));
            } else {
                md.push_str(&format!(
                    "- **Output directory:** `{}` (save the final PNG — and FITS files if requested — inside this directory).\n",
                    resolved_out.display()
                ));
            }
        } else if workspace_initialized {
            md.push_str(&format!(
                "- **Output directory:** `{}` (default — reusing existing initialized workspace).\n",
                target_workspace.join("output").display()
            ));
        } else {
            md.push_str(&format!(
                "- **Output directory:** `{workspace_display}/output/` (default — created by `{cmd} init {workspace_cmd_arg}`).\n"
            ));
        }
        md.push_str("- **Ready-to-use `outputs` block for `simulate.run`** *(keep `source.geometry.width` and `height` `<= max_size`, e.g. `1000` or `1200`, so `image.rgb` does not 2×2 downscale)*:\n");
        md.push_str("  ```json\n");
        let wrapped_outputs = serde_json::to_string_pretty(&json!({ "outputs": outputs_snippet })).unwrap();
        for line in wrapped_outputs.lines() {
            md.push_str("  ");
            md.push_str(line);
            md.push('\n');
        }
        md.push_str("  ```\n");
        md.push_str(&format!(
            "- **Telescope preset** for `simulate.run` or `simulate.scene`. Start with this block and `execution.seed`. Match the filter names to the source and adjust the example exposure. Omit `instrument`, `observations`, `psf` and the pixel scale to take the defaults. Use `{cmd} telescope list --format text` to inspect bands and calibrations.\n  ```json\n  {}\n  ```\n",
            json!({"telescope":telescope})
        ));
        match detected_obs {
            Some("JWST") => md.push_str("- **JWST** uses a representative WebbPSF model. For a specific exposure, import a matching wavefront and field-position PSF. Mixed channels share the finest output scale.\n"),
            Some("HST_ACS_WFC" | "HST_WFC3_IR" | "HST_WFC3_UVIS") => md.push_str("- **Hubble** uses empirical detector-sampled PSFs. Check detector, focus and sampling for the target exposure.\n"),
            Some("Roman") => md.push_str("- **Roman WFI** uses NASA GSFC kernels on SCA02 by default. Adjust the detector and rotation as needed. For a drizzled coadd, check the final width at the chosen scale.\n"),
            Some("HSC") => md.push_str("- **Seeing** comes from a per-band Moffat model. Set `telescope.seeing_fwhm_arcsec` for the target conditions.\n"),
            _ => md.push_str("- **Rubin** combines Moffat seeing with four diffraction rays. Set `telescope.spike_rotations_deg` for known exposure angles or `diffraction_spikes: false` for seeing alone.\n"),
        }
        if preset == "cluster" {
            md.push_str("- **Stellar light** — Use a MIST population with the cluster mass, age, distance, metallicity and extinction. Resolve the giant branch, keep `source.smooth_light: true` below the magnitude limit and compare integrated flux in the same angular aperture. Check `FIELD_DOMINATES` before changing the display stretch.\n");
        }
        if let Some(ref hints) = observatory_hints {
            md.push_str("- **Offline alternative** — Use this illustrative 6-strut, 12-spoke diffraction pupil at 0.11″/px. It integrates detector pixels at each pivot wavelength and omits field aberrations, detector diffusion and drizzle.\n");
            md.push_str("  ```json\n");
            let roman_snip = serde_json::to_string_pretty(&json!({
                "instrument": hints["instrument"],
                "observations": hints["observations"],
            }))
            .unwrap();
            for line in roman_snip.lines() {
                md.push_str("  ");
                md.push_str(line);
                md.push('\n');
            }
            md.push_str("  ```\n");
        }
    }

    if !scene_checklist.is_empty() {
        md.push_str("\n## Scene realism checklist\n\n");
        for item in scene_checklist {
            md.push_str(&format!("- {item}\n"));
        }
    }

    md.push_str("\n## Runtime Environment (Auto-Detected)\n\n");
    if opts.is_uvx {
        md.push_str(&format!(
            "- **CLI command:** `{cmd}` *(invoked via `uvx` — zero install required; warm cache starts in ~30 ms, and artifacts/MIST grids persist in the directories below. Use `{cmd}` for every command below and in any companion skill.)*\n"
        ));
    } else {
        md.push_str(&format!("- **CLI command:** `{cmd}` *(use this exact command prefix for all CLI calls below.)*\n"));
    }
    md.push_str(&format!("- **Working directory:** `{}`\n", opts.cwd.display()));
    match default_action {
        "use_output_path" => {
            let out_disp = resolved_output.as_ref().unwrap().display();
            if workspace_initialized {
                md.push_str(&format!(
                    "- **Workspace:** **Default:** write directly to `{out_disp}` (existing workspace at `{}` already has all bundled skills & helper scripts — do not re-run `init`).\n",
                    target_workspace.display()
                ));
            } else {
                md.push_str(&format!(
                    "- **Workspace:** **Default:** write directly to `{out_disp}` without running `init` (only run `{cmd} init {workspace_cmd_arg}` if you need bundled helper scripts such as `observatory-roman-wfi/scripts/fetch_roman_kit.py`).\n"
                ));
            }
        }
        "use_existing" => {
            md.push_str(&format!(
                "- **Workspace:** **Default:** reuse initialized workspace at `{}` (all 5 bundled skills & helper scripts are already extracted; do not re-run `init`).\n",
                target_workspace.display()
            ));
        }
        _ => {
            md.push_str(&format!(
                "- **Workspace:** Not yet initialized. **Default:** run `{cmd} init {workspace_cmd_arg}` to create `{workspace_display}/output/` and extract all 5 bundled skills and helper scripts (such as `observatory-roman-wfi/scripts/fetch_roman_kit.py`). Only skip `init` if the user explicitly requested a different output location or asked not to create a workspace subdirectory (and no bundled helper scripts are needed).\n"
            ));
        }
    }
    if let Some(ref dd) = opts.data_dir {
        md.push_str(&format!("- **MIST data directory:** `{}`\n", dd.display()));
    } else {
        md.push_str("- **MIST data directory:** not configured (pass `--data-dir` or set `ARTPOP_DATA_DIR`)\n");
    }
    if opts.installed_datasets.is_empty() {
        if out_of_scope_hint.is_none() {
            md.push_str(&format!(
                "  - **Installed MIST grids:** none yet — fetch MIST v2.5 on demand via `{}` (hero telescopes `LSST`, `Roman`, `HST_ACS_WFC`, `JWST`, `HSC`, `UBVRIplus` pull per-composition `.zst` files from the fast mirror in seconds — pass `--set 'feh_values=[-1.5]'` to fetch only specific `[Fe/H]` points; other systems stream from `mist.science` with live progress on `stderr` — allow a ~3–5 min shell timeout if falling back to upstream).\n",
                mist_fetch_cmd(cmd, obs_sys)
            ));
        } else {
            md.push_str("  - **Installed MIST grids:** none yet.\n");
        }
    } else {
        md.push_str(&format!(
            "  - **Installed MIST grids ({} ready to reuse):**\n",
            opts.installed_datasets.len()
        ));
        for d in &opts.installed_datasets {
            let state = if d.complete { "complete" } else { "partial" };
            md.push_str(&format!(
                "    - `{}` (system: `{}`, v{}, {} files, {})\n",
                d.dataset_id, d.photometric_system, d.version, d.files, state
            ));
        }
    }
    md.push_str(&format!(
        "- **Artifact store:** `{}` *(persists across invocations; prune anytime with `{cmd} clean`)*\n",
        opts.artifact_dir.display()
    ));
    md.push_str(&format!("- **Companion bundled skills** *(read on demand with `{cmd} skill <name>`)*:\n"));
    for s in setup::BUNDLED_SKILLS {
        if s.name == setup::ENTRY_SKILL_NAME {
            continue;
        }
        let tag = if recommended.contains(&s.name) {
            " *(recommended for this request)*"
        } else {
            ""
        };
        md.push_str(&format!("  - `{}`{} — {}\n", s.name, tag, s.description));
    }

    md.push_str("\n## Execution Checklist\n\n");
    if out_of_scope_hint.is_some() {
        md.push_str("1. Explain concisely what `artpop-rust` simulates (Section 1 below) and propose the closest physically faithful stellar scene.\n");
        md.push_str("2. Do not fabricate a non-stellar object; proceed to fetch MIST data and simulate only once an in-scope stellar target is chosen.\n");
    } else {
        match default_action {
            "use_output_path" => {
                let out_disp = resolved_output.as_ref().unwrap().display();
                if workspace_initialized {
                    md.push_str(&format!(
                        "1. **Output target:** Write directly to `{out_disp}` (existing workspace at `{}` already has bundled skills & helper scripts if needed — do not re-run `init`).\n",
                        target_workspace.display()
                    ));
                } else {
                    md.push_str(&format!(
                        "1. **Output target:** Write directly to `{out_disp}` (only run `{cmd} init {workspace_cmd_arg}` if you need bundled helper scripts such as `fetch_roman_kit.py`).\n"
                    ));
                }
            }
            "use_existing" => {
                md.push_str(&format!(
                    "1. **Workspace:** Reuse `{}` and save outputs under `{}` (no need to re-run `init`).\n",
                    target_workspace.display(),
                    target_workspace.join("output").display()
                ));
            }
            _ => {
                md.push_str(&format!(
                    "1. **Workspace (default):** Run `{cmd} init {workspace_cmd_arg}` to create `{workspace_display}/output/` and extract bundled skills/helper scripts (skip only if the user requested a different output location or asked not to create a workspace subdirectory and no helper scripts are needed).\n"
                ));
            }
        }
        md.push_str("2. Verify scope (Section 1 below) and choose the observatory, filters, and framing math (Sections 3–4).\n");
        if obs_already_installed {
            md.push_str(&format!(
                "3. For population synthesis, reuse the already-installed MIST v2.5 `{obs_sys}` grid listed above (no download needed).\n"
            ));
        } else {
            md.push_str(&format!(
                "3. For population synthesis, reuse an already-installed MIST grid listed above if it matches, or fetch MIST v2.5 via `{}` (fast per-composition Zstd mirror for hero telescopes; pass `--set 'feh_values=[...]'` for single-scene speed, or allow a ~3–5 min timeout if falling back to upstream `mist.science`).\n",
                mist_fetch_cmd(cmd, obs_sys)
            ));
        }
        md.push_str(&format!(
            "4. Use `{cmd} simulate run` for a stellar population. For observed magnitudes start with `{cmd} example simulate.scene` (no MIST download). Use `source.catalog` + `source.compose` to combine a field with other sources, then pass that source ID to `simulate.scene`. Preflight independent jobs with `{cmd} batch --validate --input jobs.jsonl` before `{cmd} batch --jobs 8 --input jobs.jsonl`. Check large populations with `system.estimate`.\n"
        ));
        md.push_str("5. Check the returned `diagnostics` **and** visually inspect the PNG with your image viewer tool; refine stretch, framing, or color balance once if needed.\n");
        if wants_fits {
            md.push_str("6. Deliver the final PNG path and calibrated FITS paths with a concise astrophysical summary.\n");
        } else {
            md.push_str("6. Deliver the final PNG path with a concise astrophysical summary.\n");
        }
    }

    md.push_str("\n---\n\n");

    let entry_skill_md = setup::find_bundled_skill(setup::ENTRY_SKILL_NAME)
        .and_then(|s| s.files.iter().find(|f| f.rel_path == "SKILL.md"))
        .map(|f| strip_frontmatter(f.contents))
        .unwrap_or("");
    let mut adapted_skill = rewrite_skill_cli_commands(entry_skill_md, cmd);
    if opts.workspace.is_some() {
        adapted_skill = adapted_skill.replace("init ./artpop-rust-simulation", &format!("init {workspace_cmd_arg}"));
        adapted_skill = adapted_skill.replace("./artpop-rust-simulation", &workspace_display);
    }
    md.push_str(&adapted_skill);
    if !md.ends_with('\n') {
        md.push('\n');
    }

    let payload = json!({
        "command": "generate",
        "prompt": opts.prompt,
        "cli_command": opts.cli_cmd,
        "is_uvx": opts.is_uvx,
        "fits": wants_fits,
        "detected_observatory": detected_obs,
        "out_of_scope_hint": out_of_scope_hint,
        "scene_checklist": scene_checklist,
        "observatory_hints": observatory_hints,
        "telescope_snippet": telescope,
        "output": resolved_output,
        "outputs_snippet": outputs_snippet,
        "workspace": {
            "cwd": opts.cwd,
            "target": target_workspace,
            "initialized": workspace_initialized,
            "default_action": default_action,
            "default_output_dir": default_output_dir,
        },
        "data_dir": opts.data_dir,
        "artifact_dir": opts.artifact_dir,
        "installed_datasets": opts.installed_datasets.iter().map(InstalledDataset::to_json).collect::<Vec<_>>(),
        "recommended_skills": recommended,
        "available_skills": setup::BUNDLED_SKILLS.iter().map(|s| s.name).collect::<Vec<_>>(),
        "instructions": md,
    });

    (md, payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_detection_handles_word_boundaries_and_negations() {
        assert!(prompt_mentions_fits("an ultra-diffuse galaxy like NGC 1052-DF2 — keep the FITS files too"));
        assert!(prompt_mentions_fits("M13 globular cluster (save fits)"));
        assert!(!prompt_mentions_fits("a galaxy that benefits from deep exposure"));
        assert!(!prompt_mentions_fits("an ancient globular cluster, no FITS files"));
        assert!(!prompt_mentions_fits("a dwarf galaxy without fits"));
        assert!(!prompt_mentions_fits("an ancient globular cluster, do not keep FITS"));
        assert!(!prompt_mentions_fits("an ancient globular cluster, don't keep the FITS"));
    }

    #[test]
    fn validate_output_arg_rejects_non_png_image_extensions_but_allows_dirs_and_png() {
        assert!(validate_output_arg(Path::new("out.png")).is_ok());
        assert!(validate_output_arg(Path::new("./renders/M13.PNG")).is_ok());
        assert!(validate_output_arg(Path::new("./renders")).is_ok());
        assert!(validate_output_arg(Path::new("./run-v2.5")).is_ok());
        assert!(validate_output_arg(Path::new("renders/gc.jpg")).is_err());
        assert!(validate_output_arg(Path::new("renders/gc.webp")).is_err());
        assert!(validate_output_arg(Path::new("renders/gc.fits")).is_err());
    }

    #[test]
    fn generated_telescopes_are_valid_presets() {
        for prompt in ["Roman", "JWST", "Hubble", "WFC3/UVIS", "WFC3/IR", "Rubin", "Subaru", "a dwarf galaxy"] {
            let block = telescope_snippet(detect_observatory(prompt));
            serde_json::from_value::<artpop_service::ops::telescope::Preset>(block).unwrap();
        }
        assert_eq!(detect_observatory("HST WFC3/IR"), Some("HST_WFC3_IR"));
    }

    #[test]
    fn detect_observatory_and_out_of_scope_work_reliably() {
        assert_eq!(detect_observatory("an ancient globular cluster observed with the Roman Space Telescope"), Some("Roman"));
        assert_eq!(detect_observatory("a nearby dwarf spheroidal galaxy with Rubin/LSST"), Some("LSST"));
        assert_eq!(detect_observatory("a Hubble Ultra Deep Field"), Some("HST_ACS_WFC"));
        assert_eq!(detect_observatory("a spiral galaxy with JWST NIRCam"), Some("JWST"));
        assert_eq!(detect_observatory("an ancient globular cluster"), None);

        assert!(detect_out_of_scope("Jupiter and its moons").is_some());
        assert!(detect_out_of_scope("the Orion Nebula").is_some());
        assert!(detect_out_of_scope("an ancient globular cluster observed with Roman").is_none());
    }

    #[test]
    fn recommend_skills_matches_roman_and_scene_keywords() {
        let roman_gc = recommend_skills("an ancient globular cluster observed with the Roman Space Telescope");
        assert!(roman_gc.contains(&"observatory-roman-wfi"), "{roman_gc:?}");
        assert!(roman_gc.contains(&"astro-scene-modeling"), "{roman_gc:?}");
        assert!(roman_gc.contains(&"astro-rgb-rendering"), "{roman_gc:?}");

        let lsst_dwarf = recommend_skills("a nearby dwarf spheroidal galaxy with Rubin/LSST");
        assert!(!lsst_dwarf.contains(&"observatory-roman-wfi"), "{lsst_dwarf:?}");
        assert!(lsst_dwarf.contains(&"astro-scene-modeling"), "{lsst_dwarf:?}");
    }

    #[test]
    fn rewrite_skill_cli_commands_adapts_commands_without_touching_prose_or_paths() {
        let sample = concat!(
            "`artpop-rust` simulates populations.\n",
            "Run `artpop-rust telescope list`.\n",
            "  artpop-rust init ./artpop-rust-simulation\n",
            "  artpop-rust data fetch --set photometric_system=Roman --set rotation=0.4\n",
            "Run `artpop-rust skill observatory-roman-wfi` or `uvx artpop-rust clean`.\n",
            "Check `~/.artpop-rust/data` and `artpop-rust <domain> <action> --input req.json`.\n",
        );

        let rewritten = rewrite_skill_cli_commands(sample, "uvx artpop-rust");
        assert!(rewritten.contains("`uvx artpop-rust telescope list`"), "{rewritten}");
        assert!(rewritten.contains("`artpop-rust` simulates populations."), "{rewritten}");
        assert!(rewritten.contains("  uvx artpop-rust init ./artpop-rust-simulation"), "{rewritten}");
        assert!(rewritten.contains("  uvx artpop-rust data fetch --set photometric_system=Roman"), "{rewritten}");
        assert!(rewritten.contains("`uvx artpop-rust skill observatory-roman-wfi`"), "{rewritten}");
        assert!(rewritten.contains("`uvx artpop-rust clean`"), "{rewritten}");
        assert!(!rewritten.contains("uvx uvx artpop-rust"), "{rewritten}");
        assert!(rewritten.contains("`~/.artpop-rust/data`"), "{rewritten}");
        assert!(rewritten.contains("`uvx artpop-rust <domain> <action> --input req.json`"), "{rewritten}");
    }

    #[test]
    fn rgb_preset_distinguishes_stellar_systems_from_galaxy_fields() {
        for prompt in ["Coma Cluster", "a cluster of galaxies", "Abell 2744", "an elliptical galaxy with a globular cluster halo", "Perseus cluster", "a rich galaxy cluster"] {
            assert_eq!(default_rgb_preset(prompt), "galaxy", "{prompt}");
        }
        for prompt in ["globular cluster", "Double Cluster", "M13", "open cluster in the Milky Way", "a star cluster in a dwarf galaxy"] {
            assert_eq!(default_rgb_preset(prompt), "cluster", "{prompt}");
        }
    }

    #[test]
    fn render_brief_for_uvx_quotes_spaces_and_includes_roman_psf_and_v25_defaults() {
        let opts = GenerateOptions {
            prompt: "an ancient globular cluster observed with the Roman Space Telescope".into(),
            output: None,
            fits: true,
            workspace: Some(PathBuf::from("./QA workspace")),
            cwd: PathBuf::from("/tmp/nonexistent-artpop-cwd"),
            home: None,
            cli_cmd: "uvx artpop-rust".into(),
            is_uvx: true,
            data_dir: Some(PathBuf::from("/tmp/custom-artpop/data")),
            artifact_dir: PathBuf::from("/tmp/custom-artpop/artifacts"),
            installed_datasets: vec![InstalledDataset {
                dataset_id: "mist-v2.5-Roman".into(),
                version: "2.5".into(),
                photometric_system: "Roman".into(),
                files: 30,
                complete: true,
            }],
        };
        let (md, val) = render_brief(&opts);
        assert!(md.contains("an ancient globular cluster observed with the Roman Space Telescope"), "{md}");
        assert!(md.contains("Do **not** run `uv tool install artpop-rust`"), "{md}");
        assert!(md.contains("mist-v2.5-Roman"), "{md}");
        let expected_quoted = shell_quote_arg("./QA workspace");
        assert!(md.contains(&format!("uvx artpop-rust init {expected_quoted}")), "{md}");
        assert!(!md.contains("init ./artpop-rust-simulation"), "custom workspace must replace default path in playbook");
        assert!(!md.contains("persist in `~/.artpop-rust`"), "must not hardcode ~/.artpop-rust in uvx blurb");
        assert!(md.contains("\"export_formats\""), "FITS snippet should appear nested in outputs");
        assert!(md.contains("\"zero_points\""), "Roman brief should include ready-to-use instrumental JSON");
        assert!(md.contains("12-spoke") && md.contains("batch --validate"));
        assert!(!md.contains("\"spider_vanes\""));
        let mut wavelength = 0.0;
        for obs in val["observatory_hints"]["observations"].as_array().unwrap() {
            let psf = &obs["psf"];
            assert_eq!(psf["kind"], "diffraction");
            assert_eq!(psf["strut_angles_deg"].as_array().unwrap().len(), 6);
            let nm = psf["wavelength_nm"].as_f64().unwrap();
            assert!(nm > wavelength);
            wavelength = nm;
            serde_json::from_value::<artpop_service::ops::psf::PsfSpec>(psf.clone()).unwrap();
        }
        assert!(!md.contains("name: simulate-astro-object"), "YAML frontmatter should be stripped");
        assert!(!md.contains("uvx uvx artpop-rust"), "must never double-prefix uvx");
        assert_eq!(val["is_uvx"], true);
        assert_eq!(val["cli_command"], "uvx artpop-rust");
        assert_eq!(val["fits"], true);
        assert_eq!(val["detected_observatory"], "Roman");
        assert!(val["observatory_hints"]["observations"].is_array());
        assert_eq!(val["workspace"]["default_action"], "init");
        assert_eq!(val["outputs_snippet"]["export_formats"], json!(["fits"]));
        assert_eq!(val["outputs_snippet"]["rgb"]["preset"], "cluster");
        assert_eq!(val["scene_checklist"], json!([]));
        assert!(!md.contains("## Scene realism checklist"));
    }

    #[test]
    fn deep_and_extragalactic_briefs_list_which_inputs_to_supply() {
        let mut opts = GenerateOptions {
            prompt: String::new(),
            output: None,
            fits: false,
            workspace: None,
            cwd: PathBuf::from("/tmp/nonexistent-artpop-cwd"),
            home: None,
            cli_cmd: "artpop-rust".into(),
            is_uvx: false,
            data_dir: None,
            artifact_dir: PathBuf::from("/tmp/custom-artpop/artifacts"),
            installed_datasets: vec![],
        };
        for prompt in ["Coma Cluster with Roman", "a JWST deep field", "high-z dropouts", "a dwarf galaxy"] {
            opts.prompt = prompt.into();
            let (md, val) = render_brief(&opts);
            assert!(md.contains("## Scene realism checklist"));
            assert!(recommend_skills(prompt).contains(&"astro-scene-modeling"));
            assert_eq!(val["scene_checklist"], json!(SCENE_CHECKLIST));
            for item in ["number counts", "angular diameter distance", "PSF_EDGE_VISIBLE", "ultra-diffuse", "foreground stars"] {
                assert!(md.contains(item), "{prompt} missing {item}");
            }
        }
    }

    #[test]
    fn out_of_scope_brief_does_not_emit_execute_now_or_placeholder_sys_fetch() {
        let opts = GenerateOptions {
            prompt: "Jupiter and its moons".into(),
            output: None,
            fits: false,
            workspace: None,
            cwd: PathBuf::from("/tmp/nonexistent-artpop-cwd"),
            home: None,
            cli_cmd: "uvx artpop-rust".into(),
            is_uvx: true,
            data_dir: Some(PathBuf::from("/tmp/custom-artpop/data")),
            artifact_dir: PathBuf::from("/tmp/custom-artpop/artifacts"),
            installed_datasets: vec![],
        };
        let (md, val) = render_brief(&opts);
        assert!(val["out_of_scope_hint"].is_string());
        assert!(md.contains("Scope check required before simulating"), "{md}");
        assert!(!md.contains("Execute this simulation end-to-end right now"), "{md}");
        assert!(!md.contains("photometric_system=<SYS>"), "{md}");
    }
}
