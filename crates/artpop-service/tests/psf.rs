//! Offline PSF generation through the same service API used by the CLI and MCP.

mod common;

use common::{Env, id};
use serde_json::{Value, json};

fn warned(env: &Value, code: &str) -> bool {
    env["warnings"].as_array().unwrap().iter().any(|w| w["code"] == code)
}

fn point_source(e: &Env) -> String {
    let src = e.ok(
        "source.build",
        json!({
            "inline_stars": {"magnitude_system": "AB", "stars": [{"x_pixel": 32, "y_pixel": 32, "apparent_magnitudes": {"LSST_i": 20.0}}]},
            "geometry": {"width": 65, "height": 65, "pixel_scale_arcsec": 0.11}
        }),
    );
    id(&src, "source_artifact_id")
}

#[test]
fn diffraction_inline_inherits_detector_scale_and_matches_build() {
    let e = Env::new("psf-inline");
    let mut spec = json!({
        "kind": "diffraction", "diameter_m": 2.4, "filter": "LSST_i", "obscuration": 0.31,
        "strut_angles_deg": [12, 54, 148], "strut_width_fraction": 0.015, "jitter_sigma_arcsec": 0.01,
        "pixel_scale_arcsec": 0.11
    });
    let psf = e.ok("psf.build", spec.clone());
    let filter = e.ok("filters.list", json!({"filter":"LSST_i"}));
    let expected = filter["result"]["filter"]["lam_eff_angstrom"].as_f64().unwrap() / 10.0;
    assert_eq!(psf["result"]["profile"]["wavelength_nm"], expected);
    assert_eq!(psf["result"]["mode"], "integrate");
    assert!((psf["result"]["sum"].as_f64().unwrap() - 1.0).abs() < 1e-12);
    spec.as_object_mut().unwrap().remove("pixel_scale_arcsec");
    let source = point_source(&e);
    let obs = e.ok("observe.ideal", json!({"source":source, "bandpass":"LSST_i", "psf":spec}));
    let manifest = e.ok("artifact.inspect", json!({"artifact_id":id(&obs, "observation_artifact_id")}));
    let conv = &manifest["result"]["manifest"]["metadata"]["convolution"];
    // Artifact identities include the creating operation. Compare pixel hashes.
    let inspect = |id: &Value| e.ok("artifact.inspect", json!({"artifact_id":id}))["result"]["manifest"].clone();
    let direct = inspect(&psf["result"]["psf_artifact_id"]);
    let inline = inspect(&conv["psf_artifact_id"]);
    assert_eq!(direct["metadata"], inline["metadata"]);
    assert!(direct["members"][0]["sha256"].is_string());
    assert_eq!(direct["members"][0]["sha256"], inline["members"][0]["sha256"]);
    assert_eq!(conv["psf"]["origin"], json!([20, 20]));
    assert_eq!(conv["psf"]["pixel_scale_arcsec"], 0.11);
    let input = obs["result"]["histogram"]["deposited_signal"].as_f64().unwrap();
    assert!((obs["result"]["image_sum"].as_f64().unwrap() / input - 1.0).abs() < 1e-10);
    spec["obscuration"] = json!(1.0);
    assert_eq!(e.err("observe.ideal", json!({"source":source, "bandpass":"LSST_i", "psf":spec}))["path"], "/psf/obscuration");
}

#[test]
fn diffraction_schema_and_validation() {
    let e = Env::new("psf-validation");
    let schema = artpop_service::registry::all().iter().find(|d| d.id == "psf.build").unwrap().input_schema();
    assert!(schema["properties"]["diameter_m"].is_object(), "{schema}");
    assert!(schema["properties"]["fwhm"].is_object());
    for v in schema["oneOf"].as_array().unwrap() {
        assert!(v["properties"]["schema_version"].is_object());
        assert!(v["properties"]["execution"].is_object());
    }
    let spec = json!({"kind":"diffraction", "diameter_m":2.4, "pixel_scale_arcsec":0.11, "wavelength_nm":900.0});
    for (name, value, expected) in [
        ("pixel_scale_arcsec", Value::Null, "/pixel_scale_arcsec"),
        ("wavelength_nm", Value::Null, "/wavelength_nm"),
        ("filter", json!("LSST_i"), "/wavelength_nm"),
        ("diameter_m", json!(-1), "/diameter_m"),
        ("obscuration", json!(1.2), "/obscuration"),
        ("strut_width_fraction", json!(-0.01), "/strut_width_fraction"),
        ("height", json!(20), "/height"),
    ] {
        let mut req = spec.clone();
        req[name] = value;
        assert_eq!(e.err("psf.build", req)["path"], expected);
    }
    let mut bad = spec.clone();
    bad["mode"] = json!("center");
    assert_eq!(e.err("psf.build", bad)["code"], "INVALID_PARAMETER");
    let mut bad = spec.clone();
    bad["execution"] = json!({"max_memory_bytes":4096});
    assert_eq!(e.err("psf.build", bad)["code"], "RESOURCE_LIMIT");
    let mut tiny = spec;
    tiny["width"] = json!(3);
    tiny["height"] = json!(3);
    assert!(warned(&e.ok("psf.build", tiny), "PSF_TRUNCATED"));
}

