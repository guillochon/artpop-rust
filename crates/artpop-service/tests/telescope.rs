//! The default suite runs offline. The two small compressed fixtures are unmodified release
//! assets from johnnygreco/artpop-rust-mist-data. Credit NASA/STScI (ACS WFC2,
//! Anderson & King 2006, Anderson 2022) and NASA Roman technical information.
//! See data/{psf,filters}-index.json for attribution, provenance and checksums.
mod common;

use common::{Env, id};
use serde_json::{Value, json};
use std::io::Read;

fn cache(e: &Env, file: &str, compressed: &[u8]) {
    let dest = e.dir.join("data/references").join(file);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let mut bytes = Vec::new();
    ruzstd::decoding::StreamingDecoder::new(compressed).unwrap().read_to_end(&mut bytes).unwrap();
    std::fs::write(dest, bytes).unwrap();
}

#[test]
fn indexes_resolve_offline_and_preflight_checks_every_reference() {
    let e = Env::new("telescope-index");
    let all = e.ok("telescope.list", json!({}));
    let bands = all["result"]["bands"].as_array().unwrap();
    assert_eq!(bands.len(), 65);
    assert_eq!(bands.iter().filter(|b| b["optical_grid"] == true).count(), 34);
    assert_eq!(bands.iter().filter(|b| b["psf_kind"] == "empirical").count(), 13);
    assert_eq!(bands.iter().filter(|b| b["psf_kind"] == "moffat").count(), 11);
    for b in bands {
        let spec = json!({"kind":"reference","instrument":b["instrument"],"filter":b["filter"],"detector":b["detector"]});
        let validate = json!({"operation":"psf.build","request":spec});
        if b["psf_kind"].is_null() {
            assert_eq!(e.err("system.validate", validate)["path"], "/request/filter");
        } else {
            e.ok("system.validate", validate);
        }
    }
    for (req, path) in [
        (json!({"instrument":"Roman_WFI","filters":["R062","Roman_F062"]}), "/request/filters/1"),
        (json!({"instrument":"Roman_WFI","filters":["NIRCAM_F062"]}), "/request/filters/0"),
        (json!({"instrument":"JWST_NIRCam","detector":"A5","filters":["F090W"]}), "/request/detector"),
        (json!({"instrument":"HST_ACS_WFC","filters":["F435W"]}), "/request/filters/0"),
        (json!({"instrument":"Subaru_HSC","filters":["i"],"curves":false}), "/request/curves"),
    ] {
        assert_eq!(e.err("system.validate", json!({"operation":"telescope.fetch","request":req}))["path"], path);
    }
    assert!(!e.dir.join("data/references").exists());
}

#[test]
fn cached_epsf_retains_detector_response_and_checks_hash_on_every_read() {
    let e = Env::new("telescope-acs");
    let req = json!({"kind":"reference","instrument":"HST_ACS_WFC","filter":"ACS_WFC_F606W"});
    assert_eq!(e.err("psf.build", req.clone())["code"], "NETWORK_ERROR");
    let path = "psf-v1-r1/HST_ACS_WFC-WFC2-F606W-native.f64";
    cache(&e, path, include_bytes!("../../../fixtures/HST_ACS_WFC-WFC2-F606W-native.f64.zst"));
    let info = e.ok("psf.build", req.clone());
    let psf = &info["result"];
    assert_eq!(psf["model"]["kind"], "empirical");
    assert_eq!(psf["detector"], "WFC2");
    assert_eq!(psf["width"], 25);
    let dest = e.dir.join("data/references").join(path);
    let mut bytes = std::fs::read(&dest).unwrap();
    let center = f64::from_le_bytes(bytes[312 * 8..313 * 8].try_into().unwrap());
    assert!((psf["peak"].as_f64().unwrap() - center).abs() < 1e-12);
    let mut rotated = req.clone();
    rotated["rotation_deg"] = json!(35);
    rotated["variant"] = json!("extended");
    let ext = e.ok("psf.build", rotated);
    assert_eq!(ext["result"]["extension"]["spike_angles_deg"], json!([]));
    assert!(ext["result"]["width"].as_u64().unwrap() > 255);
    assert!((ext["result"]["sum"].as_f64().unwrap() - 1.).abs() < 1e-11);
    let mut fine = req.clone();
    fine["variant"] = json!("extended");
    fine["pixel_scale_arcsec"] = json!(0.01);
    let upsampled = e.ok("psf.build", fine);
    assert_eq!(upsampled["result"]["extension"]["spike_angles_deg"], json!([]));
    assert!((upsampled["result"]["sum"].as_f64().unwrap() - 1.).abs() < 1e-11);
    let mut larger = req.clone();
    larger["variant"] = json!("extended");
    larger["extended_size_pixels"] = json!(511);
    larger["blur_sigma_pixels"] = json!(0.5);
    let wings = e.ok("psf.build", larger);
    assert_eq!(wings["result"]["width"], 511);
    assert_eq!(wings["result"]["extended_size_pixels"], 511);
    assert!((wings["result"]["sum"].as_f64().unwrap() - 1.).abs() < 1e-11);
    let fetched = e.ok("telescope.fetch", json!({"instrument":"HST_ACS_WFC","filters":["F606W"],"curves":false,"psfs":"both"}));
    assert_eq!(fetched["result"]["files"].as_array().unwrap().len(), 1);
    bytes[0] ^= 1;
    std::fs::write(&dest, &bytes).unwrap();
    assert_eq!(e.err("psf.build", req)["code"], "DATA_CORRUPT");
}

