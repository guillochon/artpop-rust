//! End-to-end catalog photometry, sampling, composition and preflight.
mod common;

use common::{Env, id};
use serde_json::{Value, json};

fn geometry() -> Value {
    json!({"width": 101, "height": 81, "pixel_scale_arcsec": 0.2})
}

fn ideal(e: &Env, source: &str, band: &str) -> f64 {
    e.ok("observe.ideal", json!({"source":source,"bandpass":band,"output_zpt":25.0}))["result"]["image_sum"]
        .as_f64()
        .unwrap()
}

#[test]
fn observed_photometry_survives_csv_inline_composition_and_rendering_in_both_orders() {
    let e = Env::new("catalog");
    let rows = json!([
        {"x": 10, "y": 20, "mags":{"F062":25,"F106":22.5}},
        {"x": 51.1, "y": 40.3, "mags":{"F106":25,"F062":22.5}, "r_eff_arcsec":0.3,"n":1,"q":0.7,"theta_deg":30}
    ]);
    let result = e.ok("source.catalog", json!({"geometry":geometry(),"rows":rows}));
    assert_eq!(result["artifacts"].as_array().unwrap().len(), 1);
    assert_eq!(result["result"]["num_stars"], 1);
    assert_eq!(result["result"]["num_smooth_components"], 1);
    let inline = id(&result, "source_artifact_id");
    let path = e.write(
        "objects.csv",
        "x,y,blue,red,r_eff_arcsec,n,q,theta_deg,z\n10,20,25,22.5,0,0,0,0,0\n51.1,40.3,22.5,25,0.3,1,0.7,30,1.1\n",
    );
    let csv = json!({"geometry":geometry(),"csv":{"path":path,"magnitude_columns":{"F062":"blue","F106":"red"}}});
    let tab = e.ok("source.catalog", csv.clone());
    assert_eq!(tab["result"]["provenance"]["csv_sha256"].as_str().unwrap().len(), 64);
    let from_csv = id(&tab, "source_artifact_id");
    for band in ["F062", "Roman_F106"] {
        let flux = ideal(&e, &inline, band);
        assert!((flux - 11.0).abs() < 0.01, "{flux}");
        assert_eq!(ideal(&e, &from_csv, band), flux);
    }
    let other = id(
        &e.ok(
            "source.build",
            json!({"geometry":geometry(),"inline_stars":[
                {"x":0,"y":0,"mags":{"Roman_F062":25,"Roman_F106":22.5}}
            ]}),
        ),
        "source_artifact_id",
    );
    for sources in [json!([other, inline]), json!([from_csv, other])] {
        let scene = id(&e.ok("source.compose", json!({"sources":sources})), "source_artifact_id");
        assert!((ideal(&e, &scene, "F062") - 12.0).abs() < 0.01);
        assert!((ideal(&e, &scene, "Roman_F106") - 21.0).abs() < 0.01);
        let sim = e.ok(
            "simulate.scene",
            json!({"source":scene,"observations":[{"bandpass":"F062"},{"bandpass":"F106"}],
            "outputs":{"retain":[]},"render":{"kind":"ideal","output_zpt":25}}),
        );
        let sum = sim["result"]["stages"]["observations"][0]["summary"]["image_sum"].as_f64().unwrap();
        assert!((sum - 12.0).abs() < 0.01);
        assert!(sim["artifacts"].as_array().unwrap().is_empty());
    }
    let estimate = e.ok("system.estimate", json!({"operation":"source.catalog","request":csv}));
    assert_eq!(estimate["result"]["catalog_rows_retained"], 2);
}

