//! Optional field layers are reproducible on the sky and separate from the target.
mod common;
use common::Env;
use serde_json::{Value, json};

fn scene() -> Value {
    json!({"catalog":{"geometry":{"width":100,"height":100,"pixel_scale_arcsec":0.6},
        "sources":[{"type":"point_source","x_pixel":48,"y_pixel":57,"apparent_magnitudes":{"g":25,"i":25}}]},
        "observations":[{"bandpass":"g"},{"bandpass":"i"}],
        "render":{"kind":"ideal","output_zpt":25},"outputs":{"retain":["source"]}})
}

fn sum(r: &Value, i: usize) -> f64 {
    r["result"]["stages"]["observations"][i]["summary"]["image_sum"].as_f64().unwrap()
}

#[test]
fn field_replays_across_band_order_and_keeps_the_target_reusable() {
    let e = Env::new("fields-order");
    let mut r = scene();
    let plain = e.ok("simulate", r.clone());
    r["field"] = json!({"preset":"deep","seed":32,"dust_av":0.5});
    let first = e.ok("simulate", r.clone());
    assert_eq!(first["result"]["stages"]["field"]["stars"], 4);
    assert_eq!(first["result"]["stages"]["field"]["galaxies"], 85);
    assert_eq!(first["artifacts"][0]["artifact_id"], plain["artifacts"][0]["artifact_id"]);
    assert!(sum(&first, 0) > 1.);
    r["observations"].as_array_mut().unwrap().reverse();
    let second = e.ok("simulate", r.clone());
    assert_eq!(sum(&first, 0), sum(&second, 1));
    assert_eq!(sum(&first, 1), sum(&second, 0));
    r["field"]["seed"] = json!(33);
    assert_ne!(sum(&first, 0), sum(&e.ok("simulate", r), 1));
}

#[test]
fn screen_reddens_a_point_and_does_not_require_a_population() {
    let e = Env::new("fields-dust");
    let mut r = scene();
    r["field"] = json!({"dust_av":0.7});
    assert_eq!(e.err("simulate", r.clone())["path"], "/execution/seed");
    r["execution"] = json!({"seed":9});
    let res = e.ok("simulate", r);
    let (g, i) = (sum(&res, 0), sum(&res, 1));
    assert!(0. < g && g < i && i < 1.);
    let w = &res["result"]["stages"]["field"]["wavelengths_nm"];
    assert!((g.ln() / i.ln() - (w[0].as_f64().unwrap() / w[1].as_f64().unwrap()).powf(-1.35)).abs() < 1e-9);
}

