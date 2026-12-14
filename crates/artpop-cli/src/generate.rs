//! One-shot agent simulation brief generator (`artpop-rust generate '<description>'`).
//!
//! Discover the installed interface at the point of use. The agent chooses the model.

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
        "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "svg" | "pdf" | "fits" | "fit" | "fts" | "json" | "txt" | "md" | "csv"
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
    let tokens: Vec<String> = cleaned.split(|c: char| !c.is_ascii_alphanumeric()).filter(|t| !t.is_empty()).map(|t| t.to_ascii_lowercase()).collect();
    for (idx, tok) in tokens.iter().enumerate() {
        if tok == "fits" && !tokens.get(idx + 1).is_some_and(|w| matches!(w.as_str(), "on" | "in" | "into" | "within" | "the" | "my")) {
            let window: Vec<&str> = tokens[idx.saturating_sub(3)..idx].iter().map(String::as_str).filter(|t| !matches!(*t, "the" | "any" | "a")).collect();
            let prev = window.last().copied();
            let prev2 = window.len().checked_sub(2).map(|i| window[i]);
            let negated = (matches!(prev, Some("or" | "and" | "nor")) && window.iter().any(|t| matches!(*t, "no" | "without" | "neither" | "omit")))
                || matches!(prev, Some("no" | "without" | "skip" | "omit" | "not"))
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
    let solar_system =
        ["jupiter", "saturn", "mars", "venus", "mercury", "neptune", "uranus", "pluto", "exoplanet", "solar system", "comet", "asteroid", "lunar"];
    if solar_system.iter().any(|w| has_word(&lower, w)) {
        return Some(
            "Solar System objects and planets are out of scope for artpop-rust (which simulates stellar populations). Explain this concisely and offer the closest stellar scene instead (e.g. a rich Milky Way starfield or open cluster).",
        );
    }
    let gas_or_bh =
        ["black hole", "accretion disk", "emission nebula", "planetary nebula", "orion nebula", "carina nebula", "pillars of creation", "supernova remnant"];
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
    let galaxy_words = [
        "galaxy cluster",
        "cluster of galaxies",
        "galaxy group",
        "group of galaxies",
        "galaxy clusters",
        "galaxies",
        "abell",
        "coma cluster",
        "virgo cluster",
        "perseus cluster",
        "fornax cluster",
        "bullet cluster",
        "galaxy with",
        "galaxy and",
        "globular cluster system",
        "globular cluster halo",
    ];
    let stellar_words = [
        "globular",
        "open cluster",
        "star cluster",
        "stellar cluster",
        "young cluster",
        "double cluster",
        "nuclear cluster",
        "m13",
        "47 tuc",
        "omega cen",
        "persei",
        "pleiades",
        "r136",
    ];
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
        "deep field",
        "deep-field",
        "deep survey",
        "survey field",
        "hudf",
        "extragalactic",
        "high redshift",
        "high-redshift",
        "high-z",
        "galaxy",
        "galaxies",
        "udg",
        "udgs",
        "dwarf spheroidal",
        "abell",
        "coma cluster",
        "virgo cluster",
        "perseus cluster",
        "fornax cluster",
        "bullet cluster",
        "m31",
        "andromeda",
        "m51",
        "m83",
        "m87",
        "m101",
        "df2",
    ]
    .iter()
    .any(|word| has_word(lower, word))
}

/// Recommend companion bundled skills relevant to the user's description.
pub fn recommend_skills(prompt: &str) -> Vec<&'static str> {
    let lower = prompt.to_ascii_lowercase();
    let mut rec = Vec::new();
    if detect_observatory(prompt) == Some("Roman") {
        rec.push("observatory-roman-wfi");
    }
    let scene_words = [
        "globular",
        "cluster",
        "m13",
        "47 tuc",
        "omega cen",
        "double cluster",
        "persei",
        "pleiades",
        "spiral",
        "whirlpool",
        "m51",
        "m83",
        "m101",
        "edge-on",
        "disk",
        "elliptical",
        "m87",
        "dwarf",
        "udg",
        "ultra-diffuse",
        "df2",
        "deep field",
        "hudf",
        "abell",
        "galaxies",
        "markarian",
        "virgo",
        "group",
        "interacting",
        "starfield",
        "halo",
        "bulge",
    ];
    if needs_scene_checklist(&lower) || scene_words.iter().any(|w| has_word(&lower, w)) {
        rec.push("astro-scene-modeling");
    }
    let rgb_words = ["rgb", "color", "colour", "hdr", "stretch", "mosaic", "deep field", "hudf", "group", "cluster", "galaxy"];
    if rgb_words.iter().any(|w| has_word(&lower, w)) {
        rec.push("astro-rgb-rendering");
    }
    rec
}