#[test]
fn undersampled_legacy_profiles_keep_center_and_recommend_integration() {
    let e = Env::new("psf-undersampled");
    for kind in ["gaussian", "moffat"] {
        let mut spec = json!({"kind":kind, "fwhm":{"value":1.18,"unit":"pixel"}, "width":11, "height":11});
        let implicit = e.ok("psf.build", spec.clone());
        assert!(warned(&implicit, "PSF_UNDERSAMPLED"));
        spec["mode"] = json!("center");
        let explicit = e.ok("psf.build", spec.clone());
        assert_eq!(explicit["result"], implicit["result"]);
        spec["mode"] = json!("integrate");
        let integrated = e.ok("psf.build", spec);
        assert!(!warned(&integrated, "PSF_UNDERSAMPLED"));
        assert!(integrated["result"]["peak"].as_f64().unwrap() < implicit["result"]["peak"].as_f64().unwrap());
    }
    let obs = e.ok(
        "observe.ideal",
        json!({
            "source":point_source(&e), "bandpass":"LSST_i", "psf":{"kind":"gaussian","fwhm":{"value":0.11,"unit":"arcsec"}}
        }),
    );
    assert!(warned(&obs, "PSF_UNDERSAMPLED"));
    let mismatched = e.ok(
        "observe.ideal",
        json!({
            "source":point_source(&e), "bandpass":"LSST_i",
            "psf":{"kind":"gaussian","fwhm":{"value":0.8,"unit":"arcsec"},"pixel_scale_arcsec":0.2}
        }),
    );
    assert!(warned(&mismatched, "PSF_PIXEL_SCALE_MISMATCH"));
}

#[test]
fn preflight_checks_pupil_and_fft_bounds_without_writing_artifacts() {
    let e = Env::new("check-pupil");
    let mut psf = json!({"kind":"diffraction","diameter_m":2.4,"pixel_scale_arcsec":0.2});
    let request = |v: &serde_json::Value| json!({"operation":"psf.build","request":v});
    assert_eq!(e.err("system.validate", request(&psf))["path"], "/request/wavelength_nm");
    psf["filter"] = json!("F062");
    let result = e.ok("system.validate", request(&psf));
    assert!(result["artifacts"].as_array().unwrap().is_empty());
    let scene = json!({"catalog":{"geometry":{"width":16,"height":16,"pixel_scale_arcsec":0.2},
        "sources":[{"type":"point_source","x_pixel":1,"y_pixel":2,"apparent_magnitudes":{"F062":22}}]},"observations":[{"bandpass":"F062",
        "psf":{"kind":"diffraction","diameter_m":2.4,"filter":"F062","width":4001}}],"render":{"kind":"ideal"}});
    let err = e.err("system.validate", json!({"operation":"simulate","request":scene}));
    assert_eq!(err["path"], "/request/observations/0/psf/width");
}

