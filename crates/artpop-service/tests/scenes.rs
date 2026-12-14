//! End-to-end catalog photometry, sampling, composition and preflight.
mod common;

use common::{Env, id};
use serde_json::{Value, json};

fn geometry() -> Value {
    json!({"width": 101, "height": 81, "pixel_scale_arcsec": 0.2})
}

fn ideal(e: &Env, source: &str, band: &str) -> f64 {
    e.ok("observe.ideal", json!({"source":source,"bandpass":band,"output_zpt":25.0}))["result"]["image_sum"].as_f64().unwrap()
}

#[test]
fn observed_photometry_survives_csv_inline_composition_and_rendering_in_both_orders() {
    let e = Env::new("catalog");
    let rows = json!([
        {"type":"point_source","x_pixel": 10, "y_pixel": 20, "apparent_magnitudes":{"F062":25,"F106":22.5}},
        {"type":"sersic","x_pixel": 51.1, "y_pixel": 40.3, "apparent_magnitudes":{"F106":25,"F062":22.5}, "half_light_radius_arcsec":0.3,"sersic_index":1,"axis_ratio":0.7,"position_angle_deg":30}
    ]);
    let result = e.ok("source.catalog", json!({"geometry":geometry(),"sources":rows}));
    assert_eq!(result["artifacts"].as_array().unwrap().len(), 1);
    assert_eq!(result["result"]["num_stars"], 1);
    assert_eq!(result["result"]["num_smooth_components"], 1);
    let inline = id(&result, "source_artifact_id");
    let path = e.write("objects.csv", "type,x_pixel,y_pixel,blue,red,half_light_radius_arcsec,sersic_index,axis_ratio,position_angle_deg,z\npoint_source,10,20,25,22.5,0,0,0,0,0\nsersic,51.1,40.3,22.5,25,0.3,1,0.7,30,1.1\n");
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
                {"x_pixel":0,"y_pixel":0,"apparent_magnitudes":{"Roman_F062":25,"Roman_F106":22.5}}
            ]}),
        ),
        "source_artifact_id",
    );
    for sources in [json!([other, inline]), json!([from_csv, other])] {
        let scene = id(&e.ok("source.compose", json!({"sources":sources})), "source_artifact_id");
        assert!((ideal(&e, &scene, "F062") - 12.0).abs() < 0.01);
        assert!((ideal(&e, &scene, "Roman_F106") - 21.0).abs() < 0.01);
        let sim = e.ok(
            "simulate",
            json!({"source_artifact_id":scene,"observations":[{"bandpass":"F062"},{"bandpass":"F106"}],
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
                json!({"geometry":geometry(),"sources":[
                    {"type":"sersic","x_pixel":x,"y_pixel":x-10.,"half_light_radius_arcsec":radius*0.2,"axis_ratio":q,"position_angle_deg":43,"sersic_index":n,"apparent_magnitudes":{"g":25}}
                ]}),
            );
            let total = ideal(&e, &id(&src, "source_artifact_id"), "g");
            assert!((total - 1.).abs() < 0.003, "r={radius}, n={n}, q={q}, x={x}, flux={total}");
        }
    }
    let mut req = json!({"geometry":geometry(),"sources":[
        {"type":"sersic","x_pixel":-0.5,"y_pixel":40,"apparent_magnitudes":{"g":25},"half_light_radius_arcsec":0.2},
        {"type":"point_source","x_pixel":-20,"y_pixel":5,"apparent_magnitudes":{"g":15}},
        {"type":"sersic","x_pixel":1e25,"y_pixel":0,"apparent_magnitudes":{"g":25},"half_light_radius_arcsec":1}
    ]});
    let source = id(&e.ok("source.catalog", req.clone()), "source_artifact_id");
    assert!((ideal(&e, &source, "g") - 0.5).abs() < 0.001);
    req["outside"] = json!("error");
    assert_eq!(e.err("source.catalog", req.clone())["path"], "/sources/1");
    req["outside"] = json!("drop");
    assert_eq!(e.ok("source.catalog", req)["result"]["provenance"]["outside_dropped"], 2);
}

