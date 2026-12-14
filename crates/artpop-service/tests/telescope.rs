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
        let spec =
            json!({"kind":"reference","instrument":b["instrument"],"filter":b["filter"],"detector":b["detector"]});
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
    assert!(ext["result"]["extension"].is_object());
    assert!(ext["result"]["width"].as_u64().unwrap() > 255);
    assert!((ext["result"]["sum"].as_f64().unwrap() - 1.).abs() < 1e-11);
    let fetched =
        e.ok("telescope.fetch", json!({"instrument":"HST_ACS_WFC","filters":["F606W"],"curves":false,"psfs":"both"}));
    assert_eq!(fetched["result"]["files"].as_array().unwrap().len(), 1);
    bytes[0] ^= 1;
    std::fs::write(&dest, &bytes).unwrap();
    assert_eq!(e.err("psf.build", req)["code"], "DATA_CORRUPT");
}

#[test]
fn pinned_effective_area_recovers_preset_count_scale() {
    let e = Env::new("telescope-filter");
    cache(
        &e,
        "filters-v1-r1/Roman_WFI-SCA02-F062.csv",
        include_bytes!("../../../fixtures/Roman_WFI-SCA02-F062.csv.zst"),
    );
    let fetched = e.ok("telescope.fetch", json!({"instrument":"Roman_WFI","filters":["R062"],"psfs":"none"}));
    let integrated = fetched["result"]["filters"][0]["ab_zero_point"].as_f64().unwrap();
    let list = e.ok("telescope.list", json!({"instrument":"Roman_WFI"}));
    let b = list["result"]["bands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["filter"] == "F062" && b["detector"] == "SCA02")
        .unwrap();
    assert!((integrated - b["zero_point_ab"].as_f64().unwrap()).abs() < 1e-5);
    assert!(fetched["result"]["catalog_artifact_id"].is_string());
}

fn ground() -> Value {
    // The flux calibration assertion needs the entire 0.9 arcsec seeing stamp in frame.
    json!({"source":{"geometry":{"width":161,"height":161},"rows":[{"x":80,"y":80,"mags":{"LSST_g":22,"LSST_i":21}}]},
        "telescope":{"instrument":"Rubin_LSST","filters":["LSST_g","LSST_i"],"exposure_s":120},
        "outputs":{"retain":[]},"execution":{"seed":42}})
}

#[test]
fn preset_scene_calibrates_flux_infers_scale_and_honors_overrides() {
    let e = Env::new("telescope-scene");
    let mut req = ground();
    let first = e.ok("simulate.scene", req.clone());
    let stages = &first["result"]["stages"];
    assert_eq!(stages["telescope"]["pixel_scale_arcsec"], 0.2);
    let psfs = &stages["reference_psfs"];
    assert_eq!(psfs[0]["psf"]["model"]["seeing_fwhm_arcsec"], 0.77);
    assert_eq!(psfs[1]["psf"]["model"]["seeing_fwhm_arcsec"], 0.71);
    let g_zp = stages["telescope"]["bands"][0]["zero_point_ab"].as_f64().unwrap();
    req["source"]["rows"][0]["mags"]["LSST_g"] = json!(g_zp);
    req["telescope"].as_object_mut().unwrap().remove("filters");
    req["telescope"]["read_noise_electrons"] = json!(0.);
    req["telescope"]["seeing_fwhm_arcsec"] = json!(0.9);
    req["observations"] = json!([{"bandpass":"LSST_g","exposure_s":75,"sky_sb_mag_arcsec2":23.2},
        {"bandpass":"LSST_i","psf":{"kind":"gaussian","fwhm":{"unit":"pixel","value":3.}}}]);
    let second = e.ok("simulate.scene", req.clone());
    let s = &second["result"]["stages"];
    assert_eq!(s["reference_psfs"].as_array().unwrap().len(), 1);
    assert_eq!(s["reference_psfs"][0]["psf"]["model"]["seeing_fwhm_arcsec"], 0.9);
    assert_eq!(s["telescope"]["bands"][0]["sky_sb_mag_arcsec2"], 23.2);
    assert_eq!(s["telescope"]["bands"][1]["preset_psf"], false);
    let obs = &s["observations"][0]["summary"];
    assert_eq!(obs["read_noise"], 0.);
    assert!((obs["expected_source_counts"].as_f64().unwrap() - 75.).abs() < 1e-8);
    req["source"]["rows"][0]["r_eff_arcsec"] = json!(0.6);
    let est = e.ok("system.estimate", json!({"operation":"simulate.scene","request":req}));
    assert_eq!(est["result"]["num_bands"], 2);
    assert!(!e.dir.join("data/references").exists());
}

#[test]
fn reference_binds_to_observed_filter_and_rejects_incompatible_options() {
    let e = Env::new("telescope-bind");
    let mut req = ground();
    req["source"]["geometry"]["pixel_scale_arcsec"] = json!(0.17);
    let src = e.ok("source.catalog", req["source"].clone());
    let source = id(&src, "source_artifact_id");
    let spec = json!({"kind":"reference","instrument":"Rubin_LSST"});
    let mut obs = json!({"source":source,"bandpass":"LSST_g","psf":spec});
    e.ok("observe.ideal", obs.clone());
    obs["psf"]["filter"] = json!("i");
    assert_eq!(e.err("observe.ideal", obs)["path"], "/psf/filter");
    let ideal=e.ok("simulate.scene",json!({"source":source,"psf":spec,"observations":[{"bandpass":"LSST_g"},{"bandpass":"LSST_i"}],"render":{"kind":"ideal"}}));
    let refs = &ideal["result"]["stages"]["reference_psfs"];
    assert_eq!(refs[0]["psf"]["filter"], "g");
    assert_eq!(refs[1]["psf"]["filter"], "i");
    assert_eq!(refs[1]["psf"]["pixel_scale_arcsec"], 0.17);
    req["observations"] = json!([{"bandpass":"LSST_i"}]);
    assert_eq!(e.err("simulate.scene", req)["path"], "/telescope/filters");
    let mut hst = json!({"source":{"geometry":{"width":51,"height":51},"rows":[{"x":25,"y":25,"mags":{"F435W":19}}]},
        "telescope":{"instrument":"HST_ACS_WFC","filters":["F435W"]},"render":{"kind":"ideal"}});
    assert!(e.err("simulate.scene", hst.clone())["message"].as_str().unwrap().contains("calibration only"));
    hst["psf"] = json!({"kind":"gaussian","fwhm":{"value":2.0,"unit":"pixel"}});
    e.ok("simulate.scene", hst);
}

#[test]
fn population_preset_inherits_scale_without_manual_observations() {
    let e = Env::new("telescope-run");
    let iso = e.fixture_isochrone();
    let req = json!({"population":{"isochrone":{"artifact_id":iso},"normalization":{"kind":"count","value":300},"distance":{"value":1,"unit":"Mpc"}},
        "source":{"geometry":{"width":101,"height":101},"spatial_model":{"kind":"uniform"}},
        "telescope":{"instrument":"Rubin_LSST","filters":["LSST_g","LSST_i"],"exposure_s":30},
        "outputs":{"retain":[]},"execution":{"seed":7}});
    e.ok("system.validate", json!({"operation":"simulate.run","request":req}));
    let run = e.ok("simulate.run", req);
    assert_eq!(run["result"]["stages"]["observations"].as_array().unwrap().len(), 2);
    assert_eq!(run["result"]["stages"]["telescope"]["pixel_scale_arcsec"], 0.2);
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
            let request =
                json!({"instrument":b["instrument"],"filters":[b["filter"]],"detector":b["detector"],"psfs":sampling});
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
        let mut spec =
            json!({"kind":"reference","instrument":b["instrument"],"filter":b["filter"],"detector":b["detector"]});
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
            "inline_stars":[{"x":30,"y":30,"mags":{"F606W":20,"F814W":19}}]},
        "telescope":{"instrument":"HST_ACS_WFC","filters":["F606W","F814W"],"exposure_s":90},
        "outputs":{"rgb":{"bands":["F606W","ACS_WFC_F814W"]}},"execution":{"seed":10}
    });
    let validate = |v: &Value| json!({"operation":"simulate.run","request":v});
    let validated = e.ok("system.validate", validate(&req));
    let resolved = &validated["result"]["resolved_request"];
    assert_eq!(resolved["population"]["mag_limit"]["band"], "ACS_WFC_F814W");
    assert_eq!(resolved["source"]["inline_stars"]["stars"][0]["mags"]["ACS_WFC_F606W"], 20.);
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
        let req = json!({"source":{"geometry":{"width":169,"height":169},"rows":[{"x":84,"y":84,"mags":{"i":9.5}}]},
            "telescope":{"instrument":instrument,"filters":["i"],"exposure_s":300},
            "outputs":{"retain":[]},"execution":{"seed":24}});
        let run = e.ok("simulate.scene", req);
        let obs = &run["result"]["stages"]["observations"][0]["summary"];
        let noise = (obs["sky_counts"].as_f64().unwrap() + obs["read_noise"].as_f64().unwrap().powi(2)).sqrt();
        assert!(obs["psf_edge_counts"].as_f64().unwrap() < noise, "{instrument}: {obs}");
    }
}