#[test]
fn pinned_effective_area_recovers_preset_count_scale() {
    let e = Env::new("telescope-filter");
    cache(&e, "filters-v1-r1/Roman_WFI-SCA02-F062.csv", include_bytes!("../../../fixtures/Roman_WFI-SCA02-F062.csv.zst"));
    let fetched = e.ok("telescope.fetch", json!({"instrument":"Roman_WFI","filters":["R062"],"psfs":"none"}));
    let integrated = fetched["result"]["filters"][0]["ab_zero_point"].as_f64().unwrap();
    let list = e.ok("telescope.list", json!({"instrument":"Roman_WFI"}));
    let b = list["result"]["bands"].as_array().unwrap().iter().find(|b| b["filter"] == "F062" && b["detector"] == "SCA02").unwrap();
    assert!((integrated - b["zero_point_ab"].as_f64().unwrap()).abs() < 1e-5);
    assert!(fetched["result"]["catalog_artifact_id"].is_string());
}

fn ground() -> Value {
    // Include the full 60 arcsec Rubin diffraction stamp in the flux calibration test.
    json!({"catalog":{"geometry":{"width":321,"height":321},"sources":[{"type":"point_source","x_pixel":160,"y_pixel":160,"apparent_magnitudes":{"LSST_g":22,"LSST_i":21}}]},
        "telescope":{"instrument":"Rubin_LSST","filters":["LSST_g","LSST_i"],"exposure_s":120},
        "outputs":{"retain":[]},"execution":{"seed":42}})
}

#[test]
fn preset_scene_calibrates_flux_infers_scale_and_honors_overrides() {
    let e = Env::new("telescope-scene");
    let mut req = ground();
    let first = e.ok("simulate", req.clone());
    let stages = &first["result"]["stages"];
    assert_eq!(stages["telescope"]["pixel_scale_arcsec"], 0.2);
    let psfs = &stages["reference_psfs"];
    assert_eq!(psfs[0]["psf"]["model"]["seeing_fwhm_arcsec"], 0.77);
    assert_eq!(psfs[1]["psf"]["model"]["seeing_fwhm_arcsec"], 0.71);
    let g_zp = stages["telescope"]["bands"][0]["zero_point_ab"].as_f64().unwrap();
    req["catalog"]["sources"][0]["apparent_magnitudes"]["LSST_g"] = json!(g_zp);
    req["telescope"].as_object_mut().unwrap().remove("filters");
    req["telescope"]["read_noise_electrons"] = json!(0.);
    req["telescope"]["seeing_fwhm_arcsec"] = json!(0.9);
    req["telescope"]["blur_sigma_pixels"] = json!(0.4);
    req["observations"] = json!([{"bandpass":"LSST_g","exposure_s":75,"sky_sb_mag_arcsec2":23.2},
        {"bandpass":"LSST_i","psf":{"kind":"gaussian","fwhm":{"unit":"pixel","value":3.}}}]);
    let second = e.ok("simulate", req.clone());
    let s = &second["result"]["stages"];
    assert_eq!(s["reference_psfs"].as_array().unwrap().len(), 1);
    assert_eq!(s["reference_psfs"][0]["psf"]["model"]["seeing_fwhm_arcsec"], 0.9);
    assert_eq!(s["reference_psfs"][0]["psf"]["applied_blur_sigma_pixels"], 0.4);
    assert_eq!(s["telescope"]["bands"][0]["sky_sb_mag_arcsec2"], 23.2);
    assert_eq!(s["telescope"]["bands"][1]["preset_psf"], false);
    let obs = &s["observations"][0]["summary"];
    assert_eq!(obs["read_noise"], 0.);
    assert!((obs["expected_source_counts"].as_f64().unwrap() - 75.).abs() < 1e-8);
    req["catalog"]["sources"][0]["type"] = json!("sersic");
    req["catalog"]["sources"][0]["half_light_radius_arcsec"] = json!(0.6);
    let est = e.ok("system.estimate", json!({"operation":"simulate","request":req}));
    assert_eq!(est["result"]["num_bands"], 2);
    req["telescope"]["blur_sigma_pixels"] = json!({"i":0.3});
    assert_eq!(e.err("simulate", req)["path"], "/telescope/blur_sigma_pixels");
    assert!(!e.dir.join("data/references").exists());
}