#[test]
fn only_discrete_sersic_sampling_needs_a_grid_or_an_in_frame_center() {
    let e = Env::new("gridless");
    let iso = e.fixture_isochrone();
    let mut req = json!({"geometry": geometry(), "offset_pixels": [-52,0],
        "population":{"isochrone":iso,"resolved":false,"normalization":{"kind":"total_mag","band":"LSST_i","value":18}},
        "spatial_model":{"kind":"sersic","sersic_index":1,"effective_radius":{"value":1000,"unit":"arcsec"}},
        "execution":{"seed":43,"max_grid_pixels":100}});
    let source = id(&e.ok("source.build", req.clone()), "source_artifact_id");
    let flux = ideal(&e, &source, "LSST_i");
    assert!(flux > 0. && flux < 1.);
    let sim = e.ok(
        "simulate",
        json!({"source_artifact_id":source,"observations":[{"bandpass":"LSST_i"}],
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
    let mut req = json!({"geometry": geometry(), "sources":[
        {"type":"point_source","x_pixel":0,"y_pixel":0,"apparent_magnitudes":{"g":20}}, {"type":"sersic","x_pixel":1,"y_pixel":1,"apparent_magnitudes":{"r":19},"half_light_radius_arcsec":1}
    ]});
    let validate = |v: &Value| e.err("system.validate", json!({"operation":"source.catalog","request":v}));
    assert_eq!(validate(&req)["path"], "/request/sources/1/apparent_magnitudes");
    req["sources"][1]["apparent_magnitudes"] = json!({"g":19});
    req["sources"][1]["axis_ratio"] = json!(0);
    assert_eq!(validate(&req)["path"], "/request/sources/1/axis_ratio");
    req["sources"][1]["axis_ratio"] = json!(1);
    req["execution"] = json!({"max_stars":1});
    assert_eq!(validate(&req)["code"], "RESOURCE_LIMIT");
    req.as_object_mut().unwrap().remove("execution");
    let sim = json!({"catalog":req,"observations":[{"bandpass":"i"}],"render":{"kind":"ideal"}});
    assert_eq!(e.err("system.validate", json!({"operation":"simulate","request":sim}))["path"], "/request/observations/0/bandpass");
    assert_eq!(e.err("simulate", sim)["path"], "/observations/0/bandpass");
    assert_eq!(
        e.err(
            "source.catalog",
            json!({"geometry":geometry(),"sources":[{"type":"point_source","x_pixel":0,"y_pixel":0,"apparent_magnitudes":{"F106":1,"Roman_F106":2}}]})
        )["code"],
        "INVALID_PARAMETER"
    );
}

#[test]
fn offline_scene_example_writes_reproducible_rgb_without_retaining_artifacts() {
    let e = Env::new("scene-example");
    let mut req = artpop_service::ops::system::example("simulate");
    req["outputs"]["directory"] = json!(e.path("out"));
    let validated = e.ok("system.validate", json!({"operation":"simulate","request":req}));
    assert!(validated["result"]["notes"].as_array().unwrap().is_empty());
    assert!(!e.dir.join("out").exists());
    let a = e.ok("simulate", req.clone());
    let diagnostics = &a["result"]["stages"]["rgb"]["diagnostics"];
    assert_eq!(diagnostics["auto_dynamic_range_applied"], true);
    assert!(diagnostics["resolved_q"].as_f64().unwrap() > 4.5);
    let bytes = std::fs::read(e.path("out/scene.png")).unwrap();
    assert!(bytes.starts_with(b"\x89PNG"));
    assert!(a["artifacts"].as_array().unwrap().is_empty());
    let catalog = id(&e.ok("source.catalog", req.as_object_mut().unwrap().remove("catalog").unwrap()), "source_artifact_id");
    req["source_artifact_id"] = json!(catalog);
    req["outputs"]["overwrite"] = json!(true);
    e.ok("simulate", req);
    assert_eq!(std::fs::read(e.path("out/scene.png")).unwrap(), bytes);
}

#[test]
fn psf_edge_warning_depends_on_point_signal_and_background_noise() {
    let e = Env::new("edge-warning");
    let psf = json!({"kind":"gaussian", "fwhm":{"value":3,"unit":"pixel"}, "width":5,"height":5});
    let instrument = json!({"kind":"instrumental","zero_points":{"g":25},"read_noise_electrons":5});
    for (mag, expected) in [(14, true), (28, false)] {
        let src = id(
            &e.ok(
                "source.catalog",
                json!({"geometry":geometry(),"sources":[{"type":"point_source","x_pixel":50,"y_pixel":40,"apparent_magnitudes":{"g":mag}}]}),
            ),
            "source_artifact_id",
        );
        let obs = e.ok("observe.artificial", json!({"source":src,"instrument":instrument,"bandpass":"g","exposure_s":10,"psf":psf,"execution":{"seed":1}}));
        let sim = e.ok(
            "simulate",
            json!({"source_artifact_id":src,"instrument":instrument,"observations":[{"bandpass":"g","exposure_s":10}],
            "render":{"kind":"artificial"},"psf":psf,"execution":{"seed":1}}),
        );
        for output in [obs, sim] {
            assert_eq!(output["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "PSF_EDGE_VISIBLE"), expected);
        }
    }
}

#[test]
fn adaptive_rgb_honors_explicit_settings_and_agrees_across_operations() {
    let e = Env::new("adaptive-rgb");
    let mut req = artpop_service::ops::system::example("simulate");
    req["outputs"] = json!({"retain":["observations"],"rgb":{"auto_dynamic_range":true}});
    let run = e.ok("simulate", req);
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
    rgb["asinh_softening"] = json!(6.5);
    let manual = e.ok("image.rgb", rgb.clone());
    assert_eq!(manual["result"]["diagnostics"]["resolved_q"], 6.5);
    assert_eq!(manual["result"]["diagnostics"]["auto_dynamic_range_applied"], false);
    rgb.as_object_mut().unwrap().remove("asinh_softening");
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
    let mut catalog = json!({"geometry":g,"sources":[
        {"type":"sersic","x_pixel":50,"y_pixel":40,"apparent_magnitudes":{"r":25,"R":22.5},"sersic_index":4,"half_light_radius_arcsec":0.2}
    ]});
    let src = id(&e.ok("source.catalog", catalog.clone()), "source_artifact_id");
    let flux = ideal(&e, &src, "r");
    assert!((flux - 1.).abs() < 0.003, "{flux}");
    assert!((ideal(&e, &src, "R") / flux - 10.).abs() < 1e-10);
    let composed = id(&e.ok("source.compose", json!({"sources":[src,src]})), "source_artifact_id");
    assert!((ideal(&e, &composed, "r") - flux * 2.).abs() < 1e-10);
    catalog["sources"][0]["axis_ratio"] = json!(0.0001);
    assert_eq!(e.err("source.catalog", catalog)["path"], "/sources/0/axis_ratio");

    let point = |mags: Value| {
        id(
            &e.ok("source.catalog", json!({"geometry":g,"sources":[{"type":"point_source","x_pixel":50,"y_pixel":40,"apparent_magnitudes":mags}]})),
            "source_artifact_id",
        )
    };
    let err = e.err("source.compose", json!({"sources":[point(json!({"r":25})),point(json!({"R":25}))]}));
    assert_eq!(err["code"], "MODEL_ALIGNMENT");
}

#[test]
fn scenes_enforce_combined_image_memory_and_stored_catalog_limits() {
    let e = Env::new("scene-aggregate");
    let catalog = json!({"geometry":{"width":256,"height":256,"pixel_scale_arcsec":1},"sources":[
        {"type":"point_source","x_pixel":100,"y_pixel":100,"apparent_magnitudes":{"r":20,"i":21}},{"type":"sersic","x_pixel":90,"y_pixel":90,"half_light_radius_arcsec":2,"apparent_magnitudes":{"r":21,"i":22}}
    ]});
    let src = id(&e.ok("source.catalog", catalog.clone()), "source_artifact_id");
    for (source, limits) in
        [(catalog, json!({"max_memory_bytes":600000})), (json!(src), json!({"max_stars":1})), (json!(src), json!({"max_memory_bytes":32768}))]
    {
        let req = json!({(if source.is_string() {"source_artifact_id"} else {"catalog"}):source,"observations":[{"bandpass":"r"},{"bandpass":"i"}],
            "render":{"kind":"ideal"},"outputs":{"retain":[]},"execution":limits});
        let err = e.err("system.validate", json!({"operation":"simulate","request":req}));
        assert_eq!(err["code"], "RESOURCE_LIMIT");
        assert_eq!(e.err("simulate", req)["code"], "RESOURCE_LIMIT");
    }
}

#[test]
fn stored_recipe_limits_count_stars_before_clipping() {
    let e = Env::new("replay-limit");
    let iso = e.fixture_isochrone();
    let source = e.ok(
        "source.build",
        json!({
            "population":{"isochrone":iso,"normalization":{"kind":"count","value":1000}},
            "geometry":geometry(), "outside":"drop",
            "spatial_model":{"kind":"plummer","scale_radius":{"value":100,"unit":"arcsec"}},
            "execution":{"seed":34}
        }),
    );
    assert!(source["result"]["num_stars"].as_u64().unwrap() < 100);
    let sim = json!({"source_artifact_id":id(&source, "source_artifact_id"),"observations":[{"bandpass":"LSST_g"}],
        "render":{"kind":"ideal"},"outputs":{"retain":[]},"execution":{"max_stars":100}});
    let err = e.err("system.validate", json!({"operation":"simulate","request":sim}));
    assert_eq!(err["code"], "RESOURCE_LIMIT");
    assert_eq!(e.err("simulate", sim.clone())["path"], "/source_artifact_id");
    let mut direct = json!({"source":sim["source_artifact_id"],"bandpass":"LSST_g","execution":{"max_stars":100,"seed":32}});
    assert_eq!(e.err("observe.ideal", direct.clone())["code"], "RESOURCE_LIMIT");
    direct["instrument"] = json!({"kind":"instrumental","zero_points":{"LSST_g":25}});
    direct["exposure_s"] = json!(100);
    for errors in [true, false] {
        direct["include_magnitude_errors"] = json!(errors);
        assert_eq!(e.err("observe.artificial", direct.clone())["code"], "RESOURCE_LIMIT");
    }
}

#[test]
fn simulation_plans_sampling_grids_before_loading_or_rendering() {
    let e = Env::new("grid-plan");
    let iso = e.fixture_isochrone();
    let grid = id(&e.ok("spatial.grid-build", json!({"width":17,"height":17,"model":{"kind":"constant","amplitude":1}})), "spatial_grid_artifact_id");
    let mut req = json!({
        "population":{"isochrone":iso,"normalization":{"kind":"count","value":1000},"distance":{"value":5,"unit":"Mpc"},"mag_limit":{"magnitude":55,"band":"LSST_i"}},
        "source":{"geometry":{"width":63,"height":63,"pixel_scale_arcsec":0.2},"spatial_model":{"kind":"sersic","sersic_index":1,"effective_radius":{"value":250,"unit":"pc"}}},
        "observations":[{"bandpass":"LSST_i"}],"render":{"kind":"ideal"},"execution":{"seed":100}
    });
    let estimate = |q: &Value| e.ok("system.estimate", json!({"operation":"simulate","request":q}))["result"].clone();
    let limited = |q: &Value| {
        for op in ["system.validate", "system.estimate"] {
            assert_eq!(e.err(op, json!({"operation":"simulate","request":q}))["code"], "RESOURCE_LIMIT");
        }
        assert_eq!(e.err("simulate", q.clone())["code"], "RESOURCE_LIMIT");
    };
    let plan = estimate(&req);
    assert_eq!(plan["framing"]["scale_crosses_edge"], true);
    assert_eq!(plan["framing"]["subpixel_scale"], false);
    let side = plan["spatial_model"]["grid_side"].as_u64().unwrap();
    assert!(plan["working_grid_bytes"].as_u64().unwrap() > 16 * side * side);
    req["execution"]["max_memory_bytes"] = json!(1048576);
    limited(&req);
    req["source"]["spatial_model"]["effective_radius"]["value"] = json!(0.5);
    let small = estimate(&req);
    assert_eq!(small["framing"]["scale_crosses_edge"], false);
    assert_eq!(small["framing"]["subpixel_scale"], true);
    req["source"]["spatial_model"]["effective_radius"]["value"] = json!(16);
    for model in [req["source"]["spatial_model"].clone(), json!({"kind":"grid","grid":grid})] {
        req["source"]["spatial_model"] = model;
        req["execution"] = json!({"seed":100});
        let stored = id(&e.ok("simulate", req.clone()), "source_artifact_id");
        req["execution"]["max_grid_pixels"] = json!(100);
        limited(&req);
        let replay = json!({"source_artifact_id":stored,"observations":req["observations"],"render":req["render"],"execution":req["execution"]});
        limited(&replay);
        assert_eq!(e.err("observe.ideal", json!({"source":stored,"bandpass":"LSST_i","execution":req["execution"]}))["code"], "RESOURCE_LIMIT");
    }
    req["source"]["spatial_model"] = json!({"kind":"sersic","sersic_index":1,"effective_radius":{"value":250,"unit":"pc"}});
    req["population"]["mag_limit"]["magnitude"] = json!(-100);
    assert_eq!(estimate(&req)["working_grid_bytes"], 0);
    e.ok("simulate", req.clone());
    req["population"]["isochrone"] = json!({"kind":"mist","photometric_systems":["LSST"],"feh":-1.25,"log_age_yr":10.});
    let cold = estimate(&req);
    assert_eq!(cold["grid_conditional_on_resolved_stars"], true);
    assert_eq!(cold["working_grid_bytes"], plan["working_grid_bytes"]);
}

#[test]
fn smooth_spiral_flux_respects_subpixel_phase_and_frame_clipping() {
    let e = Env::new("spiral-phase");
    let evaluated = e.ok(
        "spatial.evaluate",
        json!({
            "model":{"kind":"spiral","x_pixel":0,"y_pixel":0,"amplitude":1,"scale_radius_pixels":10,
                     "arms":2, "pitch_deg":18, "arm_contrast":0, "ellipticity":0, "position_angle_rad":0, "num_scale_radii":5},
            "x_pixels":[49,50],"y_pixels":[0,0]
        }),
    );
    let values = &evaluated["result"]["values"];
    assert!(values[0].as_f64().unwrap() > 0.);
    assert_eq!(values[1], 0.);

    let iso = e.fixture_isochrone();
    let flux = |size: usize, r: f64, offset: f64| {
        let src = e.ok(
            "source.build",
            json!({
                "population":{"isochrone":iso,"resolved":false,"normalization":{"kind":"total_mag","band":"LSST_i","value":25}},
                "geometry":{"width":size,"height":size,"pixel_scale_arcsec":1.},
                "spatial_model":{"kind":"spiral","scale_radius":{"value":r,"unit":"arcsec"}},
                "offset_pixels":[offset,0.],"execution":{"seed":1}
            }),
        );
        ideal(&e, &id(&src, "source_artifact_id"), "LSST_i")
    };
    for scale in [0.25, 1.5] {
        for (size, offset) in [(63, 0.), (64, 0.), (63, 0.3)] {
            let f = flux(size, scale, offset);
            assert!((f - 1.).abs() < 1e-8, "scale={scale} size={size} offset={offset} flux={f}");
        }
        let clipped = flux(63, scale, 31.5);
        assert!(clipped > 0. && clipped < 1.);
    }
}