#[test]
fn measured_overlay_uses_real_fluxes_and_can_skip_random_sampling() {
    let e = Env::new("fields-csv");
    let mut r = scene();
    let path = e.write("field.csv", "type,x_pixel,y_pixel,a,b,half_light_radius_arcsec\npoint_source,20,25,25,22.5,0\nsersic,40,40,22.5,25,0.6\n");
    r["field"] = json!({"csv":{"path":path,"magnitude_columns":{"g":"a","i":"b"}}});
    let res = e.ok("simulate", r.clone());
    for i in 0..2 {
        assert!((sum(&res, i) - 12.).abs() < 0.01);
    }
    assert_eq!(res["result"]["stages"]["field"]["csv"]["csv_sha256"].as_str().unwrap().len(), 64);
    assert!(!res["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "ILLUSTRATIVE_FIELD"));
    r["field"]["csv"]["magnitude_columns"] = json!({"g":"a"});
    e.err("system.validate", json!({"operation":"simulate","request":r}));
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
        let v = e.err("system.validate", json!({"operation":"simulate","request":r}));
        assert!(v["path"].as_str().unwrap().starts_with("/request/field"), "{v}");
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
    let first = e.ok("simulate", r.clone());
    r["outputs"]["rgb"] = json!({"preset":"balanced"});
    let second = e.ok("simulate", r);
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
    let path = e.write("foreground.csv", "type,x_pixel,y_pixel,r1,r2\npoint_source,65,62,25,25\n");
    let mut r = scene();
    // Fit the 30-arcsec Rubin arms around both points in this flux check.
    r["catalog"]["geometry"] = json!({"width":140,"height":140,"pixel_scale_arcsec":0.6});
    r["catalog"]["sources"][0]["x_pixel"] = json!(70);
    r["catalog"]["sources"][0]["apparent_magnitudes"] = json!({"LSST_g":25,"LSST_i":25});
    r["field"] = json!({"csv":{"path":path,"magnitude_columns":{"g":"r1","i":"r2"}}});
    r["telescope"] = json!({"instrument":"Rubin_LSST","exposure_s":30});
    let estimate = e.ok("system.estimate", json!({"operation":"simulate","request":r}));
    assert_eq!(estimate["result"]["field"]["csv_rows"], 1);
    let run = e.ok("simulate", r.clone());
    assert_eq!(run["result"]["stages"]["observations"][0]["bandpass"], "LSST_g");
    assert!((sum(&run, 0) - 2.).abs() < 1e-6);
    r["field"]["csv"]["magnitude_columns"] = json!({"hsc_g":"r1","i":"r2"});
    e.err("system.validate", json!({"operation":"simulate","request":r}));
    r["field"] = json!({"preset":"deep"});
    r["catalog"]["magnitude_system"] = json!("Vega");
    assert_eq!(e.err("system.validate", json!({"operation":"simulate","request":r}))["code"], "UNIT_MISMATCH");
}

#[test]
fn warning_counts_only_light_inside_frame_before_dust_once_per_scene() {
    let e = Env::new("field-light");
    let mut req = scene();
    req["catalog"]["sources"][0]["type"] = json!("sersic");
    req["catalog"]["sources"][0]["half_light_radius_arcsec"] = json!(0.5);
    let path = e.write(
        "neighbors.csv",
        "type,x_pixel,y_pixel,half_light_radius_arcsec,g,i\npoint_source,20,20,0,22.5,25\nsersic,70,70,0.5,22.5,25\npoint_source,200,200,0,10,10\n",
    );
    req["field"] = json!({"csv":{"path":path,"magnitude_columns":{"g":"g","i":"i"}},"seed":22,"dust_av":0.8});
    let res = e.ok("simulate", req);
    let obs = &res["result"]["stages"]["observations"];
    for (i, share) in [20. / 21., 2. / 3.].into_iter().enumerate() {
        let fraction = obs[i]["summary"]["field_flux_fraction_before_dust"].as_f64().unwrap();
        assert!((fraction - share).abs() < 0.001, "{fraction}");
    }
    let warnings: Vec<_> = res["warnings"].as_array().unwrap().iter().filter(|w| w["code"] == "FIELD_DOMINATES").collect();
    assert_eq!(warnings.len(), 1);
    let message = warnings[0]["message"].as_str().unwrap();
    assert!(message.contains("g (95.2%)") && !message.contains("i ("));
}

#[test]
fn edge_warning_uses_screened_point_counts() {
    let e = Env::new("field-edge");
    let mut req = scene();
    req["catalog"]["sources"][0]["apparent_magnitudes"] = json!({"g":18.5});
    req["instrument"] = json!({"kind":"instrumental","zero_points":{"g":25},"read_noise_electrons":30});
    req["observations"] = json!([{"bandpass":"g","exposure_s":10}]);
    req["render"] = json!({"kind":"artificial"});
    req["psf"] = json!({"kind":"gaussian","width":5,"height":5,"fwhm":{"value":3,"unit":"pixel"}});
    req["execution"] = json!({"seed":7});
    let clear = e.ok("simulate", req.clone());
    req["field"] = json!({"dust_av":5.0,"seed":7});
    let dusty = e.ok("simulate", req);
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
    req["catalog"]["sources"][0]["apparent_magnitudes"] = json!({"F062":22});
    req["observations"] = json!([{"bandpass":"F062"},{"bandpass":"Roman_F062"}]);
    req["field"] = json!({"preset":"deep","seed":1});
    for op in ["system.validate", "system.estimate"] {
        assert_eq!(e.err(op, json!({"operation":"simulate","request":req}))["path"], "/request/observations/1/bandpass");
    }
    assert_eq!(e.err("simulate", req)["path"], "/observations/1/bandpass");
}

#[test]
fn generated_star_uses_the_same_subpixel_position_in_every_band() {
    let e = Env::new("field-phase");
    let mut r = scene();
    r["field"] = json!({"seed":12,"stars_per_arcmin2":1,"galaxies_per_arcmin2":0,"dust_av":0});
    r["catalog"]["sources"][0]["apparent_magnitudes"] = json!({"g":1000,"i":1000});
    let render = |mut q: Value, sampling: &str| {
        q["render"]["point_sampling"] = json!(sampling);
        q["outputs"] = json!({"directory":e.path(sampling),"retain":[]});
        let out = e.ok("simulate", q);
        assert_eq!(out["result"]["stages"]["field"]["stars"], 1);
        ["g", "i"].map(|band| {
            let path = e.path(&format!("{sampling}/{band}_image.fits"));
            let image = artpop_io::fits::read_image(std::path::Path::new(&path), None, None).unwrap().image;
            let pixels = image.data.iter().filter(|v| **v > 0.).count();
            let sum = image.sum();
            let centroid = image.data.iter().enumerate().map(|(i, v)| v * i as f64).sum::<f64>() / sum;
            (pixels, sum, centroid)
        })
    };
    let nearest = render(r.clone(), "nearest");
    let linear = render(r, "linear");
    for i in 0..2 {
        assert_eq!(nearest[i].0, 1);
        assert_eq!(linear[i].0, 4);
        assert!((linear[i].1 / nearest[i].1 - 1.).abs() < 1e-12);
    }
    assert!((linear[0].2 - linear[1].2).abs() < 1e-9);
}