#[test]
fn reference_binds_to_observed_filter_and_rejects_incompatible_options() {
    let e = Env::new("telescope-bind");
    let mut req = ground();
    req["catalog"]["geometry"]["pixel_scale_arcsec"] = json!(0.17);
    let src = e.ok("source.catalog", req["catalog"].clone());
    let source = id(&src, "source_artifact_id");
    let spec = json!({"kind":"reference","instrument":"Rubin_LSST"});
    let mut obs = json!({"source":source,"bandpass":"LSST_g","psf":spec});
    e.ok("observe.ideal", obs.clone());
    obs["psf"]["filter"] = json!("i");
    assert_eq!(e.err("observe.ideal", obs)["path"], "/psf/filter");
    let ideal = e
        .ok("simulate", json!({"source_artifact_id":source,"psf":spec,"observations":[{"bandpass":"LSST_g"},{"bandpass":"LSST_i"}],"render":{"kind":"ideal"}}));
    let refs = &ideal["result"]["stages"]["reference_psfs"];
    assert_eq!(refs[0]["psf"]["filter"], "g");
    assert_eq!(refs[1]["psf"]["filter"], "i");
    assert_eq!(refs[1]["psf"]["pixel_scale_arcsec"], 0.17);
    req["observations"] = json!([{"bandpass":"LSST_i"}]);
    assert_eq!(e.err("simulate", req)["path"], "/telescope/filters");
    let mut hst = json!({"catalog":{"geometry":{"width":51,"height":51},"sources":[{"type":"point_source","x_pixel":25,"y_pixel":25,"apparent_magnitudes":{"F435W":19}}]},
        "telescope":{"instrument":"HST_ACS_WFC","filters":["F435W"]},"render":{"kind":"ideal"}});
    assert!(e.err("simulate", hst.clone())["message"].as_str().unwrap().contains("calibration only"));
    hst["psf"] = json!({"kind":"gaussian","fwhm":{"value":2.0,"unit":"pixel"}});
    e.ok("simulate", hst);
}

#[test]
fn population_preset_inherits_scale_without_manual_observations() {
    let e = Env::new("telescope-run");
    let iso = e.fixture_isochrone();
    let req = json!({"population":{"isochrone":{"artifact_id":iso},"normalization":{"kind":"count","value":300},"distance":{"value":1,"unit":"Mpc"}},
        "source":{"geometry":{"width":101,"height":101},"spatial_model":{"kind":"uniform"}},
        "telescope":{"instrument":"Rubin_LSST","filters":["LSST_g","LSST_i"],"exposure_s":30,"blur_sigma_pixels":{"g":0.55,"Rubin_LSST_i":0.4}},
        "outputs":{"retain":[]},"execution":{"seed":7}});
    e.ok("system.validate", json!({"operation":"simulate","request":req}));
    let run = e.ok("simulate", req);
    assert_eq!(run["result"]["stages"]["observations"].as_array().unwrap().len(), 2);
    assert_eq!(run["result"]["stages"]["telescope"]["pixel_scale_arcsec"], 0.2);
    let refs = &run["result"]["stages"]["reference_psfs"];
    assert_eq!(refs[0]["psf"]["applied_blur_sigma_pixels"], 0.55);
    assert_eq!(refs[1]["psf"]["applied_blur_sigma_pixels"], 0.4);
}

/// Opt-in end-to-end check for updating the pinned libraries. Exercise the
/// production HTTP client against a clean cache, then disable networking.
#[test]
#[ignore = "downloads every released kernel, optical grid and curve"]
fn published_libraries_round_trip_offline() {
    use artpop_service::{Service, config::ServiceConfig};
    use rayon::prelude::*;
    let mut e = Env::new_with_network("telescope-release");
    let list = e.ok("telescope.list", json!({}));
    let bands = list["result"]["bands"].as_array().unwrap();
    let pool = rayon::ThreadPoolBuilder::new().num_threads(4).build().unwrap();
    pool.install(|| {
        bands.par_iter().for_each(|b| {
            let sampling = if b["psf_kind"].is_null() { "none" } else { "both" };
            let request = json!({"instrument":b["instrument"],"filters":[b["filter"]],"detector":b["detector"],"psfs":sampling});
            let fetch = e.ok("telescope.fetch", request);
            let integrated = fetch["result"]["filters"][0]["ab_zero_point"].as_f64().unwrap();
            assert!((integrated - b["zero_point_ab"].as_f64().unwrap()).abs() < 0.0001, "{b}");
        })
    });
    let mut cfg = ServiceConfig::new(e.dir.join("offline-artifacts"));
    cfg.data_dir = Some(e.dir.join("data"));
    cfg.allow_network = false;
    e.svc = Service::new(cfg);
    for b in bands.iter().filter(|b| !b["psf_kind"].is_null()) {
        let mut spec = json!({"kind":"reference","instrument":b["instrument"],"filter":b["filter"],"detector":b["detector"]});
        let check = |spec: &Value| {
            let psf = e.ok("psf.build", spec.clone());
            assert!((psf["result"]["sum"].as_f64().unwrap() - 1.).abs() < 1e-11);
        };
        check(&spec);
        if b["psf_kind"] != "moffat" {
            spec["rotation_deg"] = json!(13.);
            check(&spec);
            spec["variant"] = json!("extended");
            check(&spec);
        }
    }
}