#[test]
fn pixel_integration_handles_compact_profiles_and_off_frame_wings_without_renormalizing() {
    let e = Env::new("subpixel");
    for (radius, n, q) in [(1e-9, 2., 0.8), (0.003, 1., 1.), (0.1, 0.5, 0.3), (0.08, 4., 0.65), (0.9, 2., 0.5)] {
        for x in [50., 50.5, 49.41] {
            let src = e.ok(
                "source.catalog",
                json!({"geometry":geometry(),"rows":[
                    {"x":x,"y":x-10.,"r_eff_arcsec":radius*0.2,"q":q,"theta_deg":43,"n":n,"mags":{"g":25}}
                ]}),
            );
            let total = ideal(&e, &id(&src, "source_artifact_id"), "g");
            assert!((total - 1.).abs() < 0.003, "r={radius}, n={n}, q={q}, x={x}, flux={total}");
        }
    }
    let mut req = json!({"geometry":geometry(),"rows":[
        {"x":-0.5,"y":40,"mags":{"g":25},"r_eff_arcsec":0.2},
        {"x":-20,"y":5,"mags":{"g":15}},
        {"x":1e25,"y":0,"mags":{"g":25},"r_eff_arcsec":1}
    ]});
    let source = id(&e.ok("source.catalog", req.clone()), "source_artifact_id");
    assert!((ideal(&e, &source, "g") - 0.5).abs() < 0.001);
    req["outside"] = json!("error");
    assert_eq!(e.err("source.catalog", req.clone())["path"], "/rows/1");
    req["outside"] = json!("drop");
    assert_eq!(e.ok("source.catalog", req)["result"]["provenance"]["outside_dropped"], 2);
}

#[test]
fn only_discrete_sersic_sampling_needs_a_grid_or_an_in_frame_center() {
    let e = Env::new("gridless");
    let iso = e.fixture_isochrone();
    let mut req = json!({"geometry": geometry(), "offset_pixels": [-52,0],
        "population":{"isochrone":iso,"resolved":false,"normalization":{"kind":"total_mag","band":"LSST_i","value":18}},
        "spatial_model":{"kind":"sersic","n":1,"effective_radius":{"value":1000,"unit":"arcsec"}},
        "execution":{"seed":43,"max_grid_pixels":100}});
    let source = id(&e.ok("source.build", req.clone()), "source_artifact_id");
    let flux = ideal(&e, &source, "LSST_i");
    assert!(flux > 0. && flux < 1.);
    let sim = e.ok(
        "simulate.scene",
        json!({"source":source,"observations":[{"bandpass":"LSST_i"}],
        "render":{"kind":"ideal","output_zpt":25},"outputs":{"retain":[]}}),
    );
    assert_eq!(sim["result"]["stages"]["observations"][0]["summary"]["image_sum"], flux);
    req["population"]["resolved"] = json!(true);
    req["population"]["normalization"] = json!({"kind":"count","value":4});
    let validate = |v: &Value| e.err("system.validate", json!({"operation":"source.build","request":v}));
    assert_eq!(validate(&req)["path"], "/request/offset_pixels");
    req["offset_pixels"] = json!([0, 0]);
    assert_eq!(validate(&req)["code"], "RESOURCE_LIMIT");
    assert_eq!(e.err("source.build", req)["code"], "RESOURCE_LIMIT");
}

#[test]
fn scene_preflight_and_execution_check_bands_limits_and_shapes() {
    let e = Env::new("catalog-preflight");
    let mut req = json!({"geometry": geometry(), "rows":[
        {"x":0,"y":0,"mags":{"g":20}}, {"x":1,"y":1,"mags":{"r":19},"r_eff_arcsec":1}
    ]});
    let validate = |v: &Value| e.err("system.validate", json!({"operation":"source.catalog","request":v}));
    assert_eq!(validate(&req)["path"], "/request/rows/1/mags");
    req["rows"][1]["mags"] = json!({"g":19});
    req["rows"][1]["q"] = json!(0);
    assert_eq!(validate(&req)["path"], "/request/rows/1/q");
    req["rows"][1]["q"] = json!(1);
    req["execution"] = json!({"max_stars":1});
    assert_eq!(validate(&req)["code"], "RESOURCE_LIMIT");
    req.as_object_mut().unwrap().remove("execution");
    let sim = json!({"source":req,"observations":[{"bandpass":"i"}],"render":{"kind":"ideal"}});
    assert_eq!(
        e.err("system.validate", json!({"operation":"simulate.scene","request":sim}))["path"],
        "/request/observations/0/bandpass"
    );
    assert_eq!(e.err("simulate.scene", sim)["path"], "/observations/0/bandpass");
    assert_eq!(
        e.err("source.catalog", json!({"geometry":geometry(),"rows":[{"x":0,"y":0,"mags":{"F106":1,"Roman_F106":2}}]}))
            ["code"],
        "INVALID_PARAMETER"
    );
}