#[test]
fn rotated_reference_keeps_the_cutoff_diagnostic_when_reused() {
    let e = Env::new("telescope-stored-boundary");
    cache(
        &e,
        "psf-v1-r1/HST_ACS_WFC-WFC2-F606W-native.f64",
        include_bytes!("../../../fixtures/HST_ACS_WFC-WFC2-F606W-native.f64.zst"),
    );
    let spec = json!({"kind":"reference","instrument":"HST_ACS_WFC","filter":"F606W","rotation_deg":31});
    let result = e.ok("psf.build", spec.clone());
    let edge = result["result"]["boundary_peak"].as_f64().unwrap();
    assert!(edge > 0.);
    let point = json!({"geometry":{"width":101,"height":101,"pixel_scale_arcsec":0.05},"rows":[{"x":50,"y":50,"mags":{"F606W":12}}]});
    let src = id(&e.ok("source.catalog", point.clone()), "source_artifact_id");
    let stored = id(&result, "psf_artifact_id");
    let obs = e.ok(
        "observe.artificial",
        json!({"source":src,"instrument":{"kind":"instrumental","zero_points":{"F606W":26.48},"read_noise_electrons":4},
        "bandpass":"F606W","exposure_s":30,"psf":stored,"execution":{"seed":24}}),
    );
    let sim=e.ok("simulate.scene",json!({"source":point,"telescope":{"instrument":"HST_ACS_WFC","filters":["F606W"],"exposure_s":30},"psf":spec,"execution":{"seed":24}}));
    for v in [obs, sim] {
        assert!(v["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "PSF_EDGE_VISIBLE"));
    }
    let coarse = e.ok(
        "psf.build",
        json!({"kind":"reference","instrument":"HST_ACS_WFC","filter":"F606W","pixel_scale_arcsec":0.4}),
    );
    assert_eq!(coarse["result"]["measured_fwhm_pixels"], Value::Null);
    assert!(coarse["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "PSF_UNDERSAMPLED"));
}