#[test]
fn transform_extends_after_bin_and_crop_and_records_fit() {
    let e = Env::new("psf-extend");
    let values: Vec<Vec<f64>> = (0..99)
        .map(|y| {
            (0..99)
                .map(|x| {
                    let r = (x as f64 - 49.).hypot(y as f64 - 49.);
                    (1.0 + r * r / 16.).powf(-1.5)
                })
                .collect()
        })
        .collect();
    let psf = id(&e.ok("psf.import", json!({"values_yx":values})), "psf_artifact_id");
    let mut request = json!({"psf":psf,"bin_factor":3,"crop_size":[31,31]});
    let native = e.ok("psf.transform", request.clone());
    assert_eq!(native["result"]["width"], 31);
    assert!(native["result"].get("extension").is_none());
    assert!(!warned(&native, "PSF_WINGS_MODELED"));

    request["extend"] = json!({"size":129});
    let preflight = |v: &Value| json!({"operation":"psf.transform","request":v});
    let check = e.ok("system.validate", preflight(&request));
    assert_eq!(check["artifacts"], json!([]));
    assert_eq!(check["result"]["resolved_request"]["extend"]["halo_slope"], 3.0);
    let extended = e.ok("psf.transform", request.clone());
    assert!(warned(&extended, "PSF_WINGS_MODELED"));
    let result = &extended["result"];
    assert_eq!(result["width"], 129);
    assert_eq!(result["height"], 129);
    let info = &result["extension"];
    assert_eq!(info["spike_angles_deg"], json!([]));
    assert_eq!(info["fit_radii_pixels"], json!([9, 14]));
    assert!(info["outside_input_fraction"].as_f64().unwrap() > 0.);
    let fwhm = |v: &Value| v["result"]["measured_fwhm_pixels"].as_f64().unwrap();
    assert!((fwhm(&native) - fwhm(&extended)).abs() < 1e-6);
    let manifest = e.ok("artifact.inspect", json!({"artifact_id":id(&extended,"psf_artifact_id")}));
    let meta = &manifest["result"]["manifest"]["metadata"];
    assert_eq!(&meta["extension"], info);
    assert_eq!(meta["origin"], json!([64, 64]));
    assert_eq!(meta["source_psf_artifact_id"], psf);
    assert_eq!(meta["normalized"], true);

    for (field, invalid, path) in [
        ("extend", json!({"size":128}), "/extend/size"),
        ("extend", json!({"size":129,"spike_slope":-1}), "/extend/spike_slope"),
        ("extend", json!({"size":129,"spike_angles_deg":[360]}), "/extend/spike_angles_deg"),
        ("bin_factor", json!(0), "/bin_factor"),
        ("blur_sigma_pixels", json!(1e200), "/blur_sigma_pixels"),
        ("target_fwhm_pixels", json!(1e200), "/target_fwhm_pixels"),
        ("crop_size", json!([31, 35]), "/crop_size"),
        ("execution", json!({"max_memory_bytes":4096}), "/extend/size"),
    ] {
        let mut req = request.clone();
        req[field] = invalid;
        assert_eq!(e.err("system.validate", preflight(&req))["path"], format!("/request{path}"));
        assert_eq!(e.err("psf.transform", req)["path"], path);
    }
}

#[test]
fn analytic_work_and_spider_options_are_checked_before_rendering() {
    let e = Env::new("analytic-limits");
    for (key, value, expected) in [
        ("factor", json!(usize::MAX), "/factor"),
        ("spider_vanes", json!(1), "/spider_vanes"),
        ("spider_fraction", json!(0.1), "/spider_fraction"),
        ("pixel_scale_arcsec", json!(-1.), "/pixel_scale_arcsec"),
        ("execution", json!({"max_memory_bytes":14000}), "/width"),
    ] {
        let mut req = json!({"kind":"gaussian","fwhm":{"value":2.0,"unit":"pixel"},"mode":"oversample"});
        req[key] = value;
        let err = e.err("system.validate", json!({"operation":"psf.build","request":req}));
        assert_eq!(err["path"], format!("/request{expected}"));
        assert_eq!(e.err("psf.build", req)["path"], expected);
    }
}

#[test]
fn unresolved_transform_width_is_unavailable_and_subnormal_blur_is_a_noop() {
    let e = Env::new("unresolved-kernel");
    let point = e.ok("psf.build", json!({"kind":"gaussian","fwhm":{"value":0.1,"unit":"pixel"}}));
    let result = e.ok(
        "psf.transform",
        json!({
            "psf":id(&point,"psf_artifact_id"),"blur_sigma_pixels":1e-200
        }),
    );
    assert_eq!(result["result"]["prenormalization_sum"], 1.);
    assert!(result["result"]["measured_fwhm_pixels"].is_null());
    assert!(warned(&result, "PSF_UNDERSAMPLED"));
}