#[test]
fn offline_scene_example_writes_reproducible_rgb_without_retaining_artifacts() {
    let e = Env::new("scene-example");
    let mut req = artpop_service::ops::system::example("simulate.scene");
    req["outputs"]["directory"] = json!(e.path("out"));
    let validated = e.ok("system.validate", json!({"operation":"simulate.scene","request":req}));
    assert!(validated["result"]["notes"].as_array().unwrap().is_empty());
    assert!(!e.dir.join("out").exists());
    let a = e.ok("simulate.scene", req.clone());
    let diagnostics = &a["result"]["stages"]["rgb"]["diagnostics"];
    assert_eq!(diagnostics["auto_dynamic_range_applied"], true);
    assert!(diagnostics["resolved_q"].as_f64().unwrap() > 4.5);
    let bytes = std::fs::read(e.path("out/scene.png")).unwrap();
    assert!(bytes.starts_with(b"\x89PNG"));
    assert!(a["artifacts"].as_array().unwrap().is_empty());
    let catalog = id(&e.ok("source.catalog", req["source"].take()), "source_artifact_id");
    req["source"] = json!(catalog);
    req["outputs"]["overwrite"] = json!(true);
    e.ok("simulate.scene", req);
    assert_eq!(std::fs::read(e.path("out/scene.png")).unwrap(), bytes);
}