#[test]
fn mist_short_names_are_scoped_to_the_preset_camera() {
    let e = Env::new("telescope-mist-names");
    let mut req = json!({
        "population":{
            "isochrone":{"kind":"mist","log_age_yr":10.0,"feh":-1.0,"photometric_systems":["HST_ACS_WFC"],
                "filters":["ACS_WFC_F606W","ACS_WFC_F814W"]},
            "normalization":{"kind":"count","value":40},"distance":{"value":4,"unit":"Mpc"},
            "mag_limit":{"magnitude":27,"band":"F814W"},"extinction_mag":{"F606W":0.08,"F814W":0.05}
        },
        "source":{"geometry":{"width":65,"height":65},"spatial_model":{"kind":"uniform"},
            "inline_stars":[{"x_pixel":30,"y_pixel":30,"apparent_magnitudes":{"F606W":20,"F814W":19}}]},
        "telescope":{"instrument":"HST_ACS_WFC","filters":["F606W","F814W"],"exposure_s":90,
            "blur_sigma_pixels":{"F606W":0.5572,"ACS_WFC_F814W":0.53}},
        "outputs":{"rgb":{"bands":["F606W","ACS_WFC_F814W"]}},"execution":{"seed":10}
    });
    let validate = |v: &Value| json!({"operation":"simulate","request":v});
    let validated = e.ok("system.validate", validate(&req));
    let resolved = &validated["result"]["resolved_request"];
    assert_eq!(resolved["population"]["mag_limit"]["band"], "ACS_WFC_F814W");
    assert_eq!(resolved["source"]["inline_stars"]["stars"][0]["apparent_magnitudes"]["ACS_WFC_F606W"], 20.);
    req["population"]["extinction_mag"]["ACS_WFC_F606W"] = json!(0.7);
    assert_eq!(e.err("system.validate", validate(&req))["path"], "/request/population/extinction_mag");
    req["population"]["extinction_mag"] = json!(0.);
    req["population"]["isochrone"]["filters"][0] = json!("WFC3_UVIS_F606W");
    assert_eq!(e.err("system.validate", validate(&req))["code"], "UNKNOWN_FILTER");
}

#[test]
fn bright_survey_stars_have_faint_wings_at_the_kernel_boundary() {
    let e = Env::new("telescope-bright");
    for instrument in ["Rubin_LSST", "Subaru_HSC"] {
        let req = json!({"catalog":{"geometry":{"width":169,"height":169},"sources":[{"type":"point_source","x_pixel":84,"y_pixel":84,"apparent_magnitudes":{"i":9.5}}]},
            "telescope":{"instrument":instrument,"filters":["i"],"exposure_s":300},
            "outputs":{"retain":[]},"execution":{"seed":24}});
        let run = e.ok("simulate", req);
        let obs = &run["result"]["stages"]["observations"][0]["summary"];
        let noise = (obs["sky_counts"].as_f64().unwrap() + obs["read_noise"].as_f64().unwrap().powi(2)).sqrt();
        assert!(obs["psf_edge_counts"].as_f64().unwrap() < noise, "{instrument}: {obs}");
    }
}

