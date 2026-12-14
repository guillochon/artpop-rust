//! Optional field layers are reproducible on the sky and separate from the target.
mod common;
use common::Env;
use serde_json::{Value, json};

fn scene() -> Value {
    json!({"source":{"geometry":{"width":100,"height":100,"pixel_scale_arcsec":0.6},
        "rows":[{"x":48,"y":57,"mags":{"g":25,"i":25}}]},
        "observations":[{"bandpass":"g"},{"bandpass":"i"}],
        "render":{"kind":"ideal","output_zpt":25},"outputs":{"retain":["source"]}})
}

fn sum(r: &Value, i: usize) -> f64 {
    r["result"]["stages"]["observations"][i]["summary"]["image_sum"]
        .as_f64()
        .unwrap()
}

#[test]
fn field_replays_across_band_order_and_keeps_the_target_reusable() {
    let e = Env::new("fields-order");
    let mut r = scene();
    let plain = e.ok("simulate.scene", r.clone());
    r["field"] = json!({"preset":"deep","seed":32,"dust_av":0.5});
    let first = e.ok("simulate.scene", r.clone());
    assert_eq!(first["result"]["stages"]["field"]["stars"], 4);
    assert_eq!(first["result"]["stages"]["field"]["galaxies"], 85);
    assert_eq!(
        first["artifacts"][0]["artifact_id"],
        plain["artifacts"][0]["artifact_id"]
    );
    assert!(sum(&first, 0) > 1.);
    r["observations"].as_array_mut().unwrap().reverse();
    let second = e.ok("simulate.scene", r.clone());
    assert_eq!(sum(&first, 0), sum(&second, 1));
    assert_eq!(sum(&first, 1), sum(&second, 0));
    r["field"]["seed"] = json!(33);
    assert_ne!(sum(&first, 0), sum(&e.ok("simulate.scene", r), 1));
}

#[test]
fn screen_reddens_a_point_and_does_not_require_a_population() {
    let e = Env::new("fields-dust");
    let mut r = scene();
    r["field"] = json!({"dust_av":0.7});
    assert_eq!(
        e.err("simulate.scene", r.clone())["path"],
        "/execution/seed"
    );
    r["execution"] = json!({"seed":9});
    let res = e.ok("simulate.scene", r);
    let (g, i) = (sum(&res, 0), sum(&res, 1));
    assert!(0. < g && g < i && i < 1.);
    let w = &res["result"]["stages"]["field"]["wavelengths_nm"];
    assert!(
        (g.ln() / i.ln() - (w[0].as_f64().unwrap() / w[1].as_f64().unwrap()).powf(-1.35)).abs()
            < 1e-9
    );
}