#[test]
fn psf_edge_warning_depends_on_point_signal_and_background_noise() {
    let e = Env::new("edge-warning");
    let psf = json!({"kind":"gaussian", "fwhm":{"value":3,"unit":"pixel"}, "width":5,"height":5});
    let instrument = json!({"kind":"instrumental","zero_points":{"g":25},"read_noise_electrons":5});
    for (mag, expected) in [(14, true), (28, false)] {
        let src = id(
            &e.ok("source.catalog", json!({"geometry":geometry(),"rows":[{"x":50,"y":40,"mags":{"g":mag}}]})),
            "source_artifact_id",
        );
        let obs = e.ok("observe.artificial",json!({"source":src,"instrument":instrument,"bandpass":"g","exposure_s":10,"psf":psf,"execution":{"seed":1}}));
        let sim = e.ok(
            "simulate.scene",
            json!({"source":src,"instrument":instrument,"observations":[{"bandpass":"g","exposure_s":10}],
            "render":{"kind":"artificial"},"psf":psf,"execution":{"seed":1}}),
        );
        for output in [obs, sim] {
            assert_eq!(
                output["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "PSF_EDGE_VISIBLE"),
                expected
            );
        }
    }
}

#[test]
fn adaptive_rgb_honors_explicit_settings_and_agrees_across_operations() {
    let e = Env::new("adaptive-rgb");
    let mut req = artpop_service::ops::system::example("simulate.scene");
    req["outputs"] = json!({"retain":["observations"],"rgb":{"auto_dynamic_range":true}});
    let run = e.ok("simulate.scene", req);
    let stages = &run["result"]["stages"];
    let bands: Vec<_> = stages["observations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| json!({"image":{"artifact_id":o["observation_artifact_id"]},"bandpass":o["bandpass"]}))
        .collect();
    let mut rgb = json!({"bands":bands,"preset":"galaxy","auto_dynamic_range":true});
    let tuned = e.ok("image.rgb", rgb.clone());
    for name in ["resolved_q", "resolved_stretch", "auto_dynamic_range_applied", "effective_scales"] {
        assert_eq!(tuned["result"]["diagnostics"][name], stages["rgb"]["diagnostics"][name], "{name}");
    }
    rgb["q"] = json!(6.5);
    let manual = e.ok("image.rgb", rgb.clone());
    assert_eq!(manual["result"]["diagnostics"]["resolved_q"], 6.5);
    assert_eq!(manual["result"]["diagnostics"]["auto_dynamic_range_applied"], false);
    rgb.as_object_mut().unwrap().remove("q");
    rgb["stretch"] = json!(4.0);
    let manual = e.ok("image.rgb", rgb);
    assert_eq!(manual["result"]["diagnostics"]["resolved_stretch"], 4.);
    assert_eq!(manual["result"]["diagnostics"]["auto_dynamic_range_applied"], false);
}

#[test]
fn catalog_flux_is_integrated_in_legacy_coordinates_and_survives_composition() {
    let e = Env::new("legacy-integration");
    let mut g = geometry();
    g["coordinates"] = json!("artpop-0.1.2");
    let mut catalog = json!({"geometry":g,"rows":[
        {"x":50,"y":40,"mags":{"r":25,"R":22.5},"n":4,"r_eff_arcsec":0.2}
    ]});
    let src = id(&e.ok("source.catalog", catalog.clone()), "source_artifact_id");
    let flux = ideal(&e, &src, "r");
    assert!((flux - 1.).abs() < 0.003, "{flux}");
    assert!((ideal(&e, &src, "R") / flux - 10.).abs() < 1e-10);
    let composed = id(&e.ok("source.compose", json!({"sources":[src,src]})), "source_artifact_id");
    assert!((ideal(&e, &composed, "r") - flux * 2.).abs() < 1e-10);
    catalog["rows"][0]["q"] = json!(0.0001);
    assert_eq!(e.err("source.catalog", catalog)["path"], "/rows/0/q");

    let point = |mags: Value| id(&e.ok("source.catalog", json!({"geometry":g,"rows":[{"x":50,"y":40,"mags":mags}]})), "source_artifact_id");
    let err = e.err("source.compose", json!({"sources":[point(json!({"r":25})),point(json!({"R":25}))]}));
    assert_eq!(err["code"], "MODEL_ALIGNMENT");
}

#[test]
fn scenes_enforce_combined_image_memory_and_stored_catalog_limits() {
    let e = Env::new("scene-aggregate");
    let catalog = json!({"geometry":{"width":256,"height":256,"pixel_scale_arcsec":1},"rows":[
        {"x":100,"y":100,"mags":{"r":20,"i":21}},{"x":90,"y":90,"r_eff_arcsec":2,"mags":{"r":21,"i":22}}
    ]});
    let src = id(&e.ok("source.catalog", catalog.clone()), "source_artifact_id");
    for (source, limits) in [
        (catalog, json!({"max_memory_bytes":600000})),
        (json!(src), json!({"max_stars":1})),
        (json!(src), json!({"max_memory_bytes":32768})),
    ] {
        let req = json!({"source":source,"observations":[{"bandpass":"r"},{"bandpass":"i"}],
            "render":{"kind":"ideal"},"outputs":{"retain":[]},"execution":limits});
        let err = e.err("system.validate",json!({"operation":"simulate.scene","request":req}));
        assert_eq!(err["code"], "RESOURCE_LIMIT");
        assert_eq!(e.err("simulate.scene", req)["code"], "RESOURCE_LIMIT");
    }
}

#[test]
fn stored_recipe_limits_count_stars_before_clipping() {
    let e = Env::new("replay-limit");
    let iso = e.fixture_isochrone();
    let source = e.ok("source.build", json!({
        "population":{"isochrone":iso,"normalization":{"kind":"count","value":1000}},
        "geometry":geometry(), "outside":"drop",
        "spatial_model":{"kind":"plummer","scale_radius":{"value":100,"unit":"arcsec"}},
        "execution":{"seed":34}
    }));
    assert!(source["result"]["num_stars"].as_u64().unwrap() < 100);
    let sim = json!({"source":id(&source, "source_artifact_id"),"observations":[{"bandpass":"LSST_g"}],
        "render":{"kind":"ideal"},"outputs":{"retain":[]},"execution":{"max_stars":100}});
    let err = e.err("system.validate", json!({"operation":"simulate.scene","request":sim}));
    assert_eq!(err["code"], "RESOURCE_LIMIT");
    assert_eq!(e.err("simulate.scene", sim)["path"], "/source/artifact_id");
}