pub fn shell_quote_arg(s: &str) -> String {
    let is_safe = |c: char| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_' | ':') || (cfg!(windows) && matches!(c, '\\' | '~'));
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
    crate::setup::BUNDLED_SKILLS.iter().all(|skill| crate::setup::skill_dir_matches(&dir.join(".agents/skills").join(skill.name), skill))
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

/// Render both the human/agent Markdown simulation brief and its structured JSON representation.
pub fn render_brief(opts: &GenerateOptions) -> (String, Value) {
    let wants_fits = opts.fits || prompt_mentions_fits(&opts.prompt);
    let enclosing_ws = if opts.workspace.is_none() { find_enclosing_workspace(&opts.cwd, opts.home.as_deref()) } else { None };
    let target_workspace = match &opts.workspace {
        Some(ws) => resolve_rel(&opts.cwd, ws),
        None => enclosing_ws.clone().unwrap_or_else(|| opts.cwd.join("artpop-rust-simulation")),
    };
    let workspace_initialized = is_initialized_workspace(&target_workspace);
    let workspace_display = opts.workspace.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| {
        if let Some(ref enc) = enclosing_ws {
            if *enc == opts.cwd { ".".to_string() } else { enc.display().to_string() }
        } else {
            "./artpop-rust-simulation".to_string()
        }
    });
    let workspace_cmd_arg = shell_quote_arg(&workspace_display);

    let recommended = recommend_skills(&opts.prompt);
    let detected_obs = detect_observatory(&opts.prompt);
    let out_of_scope_hint = detect_out_of_scope(&opts.prompt);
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
        "overwrite": false,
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

    let discovery = format!("{cmd} simulate --help");
    let md = if let Some(hint) = out_of_scope_hint {
        hint.to_owned()
    } else {
        let workspace = match default_action {
            "init" if target_workspace.exists() => format!("Inspect {workspace_cmd_arg} for older skills or local changes. Use a fresh directory if needed."),
            "init" => format!("For a new workspace, check `{cmd} init --help` before `{cmd} init {workspace_cmd_arg}`."),
            "use_existing" => format!("Reuse the installed skills in {workspace_cmd_arg}."),
            _ => "Use the requested output location.".into(),
        };
        let mut text = format!(
            "# ArtPop simulation\n\n{}\n\n{workspace}\n\nRun `{discovery}` and follow the action help for the appropriate input. Use observed photometry for catalogs or stellar evolution for physical populations. Check the live example and schema. Use the same executable throughout.\n\n",
            opts.prompt
        );
        if detected_obs.is_some() {
            text.push_str(&format!(
                "Inspect `{cmd} telescope --help` and look up the requested bands and detector. Keep manual optics separate from telescope presets.\n\n"
            ));
        }
        text.push_str(&format!(
            "Use `{cmd} system --help` to find validation and cost checks. Check required data before fetching. Render with a fixed seed, examine warnings, flux and clipping, and inspect the PNG. Preserve the request and report assumptions.\n\nSuggested outputs\n\n```json\n{outputs_snippet}\n```\n"
        ));
        if !recommended.is_empty() {
            text.push_str(&format!("\nFor details, use `{cmd} skill --help` and load only the relevant guidance from {}.\n", recommended.join(", ")));
        }
        text
    };
    let payload = json!({
        "command": "generate",
        "prompt": opts.prompt,
        "cli_command": opts.cli_cmd,
        "is_uvx": opts.is_uvx,
        "fits": wants_fits,
        "detected_observatory": detected_obs,
        "out_of_scope_hint": out_of_scope_hint,
        "discovery_command": out_of_scope_hint.is_none().then_some(discovery),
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
    fn rgb_preset_distinguishes_stellar_systems_from_galaxy_fields() {
        for prompt in [
            "Coma Cluster",
            "a cluster of galaxies",
            "Abell 2744",
            "an elliptical galaxy with a globular cluster halo",
            "Perseus cluster",
            "a rich galaxy cluster",
        ] {
            assert_eq!(default_rgb_preset(prompt), "galaxy", "{prompt}");
        }
        for prompt in ["globular cluster", "Double Cluster", "M13", "open cluster in the Milky Way", "a star cluster in a dwarf galaxy"] {
            assert_eq!(default_rgb_preset(prompt), "cluster", "{prompt}");
        }
    }

    #[test]
    fn brief_uses_installed_discovery_and_keeps_json_structured() {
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
        assert!(md.contains("uvx artpop-rust simulate --help"));
        assert!(md.contains("uvx artpop-rust init --help"));
        assert!(md.split_whitespace().count() < 250);
        assert!(val.get("instructions").is_none());
        assert_eq!(val["outputs_snippet"]["overwrite"], false);
        assert!(val["fits"].as_bool().unwrap());
        assert!(!prompt_mentions_fits("a cluster that fits on a poster"));
        assert!(!prompt_mentions_fits("a galaxy with no MIST or FITS"));
        let (md, brief) = render_brief(&GenerateOptions { prompt: "Jupiter".into(), ..opts });
        assert!(brief["discovery_command"].is_null());
        assert!(!md.contains("simulate --help"));
    }
}