#[test]
fn measured_overlay_uses_real_fluxes_and_can_skip_random_sampling() {
    let e = Env::new("fields-csv");
    let mut r = scene();
    let path = e.write(
        "field.csv",
        "x,y,a,b,r_eff_arcsec\n20,25,25,22.5,0\n40,40,22.5,25,0.6\n",
    );
    r["field"] = json!({"csv":{"path":path,"magnitude_columns":{"g":"a","i":"b"}}});
    let res = e.ok("simulate.scene", r.clone());
    for i in 0..2 {
        assert!((sum(&res, i) - 12.).abs() < 0.01);
    }
    assert_eq!(
        res["result"]["stages"]["field"]["csv"]["csv_sha256"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    assert!(
        !res["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["code"] == "ILLUSTRATIVE_FIELD")
    );
    r["field"]["csv"]["magnitude_columns"] = json!({"g":"a"});
    e.err(
        "system.validate",
        json!({"operation":"simulate.scene","request":r}),
    );
}

#[test]
fn field_limits_fail_during_preflight() {
    let e = Env::new("fields-validate");
    for field in [
        json!({}),
        json!({"stars_per_arcmin2":-1}),
        json!({"dust_av":1.,"dust_scale_arcsec":0.2}),
        json!({"preset":"deep","galaxy_mag_range":[28,23]}),
        json!({"galaxies_per_arcmin2":1e22}),
        json!({"preset":"galactic"}),
        json!({"dust_av":1.}),
    ] {
        let mut r = scene();
        r["field"] = field;
        r["execution"] = json!({"max_stars":20,"max_grid_pixels":9999,"seed":42});
        let v = e.err(
            "system.validate",
            json!({"operation":"simulate.scene","request":r}),
        );
        assert!(
            v["path"].as_str().unwrap().starts_with("/request/field"),
            "{v}"
        );
    }
}

#[test]
fn population_field_and_balanced_preview_share_a_single_exposure() {
    let e = Env::new("fields-population");
    let mut r = json!({"population":{"isochrone":{"artifact_id":e.fixture_isochrone()},"normalization":{"kind":"count","value":300},"distance":{"value":1,"unit":"Mpc"}},
        "source":{"geometry":{"width":120,"height":120},"spatial_model":{"kind":"uniform"}},
        "telescope":{"instrument":"Rubin_LSST","filters":["g","r","i"],"exposure_s":30},
        "field":{"preset":"galactic","stars_per_arcmin2":1000},
        "outputs":{"retain":["observations"]},"execution":{"seed":47}});
    let first = e.ok("simulate.run", r.clone());
    r["outputs"]["rgb"] = json!({"preset":"balanced"});
    let second = e.ok("simulate.run", r);
    let a = &first["result"]["stages"];
    let b = &second["result"]["stages"];
    assert_eq!(b["field"]["stars"], 160);
    assert_eq!(b["rgb"]["preset"], "balanced");
    for i in 0..3 {
        let id = &b["observations"][i]["observation_artifact_id"];
        assert!(id.is_string());
        assert_eq!(a["observations"][i]["observation_artifact_id"], *id);
    }
}

#[test]
fn catalog_and_field_aliases_stay_within_the_camera() {
    let e = Env::new("fields-aliases");
    let path = e.write("foreground.csv", "x,y,r1,r2\n65,62,25,25\n");
    let mut r = scene();
    // Fit the 30-arcsec Rubin arms around both points in this flux check.
    r["source"]["geometry"] = json!({"width":140,"height":140,"pixel_scale_arcsec":0.6});
    r["source"]["rows"][0]["x"] = json!(70);
    r["source"]["rows"][0]["mags"] = json!({"LSST_g":25,"LSST_i":25});
    r["field"] = json!({"csv":{"path":path,"magnitude_columns":{"g":"r1","i":"r2"}}});
    r["telescope"] = json!({"instrument":"Rubin_LSST","exposure_s":30});
    let estimate = e.ok(
        "system.estimate",
        json!({"operation":"simulate.scene","request":r}),
    );
    assert_eq!(estimate["result"]["field"]["csv_rows"], 1);
    let run = e.ok("simulate.scene", r.clone());
    assert_eq!(
        run["result"]["stages"]["observations"][0]["bandpass"],
        "LSST_g"
    );
    assert!((sum(&run, 0) - 2.).abs() < 1e-6);
    r["field"]["csv"]["magnitude_columns"] = json!({"hsc_g":"r1","i":"r2"});
    e.err(
        "system.validate",
        json!({"operation":"simulate.scene","request":r}),
    );
    r["field"] = json!({"preset":"deep"});
    r["source"]["magnitude_system"] = json!("Vega");
    assert_eq!(
        e.err(
            "system.validate",
            json!({"operation":"simulate.scene","request":r})
        )["code"],
        "UNIT_MISMATCH"
    );
}

#[test]
fn warning_counts_only_light_inside_frame_before_dust_once_per_scene() {
    let e = Env::new("field-light");
    let mut req = scene();
    req["source"]["rows"][0]["r_eff_arcsec"] = json!(0.5);
    let path = e.write(
        "neighbors.csv",
        "x,y,r_eff_arcsec,g,i\n20,20,0,22.5,25\n70,70,0.5,22.5,25\n200,200,0,10,10\n",
    );
    req["field"] =
        json!({"csv":{"path":path,"magnitude_columns":{"g":"g","i":"i"}},"seed":22,"dust_av":0.8});
    let res = e.ok("simulate.scene", req);
    let obs = &res["result"]["stages"]["observations"];
    for (i, share) in [20. / 21., 2. / 3.].into_iter().enumerate() {
        let fraction = obs[i]["summary"]["field_flux_fraction_before_dust"]
            .as_f64()
            .unwrap();
        assert!((fraction - share).abs() < 0.001, "{fraction}");
    }
    let warnings: Vec<_> = res["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["code"] == "FIELD_DOMINATES")
        .collect();
    assert_eq!(warnings.len(), 1);
    let message = warnings[0]["message"].as_str().unwrap();
    assert!(message.contains("g (95.2%)") && !message.contains("i ("));
}

#[test]
fn edge_warning_uses_screened_point_counts() {
    let e = Env::new("field-edge");
    let mut req = scene();
    req["source"]["rows"][0]["mags"] = json!({"g":18.5});
    req["instrument"] = json!({"kind":"instrumental","zero_points":{"g":25},"read_noise_electrons":30});
    req["observations"] = json!([{"bandpass":"g","exposure_s":10}]);
    req["render"] = json!({"kind":"artificial"});
    req["psf"] = json!({"kind":"gaussian","width":5,"height":5,"fwhm":{"value":3,"unit":"pixel"}});
    req["execution"] = json!({"seed":7});
    let clear = e.ok("simulate.scene", req.clone());
    req["field"] = json!({"dust_av":5.0,"seed":7});
    let dusty = e.ok("simulate.scene", req);
    let counts = |r: &Value, key: &str| r["result"]["stages"]["observations"][0]["summary"][key].as_f64().unwrap();
    let ratio = |key| counts(&dusty, key) / counts(&clear, key);
    assert!((ratio("psf_edge_counts") - ratio("expected_source_counts")).abs() < 1e-10);
    let warned = |r: &Value| r["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "PSF_EDGE_VISIBLE");
    assert!(warned(&clear));
    assert!(!warned(&dusty));
}

#[test]
fn field_catalog_rejects_duplicate_filter_aliases_before_sampling() {
    let e = Env::new("field-aliases");
    let mut req = scene();
    req["source"]["rows"][0]["mags"] = json!({"F062":22});
    req["observations"] = json!([{"bandpass":"F062"},{"bandpass":"Roman_F062"}]);
    req["field"] = json!({"preset":"deep","seed":1});
    for op in ["system.validate", "system.estimate"] {
        assert_eq!(e.err(op, json!({"operation":"simulate.scene","request":req}))["path"], "/request/observations/1/bandpass");
    }
    assert_eq!(e.err("simulate.scene", req)["path"], "/observations/1/bandpass");
}