#[test]
fn rotated_reference_keeps_the_cutoff_diagnostic_when_reused() {
    let e = Env::new("telescope-stored-boundary");
    cache(&e, "psf-v1-r1/HST_ACS_WFC-WFC2-F606W-native.f64", include_bytes!("../../../fixtures/HST_ACS_WFC-WFC2-F606W-native.f64.zst"));
    let spec = json!({"kind":"reference","instrument":"HST_ACS_WFC","filter":"F606W","rotation_deg":31});
    let result = e.ok("psf.build", spec.clone());
    let edge = result["result"]["boundary_peak"].as_f64().unwrap();
    assert!(edge > 0.);
    let point = json!({"geometry":{"width":101,"height":101,"pixel_scale_arcsec":0.05},"sources":[{"type":"point_source","x_pixel":50,"y_pixel":50,"apparent_magnitudes":{"F606W":12}}]});
    let src = id(&e.ok("source.catalog", point.clone()), "source_artifact_id");
    let stored = id(&result, "psf_artifact_id");
    let obs = e.ok(
        "observe.artificial",
        json!({"source":src,"instrument":{"kind":"instrumental","zero_points":{"F606W":26.48},"read_noise_electrons":4},
        "bandpass":"F606W","exposure_s":30,"psf":stored,"execution":{"seed":24}}),
    );
    let sim = e.ok(
        "simulate",
        json!({"catalog":point,"telescope":{"instrument":"HST_ACS_WFC","filters":["F606W"],"exposure_s":30},"psf":spec,"execution":{"seed":24}}),
    );
    for v in [obs, sim] {
        assert!(v["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "PSF_EDGE_VISIBLE"));
    }
    let coarse = e.ok("psf.build", json!({"kind":"reference","instrument":"HST_ACS_WFC","filter":"F606W","pixel_scale_arcsec":0.4}));
    assert_eq!(coarse["result"]["measured_fwhm_pixels"], Value::Null);
    assert!(coarse["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "PSF_UNDERSAMPLED"));
}

#[test]
fn acs_matching_reproduces_transform_in_one_scene_request() {
    let e = Env::new("telescope-match-acs");
    cache(&e, "psf-v1-r1/HST_ACS_WFC-WFC2-F606W-native.f64", include_bytes!("../../../fixtures/HST_ACS_WFC-WFC2-F606W-native.f64.zst"));
    let mut spec = json!({"kind":"reference","instrument":"HST_ACS_WFC","filter":"F606W"});
    let native = e.ok("psf.build", spec.clone());
    let transformed = e.ok(
        "psf.transform",
        json!({
            "psf":id(&native,"psf_artifact_id"),"blur_sigma_pixels":0.5572
        }),
    );
    let digest = |id: &Value| {
        let manifest = e.ok("artifact.inspect", json!({"artifact_id":id}));
        manifest["result"]["manifest"]["members"][0]["sha256"].as_str().unwrap().to_owned()
    };
    let expected = digest(&transformed["result"]["psf_artifact_id"]);
    assert_ne!(expected, digest(&native["result"]["psf_artifact_id"]));
    spec["blur_sigma_pixels"] = json!(0.5572);
    let direct = e.ok("psf.build", spec.clone());
    assert_eq!(digest(&direct["result"]["psf_artifact_id"]), expected);
    spec.as_object_mut().unwrap().remove("blur_sigma_pixels");
    spec["target_fwhm_arcsec"] = direct["result"]["measured_fwhm_arcsec"].clone();
    let fitted = e.ok("psf.build", spec);
    let width = fitted["result"]["measured_fwhm_pixels"].as_f64().unwrap();
    assert!((width - direct["result"]["measured_fwhm_pixels"].as_f64().unwrap()).abs() <= 0.001);
    let req = json!({
        "catalog":{"geometry":{"width":51,"height":51},"sources":[{"type":"point_source","x_pixel":25,"y_pixel":25,"apparent_magnitudes":{"F606W":19}}]},
        "telescope":{"instrument":"HST_ACS_WFC","filters":["F606W"],"blur_sigma_pixels":{"ACS_WFC_f606w":0.5572}},
        "render":{"kind":"ideal"},"outputs":{"retain":["psf"]}
    });
    let scene = e.ok("simulate", req);
    let psf = &scene["result"]["stages"]["reference_psfs"][0]["psf"];
    assert_eq!(digest(&psf["psf_artifact_id"]), expected);
    assert_eq!(psf["applied_blur_sigma_pixels"], 0.5572);
    assert_eq!(psf["pre_blur_fwhm_arcsec"], native["result"]["measured_fwhm_arcsec"]);
    assert_eq!(psf["measured_fwhm_pixels"], transformed["result"]["measured_fwhm_pixels"]);
    assert!((psf["sum"].as_f64().unwrap() - 1.).abs() < 1e-12);
    assert!(psf["peak"].as_f64().unwrap() < native["result"]["peak"].as_f64().unwrap());
}

#[test]
fn target_width_uses_scene_scale_and_leaves_unlisted_or_broader_bands_alone() {
    let e = Env::new("telescope-match-target");
    let mut req = ground();
    req["catalog"]["geometry"]["pixel_scale_arcsec"] = json!(0.17);
    req["telescope"]["target_fwhm_arcsec"] = json!({"g":1.02});
    let scene = e.ok("simulate", req);
    let refs = &scene["result"]["stages"]["reference_psfs"];
    let psf = &refs[0]["psf"];
    assert_eq!(psf["target_fwhm_arcsec"], 1.02);
    assert!(psf["applied_blur_sigma_pixels"].as_f64().unwrap() > 0.);
    assert!((psf["measured_fwhm_pixels"].as_f64().unwrap() - 6.).abs() <= 0.001);
    assert!((psf["measured_fwhm_arcsec"].as_f64().unwrap() - 1.02).abs() <= 0.00017);
    assert!(refs[1]["psf"].get("applied_blur_sigma_pixels").is_none());
    let tighter = e.ok(
        "psf.build",
        json!({
            "kind":"reference","instrument":"Subaru_HSC","filter":"i","target_fwhm_arcsec":0.2
        }),
    );
    assert_eq!(tighter["result"]["applied_blur_sigma_pixels"], 0.);
    assert_eq!(tighter["result"]["pre_blur_fwhm_arcsec"], tighter["result"]["measured_fwhm_arcsec"]);
    assert!(tighter["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "TARGET_UNREACHABLE"));
}

#[test]
fn matching_and_extended_size_preflight_enforce_limits_before_download() {
    let e = Env::new("telescope-match-invalid");
    let jwst = json!({
        "catalog":{"geometry":{"width":51,"height":51},"sources":[{"type":"point_source","x_pixel":25,"y_pixel":25,"apparent_magnitudes":{"F150W":20,"F444W":19}}]},
        "telescope":{"instrument":"JWST_NIRCam","filters":["F150W","F444W"],"variant":"extended",
            "extended_size_pixels":1023,"rotation_deg":12,"blur_sigma_pixels":{"NIRCAM_F150W":0.4}},
        "render":{"kind":"ideal"}
    });
    e.ok("system.validate", json!({"operation":"simulate","request":jwst}));
    let mut ir = jwst;
    ir["catalog"]["sources"][0]["apparent_magnitudes"] = json!({"F160W":19});
    ir["telescope"] = json!({"instrument":"HST_WFC3_IR","filters":["F160W"],"blur_sigma_pixels":{"WFC3_IR_F160W":0.5218}});
    e.ok("system.validate", json!({"operation":"simulate","request":ir}));
    let base = json!({"kind":"reference","instrument":"HST_ACS_WFC","filter":"F606W"});
    for (fields, path) in [
        (json!({"target_fwhm_arcsec":0.12,"blur_sigma_pixels":0.4}), "/target_fwhm_arcsec"),
        (json!({"target_fwhm_arcsec":0.}), "/target_fwhm_arcsec"),
        (json!({"target_fwhm_arcsec":1e200}), "/target_fwhm_arcsec"),
        (json!({"blur_sigma_pixels":-0.1}), "/blur_sigma_pixels"),
        (json!({"blur_sigma_pixels":1e200}), "/blur_sigma_pixels"),
        (json!({"extended_size_pixels":511}), "/extended_size_pixels"),
        (json!({"variant":"extended","extended_size_pixels":25}), "/extended_size_pixels"),
        (json!({"variant":"extended","extended_size_pixels":256}), "/extended_size_pixels"),
        (json!({"variant":"extended","extended_size_pixels":2049}), "/extended_size_pixels"),
    ] {
        let mut spec = base.clone();
        spec.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        let err = e.err("system.validate", json!({"operation":"psf.build","request":spec}));
        assert_eq!(err["path"], format!("/request{path}"), "{err}");
    }
    for (size, sigma, limit) in [(511, 0.5, 3_000_000), (2047, 20., 500_000_000)] {
        let mut req = base.clone();
        req["variant"] = json!("extended");
        req["extended_size_pixels"] = json!(size);
        req["blur_sigma_pixels"] = json!(sigma);
        req["execution"] = json!({"max_memory_bytes":limit});
        let err = e.err("psf.build", req);
        assert_eq!(err["code"], "RESOURCE_LIMIT", "{err}");
        assert_eq!(err["path"], "/blur_sigma_pixels");
    }
    for invalid in [json!({}), json!({"g":0.4,"LSST_g":0.5}), json!({"HSC_g":0.4}), json!({"r":0.4}), json!(-1.)] {
        let mut req = ground();
        req["telescope"]["blur_sigma_pixels"] = invalid;
        let err = e.err("system.validate", json!({"operation":"simulate","request":req}));
        assert_eq!(err["path"], "/request/telescope/blur_sigma_pixels", "{err}");
    }
    assert!(!e.dir.join("data/references").exists());
}

#[test]
fn rubin_spikes_use_the_band_pivot_and_angular_scale() {
    let e = Env::new("rubin-spikes");
    let mut req = json!({"kind":"reference","instrument":"Rubin_LSST","filter":"r"});
    let built = e.ok("psf.build", req.clone());
    let psf = &built["result"];
    let cross = &psf["model"]["diffraction"];
    assert_eq!(cross["first_arm_angles_deg"], json!([45.0]));
    assert!((cross["radial_hwhm_pixels"].as_f64().unwrap() - 0.1192).abs() < 0.0002);
    assert!(cross["retained_fraction"].as_f64().unwrap() > 0.999);
    assert!((psf["sum"].as_f64().unwrap() - 1.).abs() < 1e-11);
    assert_eq!(psf["width"], 301);
    req["pixel_scale_arcsec"] = json!(0.1);
    req["rotation_deg"] = json!(-45.);
    let scaled = e.ok("psf.build", req.clone());
    let other = &scaled["result"]["model"]["diffraction"];
    assert_eq!(other["first_arm_angles_deg"], json!([0.0]));
    assert_eq!(scaled["result"]["width"], 601);
    assert_eq!(other["radial_hwhm_pixels"].as_f64().unwrap(), 2. * cross["radial_hwhm_pixels"].as_f64().unwrap());
    req["variant"] = json!("extended");
    req["extended_size_pixels"] = json!(701);
    assert_eq!(e.ok("psf.build", req)["result"]["width"], 701);
    for inst in ["Rubin_LSST", "Subaru_HSC"] {
        let mut legacy = json!({"kind":"reference","instrument":inst,"filter":"r"});
        if inst == "Rubin_LSST" {
            legacy["diffraction_spikes"] = json!(false);
        }
        let seeing = e.ok("psf.build", legacy);
        assert!(seeing["result"]["model"].get("diffraction").is_none());
        assert!(seeing["result"]["width"].as_u64().unwrap() < 150);
    }
}

#[test]
fn rubin_stack_resolves_aliases_and_keeps_explicit_psfs() {
    let e = Env::new("rubin-stack");
    let mut req = ground();
    req["telescope"]["spike_rotations_deg"] = json!({"g":[0,45,90]});
    let result = e.ok("simulate", req.clone());
    let refs = &result["result"]["stages"]["reference_psfs"];
    let g = &refs[0]["psf"]["model"]["diffraction"];
    let i = &refs[1]["psf"]["model"]["diffraction"];
    assert_eq!(g["first_arm_angles_deg"], json!([45., 0., 45.]));
    assert_eq!(i["first_arm_angles_deg"], json!([45.]));
    assert!(g["radial_hwhm_pixels"].as_f64().unwrap() < i["radial_hwhm_pixels"].as_f64().unwrap());
    req["telescope"].as_object_mut().unwrap().remove("filters");
    req["observations"] = json!([{"bandpass":"LSST_g"},{"bandpass":"LSST_i","psf":{"kind":"gaussian","fwhm":{"unit":"pixel","value":3.}}}]);
    for bad in [json!([]), json!({"g":[0],"LSST_g":[90]}), json!({"i":[0]}), json!({"g":[]}), json!(vec![0.; 129])] {
        req["telescope"]["spike_rotations_deg"] = bad;
        e.err("system.validate", json!({"operation":"simulate","request":req}));
    }
    req["telescope"]["spike_rotations_deg"] = json!([10., 20.]);
    let result = e.ok("simulate", req);
    let refs = &result["result"]["stages"]["reference_psfs"];
    assert_eq!(refs.as_array().unwrap().len(), 1);
    assert_eq!(refs[0]["psf"]["model"]["diffraction"]["first_arm_angles_deg"], json!([55., 65.]));
}

#[test]
fn spike_preflight_checks_budget_and_conflicting_options() {
    let e = Env::new("rubin-preflight");
    let base = json!({"kind":"reference","instrument":"Rubin_LSST","filter":"g"});
    for bad in [
        json!({"instrument":"Subaru_HSC","diffraction_spikes":true}),
        json!({"instrument":"HST_WFC3_IR","filter":"F160W","spike_rotations_deg":[0]}),
        json!({"diffraction_spikes":false,"spike_rotations_deg":[0]}),
        json!({"variant":"extended","extended_size_pixels":301}),
        json!({"variant":"extended","extended_size_pixels":400}),
        json!({"spike_rotations_deg":[]}),
        json!({"pixel_scale_arcsec":0.02}),
    ] {
        let mut spec = base.clone();
        spec.as_object_mut().unwrap().extend(bad.as_object().unwrap().clone());
        e.err("system.validate", json!({"operation":"psf.build","request":spec}));
    }
    let mut spec = base;
    spec["execution"] = json!({"max_memory_bytes":5000000});
    assert_eq!(e.err("psf.build", spec)["code"], "RESOURCE_LIMIT");
}

#[test]
fn estimate_and_validate_check_the_same_camera_plan_as_rendering() {
    let e = Env::new("telescope-preflight");
    for (path, value, expected) in [
        ("/telescope/exposure_s", Value::Null, "/observations/0/exposure_s"),
        ("/telescope/target_fwhm_arcsec", json!(42), "/observations/0/psf/target_fwhm_arcsec"),
        ("/catalog/magnitude_system", json!("Vega"), "/telescope"),
    ] {
        let mut req = ground();
        let (object, key) = path.rsplit_once('/').unwrap();
        req.pointer_mut(object).unwrap()[key] = value;
        for op in ["system.validate", "system.estimate"] {
            let err = e.err(op, json!({"operation":"simulate", "request":req}));
            assert_eq!(err["path"], format!("/request{expected}"));
        }
        assert_eq!(e.err("simulate", req)["path"], expected);
    }
    let mut req = ground();
    req["telescope"]["filters"] = json!([]);
    req["observations"] = json!([{"bandpass":"i"}]);
    let est = e.ok("system.estimate", json!({"operation":"simulate","request":req}));
    assert_eq!(est["result"]["catalog_rows_retained"], 1);
    assert_eq!(est["result"]["num_bands"], 1);
    assert_eq!(est["result"]["working_image_bytes"], 321 * 321 * 8 * 2);
}

#[test]
fn preset_edge_loss_and_survey_case_are_independent_of_render_spelling() {
    let e = Env::new("survey-edge");
    let mut req = json!({"catalog":{"geometry":{"width":151,"height":151},
        "sources":[{"type":"point_source","x_pixel":0,"y_pixel":0,"apparent_magnitudes":{"r":21,"R":16}}]},
        "telescope":{"instrument":"Subaru_HSC","filters":["r"],"exposure_s":30},
        "outputs":{"retain":[]},"execution":{"seed":42}});
    let counts = |v: &Value| e.ok("simulate", v.clone())["result"]["stages"]["observations"][0]["summary"]["expected_source_counts"].as_f64().unwrap();
    let implicit = counts(&req);
    req["render"] = json!({"kind":"artificial"});
    assert_eq!(implicit, counts(&req));
    req["render"]["boundary"] = json!("wrap");
    assert!(counts(&req) > 2. * implicit);
    req["catalog"]["sources"][0]["apparent_magnitudes"] = json!({"R":16});
    for survey in ["Subaru_HSC", "Rubin_LSST"] {
        req["telescope"]["instrument"] = json!(survey);
        for filter in ["r", "R"] {
            req["telescope"]["filters"] = json!([filter]);
            let err = e.err("system.validate", json!({"operation":"simulate","request":req}));
            assert_eq!(err["code"], "UNKNOWN_FILTER");
        }
    }
}

#[test]
fn imported_population_requires_the_observed_column_before_rendering() {
    let e = Env::new("survey-iso-column");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/lsst_feh_m1.00_10gyr_iso.csv");
    let iso = e.ok(
        "isochrone.import",
        json!({"format":"csv","path":path,
        "magnitude_columns":{"R":"LSST_r"},"magnitude_system":"AB"}),
    );
    let req = json!({"population":{"isochrone":id(&iso,"isochrone_artifact_id"),"normalization":{"kind":"count","value":30}},
        "source":{"geometry":{"width":41,"height":41},"spatial_model":{"kind":"uniform"}},
        "telescope":{"instrument":"Rubin_LSST","filters":["r"],"exposure_s":30},"execution":{"seed":41}});
    for op in ["system.validate", "system.estimate"] {
        let err = e.err(op, json!({"operation":"simulate","request":req}));
        assert_eq!(err["code"], "UNKNOWN_FILTER");
    }
}

#[test]
fn camera_memory_counts_shared_and_independent_kernels() {
    let e = Env::new("kernel-budgets");
    let mut req = ground();
    req["catalog"]["geometry"] = json!({"width":11,"height":11});
    req["catalog"]["sources"][0]["x_pixel"] = json!(5);
    req["catalog"]["sources"][0]["y_pixel"] = json!(5);
    req["telescope"]["diffraction_spikes"] = json!(false);
    req["execution"]["max_memory_bytes"] = json!(150000);
    // One 121² kernel fits, but two independently retained kernels do not.
    let err = e.err("system.validate", json!({"operation":"simulate","request":req}));
    assert_eq!(err["code"], "RESOURCE_LIMIT");
    assert_eq!(e.err("simulate", req.clone())["path"], "/observations");
    req["telescope"].as_object_mut().unwrap().remove("diffraction_spikes");
    req["psf"] = json!({"kind":"gaussian","width":121,"height":121,"fwhm":{"unit":"pixel","value":2}});
    let est = e.ok("system.estimate", json!({"operation":"simulate","request":req}));
    assert_eq!(est["result"]["working_psf_bytes"], 121 * 121 * 8);
}

#[test]
fn estimate_uses_camera_bound_isochrone_columns_for_extinction_and_limits() {
    let e = Env::new("estimate-camera-alias");
    let iso = e.fixture_isochrone();
    let mut req = json!({"population":{"isochrone":{"artifact_id":iso},
        "distance":{"value":1,"unit":"Mpc"},"normalization":{"kind":"count","value":100000},
        "extinction_mag":{"g":0.2,"r":0.1,"i":0.05},"mag_limit":{"band":"r","magnitude":25.0}},
        "source":{"geometry":{"width":41,"height":41},"spatial_model":{"kind":"uniform"}},
        "telescope":{"instrument":"Rubin_LSST","filters":["g","r","i"],"exposure_s":300},"execution":{"seed":7}});
    let estimate = |r: &Value| e.ok("system.estimate", json!({"operation":"simulate","request":r}));
    let short = estimate(&req);
    assert!(short["result"]["stars"]["expected_kept_stars"].is_number(), "{short}");
    req["population"]["extinction_mag"] = json!({"LSST_g":0.2,"LSST_r":0.1,"LSST_i":0.05});
    req["population"]["mag_limit"]["band"] = json!("LSST_r");
    assert_eq!(short["result"]["stars"], estimate(&req)["result"]["stars"]);
}
