//! Agent workflow tests (VALIDATION_PLAN §5) through the service layer.

mod common;

use common::{Env, id, seed, synthetic_mist};
use serde_json::{Value, json};

#[test]
fn offline_end_to_end_from_bundled_data_to_fits_and_png() {
    let e = Env::new("offline");
    let f = e.ok("filters.list", json!({ "systems": ["LSST"] }));
    assert_eq!(f["result"]["filter_count"], 6);
    let iso = e.fixture_isochrone();
    let pop = id(&e.ok("population.build", json!({ "isochrone": { "artifact_id": iso }, "normalization": { "kind": "current_mass", "value": 2e4 }, "distance": { "value": 3, "unit": "Mpc" }, "mag_limit": { "magnitude": 27, "band": "LSST_i" }, "execution": seed("0000000000000101") })), "population_artifact_id");
    let src = e.ok("source.build", json!({ "population": { "artifact_id": pop }, "spatial_model": { "kind": "sersic", "effective_radius": { "value": 30, "unit": "pc" }, "sersic_index": 0.8, "ellipticity": 0.3, "position_angle": { "value": 45, "unit": "deg" } }, "geometry": { "width": 151, "height": 121, "pixel_scale_arcsec": 0.2 }, "execution": seed("0000000000000102") }));
    let sid = id(&src, "source_artifact_id");
    assert_eq!(src["result"]["smooth_components"].as_array().unwrap().len(), 1, "cutoff population carries smooth light");
    let psf = id(
        &e.ok("psf.build", json!({ "kind": "moffat", "fwhm": { "value": 0.7, "unit": "arcsec" }, "pixel_scale_arcsec": 0.2, "width": 25, "height": 25 })),
        "psf_artifact_id",
    );
    let obs = e.ok("observe.ideal", json!({ "source": { "artifact_id": sid }, "bandpass": "LSST_i", "psf": { "artifact_id": psf } }));
    let oid = id(&obs, "observation_artifact_id");
    // Total flux = deposited stars + captured smooth light (wrap conserves flux).
    let smooth = obs["result"]["smooth_components"][0]["captured_in_frame"].as_f64().unwrap();
    let stars = obs["result"]["histogram"]["deposited_signal"].as_f64().unwrap();
    let total = obs["result"]["image_sum"].as_f64().unwrap();
    assert!((total / (stars + smooth) - 1.0).abs() < 1e-9);
    let fits = e.path("out/i.fits");
    e.ok("artifact.export", json!({ "artifact_id": oid, "destination": fits, "format": "fits" }));
    let back = artpop_io::fits::read_image(std::path::Path::new(&fits), None, None).unwrap();
    assert_eq!((back.image.width, back.image.height), (151, 121));
    assert!(back.cards.iter().any(|c| c.starts_with("BANDPASS=") && c.contains("'LSST_i ")), "{:?}", back.cards);
    let pv = id(&e.ok("image.preview", json!({ "image": { "artifact_id": oid } })), "preview_artifact_id");
    let png = e.path("out/i.png");
    e.ok("artifact.export", json!({ "artifact_id": pv, "destination": png, "format": "png" }));
    assert_eq!(&std::fs::read(&png).unwrap()[1..4], b"PNG");
    // Exports never overwrite silently.
    assert_eq!(e.err("artifact.export", json!({ "artifact_id": oid, "destination": fits, "format": "fits" }))["path"], "/destination");
}

#[test]
fn missing_mist_data_is_typed_and_recoverable() {
    let e = Env::new("missing");
    // Default version is now 2.5; verify typed DATA_MISSING + v2.5 fetch_request.
    let err25 = e.err("isochrone.mist", json!({ "log_age_yr": 9.0, "feh": 0.0, "photometric_systems": ["LSST"] }));
    assert_eq!(err25["code"], "DATA_MISSING");
    assert_eq!(err25["details"]["version"], "2.5");
    assert_eq!(err25["details"]["fetch_request"]["operation"], "data.fetch");
    for alpha in [0.0, 0.2] {
        let mist = json!({"log_age_yr":10.0,"feh":-1.25,"alpha_enhancement":alpha,"photometric_systems":["LSST"]});
        let err = e.err("isochrone.mist", mist);
        let fetch = &err["details"]["fetch_request"]["request"];
        assert_eq!(fetch["alpha_enhancements"], json!([alpha]));
        assert_eq!(fetch["feh_values"], json!([-1.25]));
        assert_eq!(err["details"]["missing_feh_alpha"], json!([[-1.25, alpha]]));
    }
    // MIST v1.2 import, selection, and tamper detection still work when version="1.2".
    let req = json!({ "version": "1.2", "log_age_yr": 9.0, "feh": 0.0, "photometric_systems": ["LSST"] });
    let err = e.err("isochrone.mist", req.clone());
    assert_eq!(err["code"], "DATA_MISSING");
    assert_eq!(err["details"]["fetch_request"]["operation"], "data.fetch");
    let dir = "MIST_v1.2_vvcrit0.4_LSST";
    for feh in artpop_core::mist::feh_grid() {
        e.write(&format!("grid/{dir}/{}", artpop_core::mist::file_name(feh, 0.4, "LSST")), &synthetic_mist(feh, 0.4, &[8.95, 9.0], 0.0));
    }
    e.ok("data.import", json!({ "path": e.path(&format!("grid/{dir}")) }));
    let ok = e.ok("isochrone.mist", req);
    assert_eq!(ok["result"]["rows"], 4);
    assert_eq!(ok["provenance"]["data_manifest_ids"].as_array().unwrap().len(), 1);
    // After importing v1.2 LSST, a default (v2.5) `isochrone.mist` error surfaces the existing v1.2 dataset hint.
    let v25_hint = e.err("isochrone.mist", json!({ "log_age_yr": 9.0, "feh": 0.0, "photometric_systems": ["LSST"] }));
    assert_eq!(v25_hint["code"], "DATA_MISSING");
    assert_eq!(v25_hint["details"]["existing_v1_2_dataset"], "mist-v1.2-vvcrit0.4-LSST");
    // Tampering is detected on read.
    let f = e.path(&format!("grid/{dir}/{}", artpop_core::mist::file_name(0.0, 0.4, "LSST")));
    std::fs::write(&f, std::fs::read_to_string(&f).unwrap().replace("0.2511", "0.2512")).unwrap();
    assert_eq!(e.err("isochrone.mist", json!({ "version": "1.2", "log_age_yr": 9.0, "feh": 0.0, "photometric_systems": ["LSST"] }))["code"], "DATA_CORRUPT");
    let v = e.ok("data.verify", json!({ "dataset_id": "mist-v1.2-vvcrit0.4-LSST" }));
    assert_eq!(v["result"]["corrupt"].as_array().unwrap().len(), 1);
}

#[test]
fn mist_v2_5_roman_alpha_enhanced_and_2d_interpolation() {
    let e = Env::new("mist-v25");
    let synth_roman_v25 = |feh: f64, afe: f64, rot: f64| -> String {
        let mut s = format!(
            "# MIST version number  = 2.5\n\
             # MESA revision number =    11701\n\
             # photometric system   = Roman (AB)\n\
             # ----\n\
             #  Yinit        Zinit   [Fe/H]   [a/Fe]  v/vcrit\n\
             # 0.2582  7.07035E-03  {feh:7.2}  {afe:7.2}  {rot:6.2}\n\
             # ----\n\
             # number of isochrones = 1\n\
             # extinction:   Av, Rv =  0.000 0.000\n\
             # ----\n\
             # number of EEPs, cols = 3 16\n\
             # 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16\n\
             # EEP log10_isochrone_age_yr initial_mass star_mass log_Teff log_R log_g log_L [Fe/H]_init [Fe/H] Roman_F062 Roman_F106 Roman_F158 Roman_F184 Roman_F213 phase\n"
        );
        for (i, m) in [0.5, 0.8, 1.0].iter().enumerate() {
            let base = 10.0 + feh * 2.0 + afe * 5.0 - *m;
            s.push_str(&format!(
                "{} 10.0 {m} {m} 3.7 0.0 4.5 0.0 {feh} {feh} {} {} {} {} {} 0\n",
                200 + i,
                base + 0.5,
                base + 0.2,
                base,
                base - 0.1,
                base - 0.2
            ));
        }
        s
    };
    let dir = "MIST_v2.5_Roman";
    for &feh in &[-1.75, -1.50] {
        for &afe in &[0.2, 0.4] {
            let fname = artpop_core::mist::file_name_for(artpop_core::mist::MistVersion::V2_5, feh, afe, 0.4, "Roman");
            e.write(&format!("grid/{dir}/{fname}"), &synth_roman_v25(feh, afe, 0.4));
        }
    }
    let imp = e.ok("data.import", json!({ "path": e.path(&format!("grid/{dir}")) }));
    assert_eq!(imp["result"]["dataset_id"], "mist-v2.5-Roman");
    assert_eq!(imp["result"]["version"], "2.5");
    assert_eq!(imp["result"]["alpha_enhancements"], json!([0.2, 0.4]));

    // 1. Exact on-grid alpha-enhanced Roman AB (defaults to version="2.5", includes F213, zero ROMAN_WFIRST_ALIAS warning).
    let on = e
        .ok("isochrone.mist", json!({ "log_age_yr": 10.0, "feh": -1.5, "alpha_enhancement": 0.4, "photometric_systems": ["Roman"], "magnitude_system": "AB" }));
    assert_eq!(on["result"]["magnitude_system"], "AB");
    assert!(on["result"]["filters"].as_array().unwrap().contains(&json!("Roman_F213")));
    assert!(!on["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "ROMAN_WFIRST_ALIAS"));

    // 2. 2D bilinear interpolation at off-grid ([Fe/H] = -1.625, [a/Fe] = +0.3).
    let interp = e.ok(
        "isochrone.mist",
        json!({ "log_age_yr": 10.0, "feh": -1.625, "alpha_enhancement": 0.3, "photometric_systems": ["Roman"], "magnitude_system": "AB" }),
    );
    let iso_id = id(&interp, "isochrone_artifact_id");
    let q = e.ok("isochrone.inspect", json!({ "artifact_id": iso_id, "columns": ["Roman_F158"] }));
    let got = q["result"]["page"]["rows"][0][0].as_f64().unwrap();
    let want = 10.0 + (-1.625) * 2.0 + 0.3 * 5.0 - 0.5;
    assert!((got - want).abs() < 1e-12, "2D bilinear interp got={got} want={want}");

    // 3. Omitted Dotter et al. (2026) corner [Fe/H]=+0.50, [a/Fe]=+0.60 is cleanly rejected.
    let bad = e.err("isochrone.mist", json!({ "log_age_yr": 10.0, "feh": 0.5, "alpha_enhancement": 0.6, "photometric_systems": ["Roman"] }));
    assert_eq!(bad["code"], "OUT_OF_DOMAIN");

    // 4. Direct `isochrone.import` format=mist works on a single MIST v2.5 file.
    let one_file = e.path(&format!("grid/{dir}/{}", artpop_core::mist::file_name_for(artpop_core::mist::MistVersion::V2_5, -1.5, 0.4, 0.4, "Roman")));
    let direct = e.ok("isochrone.import", json!({ "format": "mist", "path": one_file, "log_age_yr": 10.0 }));
    assert_eq!(direct["result"]["magnitude_system"], "AB");
    assert!(direct["result"]["filters"].as_array().unwrap().contains(&json!("Roman_F062")));

    // 5. Partial v2.5 slice returns actionable DATA_MISSING with missing [a/Fe] + fetch_request.
    let miss_slice = e.err("isochrone.mist", json!({ "log_age_yr": 10.0, "feh": -1.5, "alpha_enhancement": 0.0, "photometric_systems": ["Roman"] }));
    assert_eq!(miss_slice["code"], "DATA_MISSING");
    assert_eq!(miss_slice["details"]["missing_alpha_enhancements"], json!([0.0]));

    assert_eq!(miss_slice["details"]["fetch_request"]["request"]["feh_values"], json!([-1.5]));
    // 6. Roman_F* does NOT silently borrow 2018 WFIRST R062 Vega zero points on AB->Vega conversion.
    let bad_vega = e.err(
        "isochrone.mist",
        json!({ "log_age_yr": 10.0, "feh": -1.5, "alpha_enhancement": 0.4, "photometric_systems": ["Roman"], "magnitude_system": "Vega" }),
    );
    assert_eq!(bad_vega["code"], "MISSING_ZEROPOINT");

    // 6b. Official 15-point MIST v2.5 [Fe/H] grid (no -2.75/-2.25) marks complete=true and interpolates at [Fe/H] = -2.3.
    let full_dir = "MIST_v2.5_LSST";
    for &feh in &[-4.0, -3.5, -3.0, -2.5, -2.0, -1.75, -1.5, -1.25, -1.0, -0.75, -0.5, -0.25, 0.0, 0.25, 0.5] {
        for &afe in &[0.0, 0.4] {
            let fname = artpop_core::mist::file_name_for(artpop_core::mist::MistVersion::V2_5, feh, afe, 0.4, "LSST");
            let mut s = format!(
                "# MIST version number  = 2.5\n\
                 # MESA revision number =    11701\n\
                 # photometric system   = LSST (AB)\n\
                 # ----\n\
                 #  Yinit        Zinit   [Fe/H]   [a/Fe]  v/vcrit\n\
                 # 0.2582  7.07035E-03  {feh:7.2}  {afe:7.2}    0.40\n\
                 # ----\n\
                 # number of isochrones = 1\n\
                 # extinction:   Av, Rv =  0.000 0.000\n\
                 # ----\n\
                 # number of EEPs, cols = 3 14\n\
                 # 1 2 3 4 5 6 7 8 9 10 11 12 13 14\n\
                 # EEP log10_isochrone_age_yr initial_mass star_mass log_Teff log_R log_g log_L [Fe/H]_init [Fe/H] LSST_g LSST_r LSST_i phase\n"
            );
            for (i, m) in [0.5, 0.8, 1.0].iter().enumerate() {
                let base = 10.0 + feh * 2.0 + afe * 5.0 - *m;
                s.push_str(&format!("{} 10.0 {m} {m} 3.7 0.0 4.5 0.0 {feh} {feh} {} {} {} 0\n", 200 + i, base + 0.3, base, base - 0.2));
            }
            e.write(&format!("grid/{full_dir}/{fname}"), &s);
        }
    }
    let full_imp = e.ok("data.import", json!({ "path": e.path(&format!("grid/{full_dir}")) }));
    assert_eq!(full_imp["result"]["complete"], true, "15-point MIST v2.5 slice must be complete: {full_imp}");
    assert_eq!(full_imp["result"]["files"], 30);
    // Warm `data.fetch` against that registered manifest must hit cache immediately (no network!).
    let warm = e.ok("data.fetch", json!({ "version": "2.5", "photometric_system": "LSST", "rotation": 0.4, "alpha_enhancements": [0.0, 0.4] }));
    assert_eq!(warm["result"]["already_registered"], true);
    // Legacy v2.5 manifests saved with `complete: false` (phantom -2.75/-2.25) also upgrade cleanly on read.
    let mpath = std::path::PathBuf::from(full_imp["result"]["manifest_path"].as_str().unwrap());
    let mut mjson: Value = serde_json::from_slice(&std::fs::read(&mpath).unwrap()).unwrap();
    mjson["complete"] = json!(false);
    mjson["missing_artpop_grid_feh"] = json!([-2.75, -2.25]);
    std::fs::write(&mpath, serde_json::to_vec_pretty(&mjson).unwrap()).unwrap();
    let dl = e.ok("data.list", json!({ "photometric_system": "LSST" }));
    let reg = dl["result"]["registered"].as_array().unwrap().iter().find(|r| r["dataset_id"] == "mist-v2.5-LSST").unwrap();
    assert_eq!(reg["complete"], true);
    let warm_legacy = e.ok("data.fetch", json!({ "version": "2.5", "photometric_system": "LSST", "rotation": 0.4, "alpha_enhancements": [0.0, 0.4] }));
    assert_eq!(warm_legacy["result"]["already_registered"], true);
    assert_eq!(warm_legacy["result"]["complete"], true);
    assert_eq!(warm_legacy["result"]["missing_artpop_grid_feh"], json!([]));
    // Interpolation at [Fe/H] = -2.3 brackets cleanly between -2.5 and -2.0 (never asks for nonexistent -2.25).
    let low_z =
        e.ok("isochrone.mist", json!({ "log_age_yr": 10.0, "feh": -2.3, "alpha_enhancement": 0.4, "photometric_systems": ["LSST"], "magnitude_system": "AB" }));
    assert_eq!(low_z["status"], "completed");

    // 7. Nested-parenthesis UBVRIplus `(Vega)` header, Sirius NIRISS `keep_native` label preservation,
    //    and mixed native-system join (`Roman (AB)` + `UBVRIplus (Vega)` -> `"mixed"`).
    let ubv_file = artpop_core::mist::file_name_for(artpop_core::mist::MistVersion::V2_5, -1.5, 0.4, 0.4, "UBVRIplus");
    e.write(
        &format!("grid/MIST_v2.5_UBVRIplus/{ubv_file}"),
        "# MIST version number  = 2.5\n\
         # MESA revision number =    11701\n\
         # photometric system   = UBV(RI)c, 2MASS, Kepler, Hipparcos, Gaia (Vega)\n\
         # ----\n\
         #  Yinit        Zinit   [Fe/H]   [a/Fe]  v/vcrit\n\
         # 0.2582  7.07035E-03    -1.50     0.40     0.40\n\
         # ----\n\
         # number of isochrones = 1\n\
         # extinction:   Av, Rv =  0.000 0.000\n\
         # ----\n\
         # number of EEPs, cols = 3 13\n\
         # 1 2 3 4 5 6 7 8 9 10 11 12 13\n\
         # EEP log10_isochrone_age_yr initial_mass star_mass log_Teff log_R log_g log_L [Fe/H]_init [Fe/H] Bessell_V Gaia_G_EDR3 phase\n\
         200 10.0 0.5 0.5 3.7 0.0 4.5 0.0 -1.5 -1.5 5.0 5.1 0\n\
         201 10.0 0.8 0.8 3.7 0.0 4.5 0.0 -1.5 -1.5 4.0 4.1 0\n\
         202 10.0 1.0 1.0 3.7 0.0 4.5 0.0 -1.5 -1.5 3.0 3.1 0\n",
    );
    e.ok("data.import", json!({ "path": e.path("grid/MIST_v2.5_UBVRIplus") }));
    let ubv_ab = e.ok(
        "isochrone.mist",
        json!({ "log_age_yr": 10.0, "feh": -1.5, "alpha_enhancement": 0.4, "photometric_systems": ["UBVRIplus"], "magnitude_system": "AB" }),
    );
    assert_eq!(ubv_ab["result"]["magnitude_system"], "AB");
    let mixed = e.ok(
        "isochrone.mist",
        json!({ "log_age_yr": 10.0, "feh": -1.5, "alpha_enhancement": 0.4, "photometric_systems": ["Roman", "UBVRIplus"], "magnitude_system": "native" }),
    );
    assert_eq!(mixed["result"]["magnitude_system"], "mixed");
    assert!(mixed["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "MIXED_MAGNITUDE_SYSTEMS"));

    let niriss_file = artpop_core::mist::file_name_for(artpop_core::mist::MistVersion::V2_5, -1.5, 0.4, 0.4, "NIRISS");
    e.write(
        &format!("grid/MIST_v2.5_NIRISS/{niriss_file}"),
        "# MIST version number  = 2.5\n\
         # MESA revision number =    11701\n\
         # photometric system   = JWST NIRISS (Sirius)\n\
         # ----\n\
         #  Yinit        Zinit   [Fe/H]   [a/Fe]  v/vcrit\n\
         # 0.2582  7.07035E-03    -1.50     0.40     0.40\n\
         # ----\n\
         # number of isochrones = 1\n\
         # extinction:   Av, Rv =  0.000 0.000\n\
         # ----\n\
         # number of EEPs, cols = 3 12\n\
         # 1 2 3 4 5 6 7 8 9 10 11 12\n\
         # EEP log10_isochrone_age_yr initial_mass star_mass log_Teff log_R log_g log_L [Fe/H]_init [Fe/H] NIRISS_F090W phase\n\
         200 10.0 0.5 0.5 3.7 0.0 4.5 0.0 -1.5 -1.5 5.0 0\n\
         201 10.0 0.8 0.8 3.7 0.0 4.5 0.0 -1.5 -1.5 4.0 0\n\
         202 10.0 1.0 1.0 3.7 0.0 4.5 0.0 -1.5 -1.5 3.0 0\n",
    );
    e.ok("data.import", json!({ "path": e.path("grid/MIST_v2.5_NIRISS") }));
    let niriss_err = e.err(
        "isochrone.mist",
        json!({ "log_age_yr": 10.0, "feh": -1.5, "alpha_enhancement": 0.4, "photometric_systems": ["NIRISS"], "magnitude_system": "AB" }),
    );
    assert_eq!(niriss_err["code"], "MISSING_ZEROPOINT");
    assert!(niriss_err["message"].as_str().unwrap().contains("Sirius"));
    let niriss_keep = e.ok("isochrone.mist", json!({ "log_age_yr": 10.0, "feh": -1.5, "alpha_enhancement": 0.4, "photometric_systems": ["NIRISS"], "magnitude_system": "AB", "missing_zeropoint": "keep_native" }));
    assert_eq!(niriss_keep["result"]["magnitude_system"], "Sirius");

    // A request for AB can still return Sirius magnitudes. Verify the
    // resolved system before adding an AB field even on the ideal path.
    let path = e.write("field.csv", "type,x_pixel,y_pixel,mag\npoint_source,12,12,23\n");
    let mut sim = json!({
        "population":{"isochrone":{"kind":"mist","version":"2.5","log_age_yr":10.0,"feh":-1.5,
            "alpha_enhancement":0.4,"photometric_systems":["NIRISS"],"magnitude_system":"AB","missing_zeropoint":"keep_native"},
            "normalization":{"kind":"count","value":50}},
        "source":{"spatial_model":{"kind":"uniform"},"geometry":{"width":31,"height":31,"pixel_scale_arcsec":0.1}},
        "field":{"csv":{"path":path,"magnitude_columns":{"NIRISS_F090W":"mag"}}},
        "observations":[{"bandpass":"NIRISS_F090W"}],"render":{"kind":"ideal"},
        "execution":{"seed":1},"outputs":{"retain":[]}
    });
    assert_eq!(e.err("simulate", sim.clone())["code"], "UNIT_MISMATCH");
    sim["population"]["isochrone"]["photometric_systems"] = json!(["Roman"]);
    sim["population"]["isochrone"]["magnitude_system"] = json!("native");
    sim["field"]["csv"]["magnitude_columns"] = json!({"Roman_F062":"mag"});
    sim["observations"][0]["bandpass"] = json!("Roman_F062");
    e.ok("system.validate", json!({"operation":"simulate","request":sim}));
    let estimate = e.ok("system.estimate", json!({"operation":"simulate","request":sim}));
    let rendered = e.ok("simulate", sim);
    let ids = &estimate["provenance"]["data_manifest_ids"];
    assert_eq!(ids.as_array().unwrap().len(), 1);
    assert_eq!(ids, &rendered["provenance"]["data_manifest_ids"]);

    // 8. `data.list` canonicalizes aliases (`WFIRST` -> matches `mist-v2.5-Roman` & filters `available_remote`).
    let listed = e.ok("data.list", json!({ "photometric_system": "WFIRST" }));
    assert!(listed["result"]["registered"].as_array().unwrap().iter().any(|d| d["dataset_id"] == "mist-v2.5-Roman"));
    assert!(listed["result"]["available_remote"].as_array().unwrap().iter().all(|d| d["photometric_system"] == "Roman" || d["photometric_system"] == "WFIRST"));

    // 9. Optional `filters` selector on `isochrone.mist` skips unrelated columns lacking AB zero points
    //    (e.g. MIST v2.5 JWST `NIRCAM_F140W`), producing pure `"AB"` output rather than failing or `"mixed"`.
    let jwst_file = artpop_core::mist::file_name_for(artpop_core::mist::MistVersion::V2_5, -1.5, 0.4, 0.4, "JWST");
    e.write(
        &format!("grid/MIST_v2.5_JWST/{jwst_file}"),
        "# MIST version number  = 2.5\n\
         # MESA revision number =    11701\n\
         # photometric system   = JWST NIRCAM (Vega)\n\
         # ----\n\
         #  Yinit        Zinit   [Fe/H]   [a/Fe]  v/vcrit\n\
         # 0.2582  7.07035E-03    -1.50     0.40     0.40\n\
         # ----\n\
         # number of isochrones = 1\n\
         # extinction:   Av, Rv =  0.000 0.000\n\
         # ----\n\
         # number of EEPs, cols = 3 15\n\
         # 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15\n\
         # EEP log10_isochrone_age_yr initial_mass star_mass log_Teff log_R log_g log_L [Fe/H]_init [Fe/H] NIRCAM_F090W NIRCAM_F140W NIRCAM_F150W NIRCAM_F200W phase\n\
         200 10.0 0.5 0.5 3.7 0.0 4.5 0.0 -1.5 -1.5 5.0 4.5 4.2 4.0 0\n\
         201 10.0 0.8 0.8 3.7 0.0 4.5 0.0 -1.5 -1.5 4.0 3.5 3.2 3.0 0\n\
         202 10.0 1.0 1.0 3.7 0.0 4.5 0.0 -1.5 -1.5 3.0 2.5 2.2 2.0 0\n",
    );
    e.ok("data.import", json!({ "path": e.path("grid/MIST_v2.5_JWST") }));
    let jwst_all_err = e
        .err("isochrone.mist", json!({ "log_age_yr": 10.0, "feh": -1.5, "alpha_enhancement": 0.4, "photometric_systems": ["JWST"], "magnitude_system": "AB" }));
    assert_eq!(jwst_all_err["code"], "MISSING_ZEROPOINT");
    assert!(jwst_all_err["message"].as_str().unwrap().contains("filters=[...]"));
    let jwst_sel = e.ok("isochrone.mist", json!({ "log_age_yr": 10.0, "feh": -1.5, "alpha_enhancement": 0.4, "photometric_systems": ["JWST"], "filters": ["F090W", "F150W", "F200W"], "magnitude_system": "AB" }));
    assert_eq!(jwst_sel["result"]["magnitude_system"], "AB");
    assert_eq!(jwst_sel["result"]["filters"], json!(["NIRCAM_F090W", "NIRCAM_F150W", "NIRCAM_F200W"]));
    let jwst_unknown = e.err(
        "isochrone.mist",
        json!({ "log_age_yr": 10.0, "feh": -1.5, "alpha_enhancement": 0.4, "photometric_systems": ["JWST"], "filters": ["F999W"], "magnitude_system": "AB" }),
    );
    assert_eq!(jwst_unknown["code"], "UNKNOWN_FILTER");
}

#[test]
fn three_band_observations_share_stars_with_independent_noise() {
    let e = Env::new("quickstart");
    let iso = e.fixture_isochrone();
    let pop = id(&e.ok("population.build", json!({ "isochrone": { "artifact_id": iso }, "normalization": { "kind": "count", "value": 20000 }, "distance": { "value": 1, "unit": "Mpc" }, "execution": seed("0000000000000201") })), "population_artifact_id");
    let src = id(&e.ok("source.build", json!({ "population": { "artifact_id": pop }, "spatial_model": { "kind": "plummer", "scale_radius": { "value": 5, "unit": "pc" } }, "geometry": { "width": 101, "height": 101, "pixel_scale_arcsec": 0.2 }, "execution": seed("0000000000000202") })), "source_artifact_id");
    let observe = |band: &str, s: &str| -> String {
        id(&e.ok("observe.artificial", json!({ "source": { "artifact_id": src }, "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" }, "read_noise_electrons": 4 }, "bandpass": band, "exposure_s": 900, "sky_sb_mag_arcsec2": 21, "execution": seed(s) })), "observation_artifact_id")
    };
    let (g, r, i) = (observe("LSST_g", "0000000000000203"), observe("LSST_r", "0000000000000203"), observe("LSST_i", "0000000000000203"));
    assert!(g != r && r != i);
    // Deterministic replay: same request => same content-addressed artifact.
    assert_eq!(observe("LSST_r", "0000000000000203"), r);
    assert_ne!(observe("LSST_r", "0000000000000204"), r);
    let rgb = e.ok("image.rgb", json!({ "red": { "artifact_id": i }, "green": { "artifact_id": r }, "blue": { "artifact_id": g } }));
    assert!(rgb["result"]["width"].as_u64().unwrap() == 101);
}

#[test]
fn adding_bands_does_not_change_sampled_masses_or_positions() {
    let e = Env::new("streams");
    let iso6 = e.fixture_isochrone();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/lsst_feh_m1.00_10gyr_iso.csv");
    let iso2 = id(
        &e.ok(
            "isochrone.import",
            json!({ "format": "csv", "path": path, "magnitude_columns": { "LSST_g": "LSST_g", "LSST_i": "LSST_i" }, "magnitude_system": "AB" }),
        ),
        "isochrone_artifact_id",
    );
    let build = |iso: &str| {
        id(
            &e.ok(
                "population.build",
                json!({ "isochrone": { "artifact_id": iso }, "normalization": { "kind": "count", "value": 500 }, "execution": seed("0000000000000301") }),
            ),
            "population_artifact_id",
        )
    };
    let rows = |p: &str| {
        e.ok("population.query", json!({ "artifact_id": p, "columns": ["initial_mass", "LSST_i"], "page": { "limit": 500 } }))["result"]["rows"].clone()
    };
    let positions = |p: &str| {
        let source = e.ok(
            "source.build",
            json!({
                "population": {"artifact_id": p}, "spatial_model": {"kind":"uniform"},
                "geometry": {"width": 31, "height": 31}, "execution": seed("0000000000000302"),
            }),
        );
        e.ok(
            "source.query",
            json!({
                "artifact_id": id(&source, "source_artifact_id"), "columns": ["x_pixel", "y_pixel"], "page": {"limit": 500}
            }),
        )["result"]["rows"]
            .clone()
    };
    let (p6, p2) = (build(&iso6), build(&iso2));
    assert_eq!(rows(&p6), rows(&p2));
    let xy = positions(&p6);
    assert_eq!(xy.as_array().unwrap().len(), 500);
    assert!(xy == positions(&p2), "adding filters moved stars");
}

#[test]
fn phases_composition_and_labels() {
    let e = Env::new("phases");
    let iso = e.fixture_isochrone();
    let pop = |n: u64, s: &str, label: &str| {
        id(
            &e.ok(
                "population.build",
                json!({ "isochrone": { "artifact_id": iso }, "normalization": { "kind": "count", "value": n }, "label": label, "execution": seed(s) }),
            ),
            "population_artifact_id",
        )
    };
    let (a, b) = (pop(30000, "0000000000000401", "old"), pop(10000, "0000000000000402", "older"));
    let counts = e.ok("population.phases", json!({ "artifact_id": a }));
    let c = &counts["result"]["counts"];
    assert_eq!(
        c["MS"].as_u64().unwrap() + c["giants"].as_u64().unwrap() + c["PMS"].as_u64().unwrap() + c["postAGB"].as_u64().unwrap() + c["WDCS"].as_u64().unwrap(),
        30000
    );
    let mask = id(&e.ok("population.phases", json!({ "artifact_id": a, "mode": "mask", "phase": "giants" })), "mask_artifact_id");
    let giants = e.ok("population.photometry", json!({ "artifact_id": a, "bands": ["LSST_i"], "selection": { "kind": "mask", "artifact_id": mask } }));
    let all = e.ok("population.photometry", json!({ "artifact_id": a, "bands": ["LSST_i"] }));
    assert!(giants["result"]["total_mag"]["LSST_i"].as_f64().unwrap() > all["result"]["total_mag"]["LSST_i"].as_f64().unwrap());
    let comp = e.ok("population.compose", json!({ "populations": [{ "artifact_id": a, "label": "A" }, { "artifact_id": b, "label": "B" }] }));
    assert_eq!(comp["result"]["components"][1]["label"], "B");
    let fr: f64 = comp["result"]["number_fractions"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).sum();
    assert!((fr - 1.0).abs() < 1e-12);
    let cid = id(&comp, "population_artifact_id");
    let only_b = e.ok(
        "population.query",
        json!({ "artifact_id": cid, "columns": ["component"], "selection": { "kind": "components", "ids": [1] }, "page": { "limit": 20 } }),
    );
    assert_eq!(only_b["result"]["selected"], 10000);
    assert_eq!(only_b["result"]["rows"].as_array().unwrap().len(), 20);
    assert!(only_b["result"]["next_cursor"].is_string());
    let src = id(&e.ok("source.build", json!({ "population": { "artifact_id": cid }, "spatial_model": { "kind": "uniform" }, "geometry": { "width": 41, "height": 41 }, "label_type": "phases", "execution": seed("0000000000000403") })), "source_artifact_id");
    let q = e.ok(
        "source.query",
        json!({ "artifact_id": src, "columns": ["label"], "selection": { "kind": "phases", "phases": ["giants"] }, "page": { "limit": 1000 } }),
    );
    assert!(q["result"]["rows"].as_array().unwrap().iter().all(|r| ["RGB", "CHeB", "EAGB", "TPAGB"].contains(&r[0].as_str().unwrap())));
}

#[test]
fn ring_grid_and_empirical_psf() {
    let e = Env::new("ring");
    let g = e.ok(
        "spatial.grid-build",
        json!({ "model": { "kind": "ring", "x_pixel": 50, "y_pixel": 50, "amplitude": 1, "inner_radius_pixels": 20, "width_pixels": 10 }, "width": 101, "height": 101 }),
    );
    let grid = id(&g, "spatial_grid_artifact_id");
    let pos = id(
        &e.ok(
            "spatial.sample",
            json!({ "grid": { "artifact_id": grid }, "count": 5000, "geometry": { "width": 101, "height": 101 }, "execution": seed("0000000000000501") }),
        ),
        "positions_artifact_id",
    );
    let q = e.ok("artifact.export", json!({ "artifact_id": pos, "destination": e.path("ring.csv"), "format": "csv" }));
    assert_eq!(q["result"]["details"]["rows"], 5000);
    for row in e.csv("ring.csv").iter().skip(1) {
        let (x, y): (f64, f64) = (row[0].parse().unwrap(), row[1].parse().unwrap());
        let r = ((x - 50.0).powi(2) + (y - 50.0).powi(2)).sqrt();
        assert!((20.0..=30.0).contains(&r), "radius {r}");
    }
    let psf = id(&e.ok("psf.import", json!({ "values_yx": [[0, 1, 0], [1, 4, 1], [0, 1, 0]] })), "psf_artifact_id");
    let img = id(&e.ok("image.histogram", json!({ "positions": { "artifact_id": pos } })), "image_artifact_id");
    let conv = e.ok("image.convolve", json!({ "image": { "artifact_id": img }, "psf": { "artifact_id": psf } }));
    assert!((conv["result"]["convolution"]["output_sum"].as_f64().unwrap() - 5000.0).abs() < 1e-8);
    assert_eq!(e.err("psf.import", json!({ "values_yx": [[0, -1, 0], [1, 4, 1], [0, 1, 0]] }))["path"], "/allow_signed");
}

#[test]
fn embed_into_fits_background_with_clipping_and_headers() {
    let e = Env::new("embed");
    let bg = artpop_core::image::Image::new(20, 10, vec![1.0; 200]).unwrap();
    let bgp = e.path("bg.fits");
    artpop_io::fits::write_image(std::path::Path::new(&bgp), &bg, &[("TELESCOP", artpop_io::fits::Key::Str("HSC".into()), "")], &[]).unwrap();
    let stamp =
        id(&e.ok("spatial.evaluate", json!({ "model": { "kind": "constant", "amplitude": 2.0 }, "grid": { "width": 5, "height": 5 } })), "image_artifact_id");
    let r = e.ok("image.embed", json!({ "destination": { "fits": { "path": bgp } }, "source": { "artifact_id": stamp }, "center": [19, 0] }));
    // Center (19, 0) keeps a 3x3 corner of the 5x5 stamp: 9/25 of its signal.
    assert!((r["result"]["lost_fraction"].as_f64().unwrap() - 16.0 / 25.0).abs() < 1e-12);
    let out = e.path("embedded.fits");
    e.ok("artifact.export", json!({ "artifact_id": id(&r, "image_artifact_id"), "destination": out, "format": "fits" }));
    let back = artpop_io::fits::read_image(std::path::Path::new(&out), None, None).unwrap();
    assert!(back.cards.iter().any(|c| c.starts_with("TELESCOP=") && c.contains("'HSC ")), "{:?}", back.cards);
    assert!((back.image.sum() - (200.0 + 18.0)).abs() < 1e-12);
    assert_eq!(back.image.get(19, 0), 3.0);
}

#[test]
fn bounded_catalog_preview_and_strict_validation() {
    let e = Env::new("preview");
    let iso = e.fixture_isochrone();
    let pop = id(
        &e.ok(
            "population.build",
            json!({ "isochrone": { "artifact_id": iso }, "normalization": { "kind": "count", "value": 100000 }, "execution": seed("0000000000000601") }),
        ),
        "population_artifact_id",
    );
    let page = e.ok("population.query", json!({ "artifact_id": pop, "page": { "limit": 20 } }));
    let s = serde_json::to_string(&page).unwrap();
    assert!(s.len() < 20_000, "a 20-row page must stay small ({} bytes)", s.len());
    let next = page["result"]["next_cursor"].as_str().unwrap().to_string();
    let page2 = e.ok("population.query", json!({ "artifact_id": pop, "page": { "limit": 20, "cursor": next } }));
    assert_ne!(page["result"]["rows"][0], page2["result"]["rows"][0]);
    assert_eq!(e.err("population.query", json!({ "artifact_id": pop, "page": { "limit": 5000 } }))["path"], "/page/limit");
    // Unknown fields, units, and seeds produce actionable pointers.
    assert_eq!(
        e.err(
            "population.build",
            json!({ "isochrone": { "artifact_id": iso }, "normalization": { "kind": "count", "value": 10 }, "distnace": { "value": 1, "unit": "pc" } })
        )["path"],
        "/distnace"
    );
    assert_eq!(e.err("population.build", json!({ "isochrone": { "artifact_id": iso }, "normalization": { "kind": "count", "value": 10 }, "distance": { "value": 1, "unit": "arcsec" }, "execution": seed("0000000000000001") }))["code"], "UNIT_MISMATCH");
    assert_eq!(
        e.err("population.build", json!({ "isochrone": { "artifact_id": iso }, "normalization": { "kind": "count", "value": 10 } }))["path"],
        "/execution/seed"
    );
    assert_eq!(e.err("population.inspect", json!({ "artifact_id": "sha256:".to_string() + &"0".repeat(64) }))["code"], "ARTIFACT_NOT_FOUND");
    let v: Value = e.ok(
        "system.validate",
        json!({ "operation": "psf.build", "request": { "schema_version": "1", "kind": "gaussian", "fwhm": { "value": 2, "unit": "pixel" } } }),
    );
    assert_eq!(v["result"]["resolved_request"]["width"], 41);
}

#[test]
fn every_operation_has_a_strict_object_schema() {
    fn check_refs(node: &Value, defs: &serde_json::Map<String, Value>, op_id: &str) {
        match node {
            Value::Object(m) => {
                if let Some(r) = m.get("$ref").and_then(Value::as_str)
                    && let Some(name) = r.strip_prefix("#/$defs/")
                {
                    assert!(defs.contains_key(name), "{op_id}: dangling $ref {r}");
                }
                for v in m.values() {
                    check_refs(v, defs, op_id);
                }
            }
            Value::Array(a) => {
                for v in a {
                    check_refs(v, defs, op_id);
                }
            }
            _ => {}
        }
    }
    for d in artpop_service::registry::all() {
        let s = d.input_schema();
        assert_eq!(s["type"], "object", "{} schema", d.id);
        assert_eq!(s["additionalProperties"], false, "{}", d.id);
        assert_eq!(s["required"][0], "schema_version", "{}", d.id);
        let defs = s["$defs"].as_object().expect("$defs object");
        check_refs(&s, defs, d.id);
    }
    assert_eq!(artpop_service::registry::all().iter().filter(|op| op.domain() == "simulate").count(), 1);
    // `filters.import` example must be non-empty and valid under `system.validate` even without nested schema_version.
    let e = Env::new("schema-validate");
    let mut ex = artpop_service::ops::system::example("filters.import");
    ex.as_object_mut().unwrap().remove("schema_version");
    let v = e.ok("system.validate", json!({ "operation": "filters.import", "request": ex }));
    assert_eq!(v["result"]["valid"], true);
}

#[test]
fn parsec_import_selects_age_metallicity_and_filters() {
    let e = Env::new("parsec");
    let mut text = String::from("# File generated by CMD 3.7 (http://stev.oapd.inaf.it/cmd)\n# Photometric system: UBVRIJHK\n");
    text.push_str("# Zini     MH   logAge Mini        int_IMF         Mass   logL    logTe  logg  label   mbolmag  Umag    Bmag    Vmag\n");
    for (z, age) in [(0.0152, 9.0), (0.0152, 10.0), (0.004, 10.0)] {
        for (k, m) in [0.1, 0.5, 0.9, 1.0].iter().enumerate() {
            let v = 12.0 - 9.0 * m + (age - 9.0) + z * 10.0;
            text.push_str(&format!("{z} 0.0 {age} {m} {} {} {} 3.7 4.5 {k} {} {} {} {}\n", 0.1 * k as f64, m * 0.98, -1.0 + m, v - 0.2, v + 1.5, v + 0.8, v));
        }
    }
    text.push_str("#isochrone terminated\n");
    let path = e.write("parsec.dat", &text);
    let r = e.ok("isochrone.import", json!({ "format": "parsec", "path": path, "log_age": 10.0, "zini": 0.004, "magnitude_system": "Vega" }));
    assert_eq!(r["result"]["rows"], 4);
    assert_eq!(r["result"]["filters"], json!(["Umag", "Bmag", "Vmag"]));
    let iso = id(&r, "isochrone_artifact_id");
    let q = e.ok("isochrone.inspect", json!({ "artifact_id": iso, "columns": ["initial_mass", "current_mass", "Vmag", "log_L"] }));
    let row = &q["result"]["page"]["rows"][1];
    assert_eq!(row[0], 0.5);
    assert!((row[1].as_f64().unwrap() - 0.49).abs() < 1e-12);
    assert!((row[2].as_f64().unwrap() - (12.0 - 4.5 + 1.0 + 0.04)).abs() < 1e-12);
    // num_filters overrides detection; missing selections are typed errors.
    let two =
        e.ok("isochrone.import", json!({ "format": "parsec", "path": path, "log_age": 9.0, "zini": 0.0152, "num_filters": 2, "magnitude_system": "Vega" }));
    assert_eq!(two["result"]["filters"], json!(["Bmag", "Vmag"]));
    assert_eq!(e.err("isochrone.import", json!({ "format": "parsec", "path": path, "log_age": 8.0, "magnitude_system": "Vega" }))["code"], "OUT_OF_DOMAIN");
}

#[test]
fn compact_recipe_bundles_and_derived_planes_round_trip_identically() {
    let e = Env::new("compact-rt");
    let iso = e.fixture_isochrone();
    let pop = id(&e.ok("population.build", json!({ "isochrone": { "artifact_id": iso }, "normalization": { "kind": "count", "value": 25000 }, "distance": { "value": 3, "unit": "Mpc" }, "execution": seed("0000000000000b01") })), "population_artifact_id");
    let src = id(
        &e.ok("source.build", json!({ "population": { "artifact_id": pop }, "spatial_model": { "kind": "sersic", "effective_radius": { "value": 60, "unit": "pc" }, "sersic_index": 1.0, "ellipticity": 0.2, "position_angle": { "value": 25, "unit": "deg" } }, "geometry": { "width": 101, "height": 101, "pixel_scale_arcsec": 0.2 }, "execution": seed("0000000000000b02") })),
        "source_artifact_id",
    );
    let obs = e.ok(
        "observe.artificial",
        json!({ "source": { "artifact_id": src }, "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" }, "read_noise_electrons": 4.0 }, "bandpass": "LSST_i", "exposure_s": 900, "sky_sb_mag_arcsec2": 21.0, "output_zpt": 27.0, "execution": seed("0000000000000b03") }),
    );
    let oid = id(&obs, "observation_artifact_id");
    let sky = obs["result"]["sky_counts"].as_f64().unwrap();
    let cal = obs["result"]["calibration"].as_f64().unwrap();
    let rn2 = 16.0;

    // Export all 5 planes (2 stored + 3 derived) as FITS and verify bit-exact affine relationships.
    let read_plane = |plane: &str| -> Vec<f64> {
        let p = e.path(&format!("{plane}.fits"));
        e.ok("artifact.export", json!({ "artifact_id": oid, "destination": p, "format": "fits", "plane": plane }));
        artpop_io::fits::read_image(std::path::Path::new(&p), None, None).unwrap().image.data
    };
    let sc = read_plane("source_counts");
    let rc = read_plane("raw_counts");
    let im = read_plane("image");
    let vc = read_plane("expected_variance_counts");
    let vcal = read_plane("expected_variance_calibrated");
    for i in 0..sc.len() {
        assert_eq!(im[i].to_bits(), ((rc[i] - sky) * cal).to_bits());
        assert_eq!(vc[i].to_bits(), ((sc[i] + sky) + rn2).to_bits());
        assert_eq!(vcal[i].to_bits(), (((sc[i] + sky) + rn2) * (cal * cal)).to_bits());
    }

    // Export the recipe-backed population, source, and derived-plane observation as portable bundles
    // and import them into a brand new empty store -> identical artifact IDs and usable offline!
    let other = Env::new("compact-import");
    let orig_phot = e.ok("population.photometry", json!({ "artifact_id": pop, "bands": ["LSST_g", "LSST_i"] }))["result"]["total_mag"].clone();
    for (aid, name) in [(&pop, "pop-bundle"), (&src, "src-bundle"), (&oid, "obs-bundle")] {
        let dest = e.path(name);
        e.ok("artifact.export", json!({ "artifact_id": aid, "destination": dest, "format": "bundle" }));
        let imp = other.ok("artifact.import", json!({ "format": "bundle", "path": dest }));
        assert_eq!(imp["result"]["artifact_id"], aid.as_str(), "{name}");
        assert_eq!(imp["result"]["declared_id_matches"], true, "{name}");
    }
    let imp_phot = other.ok("population.photometry", json!({ "artifact_id": pop, "bands": ["LSST_g", "LSST_i"] }))["result"]["total_mag"].clone();
    assert_eq!(imp_phot, orig_phot);
    let imp_obs_stats = other.ok("observation.inspect", json!({ "artifact_id": oid, "plane": "expected_variance_calibrated", "statistics": true }));
    assert!(imp_obs_stats["result"]["statistics:expected_variance_calibrated"]["sum"].as_f64().unwrap() > 0.0);

    // `simulate` with `retain: ["observations"]` skips persisting population/source while exporting FITS/PNG.
    let out_dir = e.path("sim-obs-only");
    let sim = e.ok(
        "simulate",
        json!({
            "population": { "isochrone": { "artifact_id": iso }, "normalization": { "kind": "count", "value": 50000 }, "distance": { "value": 3, "unit": "Mpc" } },
            "source": { "spatial_model": { "kind": "plummer", "scale_radius": { "value": 20, "unit": "pc" } }, "geometry": { "width": 81, "height": 81, "pixel_scale_arcsec": 0.2 } },
            "psf": { "kind": "gaussian", "fwhm": { "value": 0.6, "unit": "arcsec" }, "width": 15, "height": 15 },
            "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" }, "read_noise_electrons": 4 },
            "observations": [{ "bandpass": "LSST_g", "exposure_s": 600, "sky_sb_mag_arcsec2": 22 }, { "bandpass": "LSST_i", "exposure_s": 600, "sky_sb_mag_arcsec2": 20 }],
            "render": { "kind": "artificial" },
            "outputs": { "directory": out_dir, "retain": ["observations"], "export_formats": ["fits", "png"] },
            "execution": seed("0000000000000b04")
        }),
    );
    assert!(sim["result"]["population_artifact_id"].is_null());
    assert!(sim["result"]["source_artifact_id"].is_null());
    assert!(std::path::Path::new(&out_dir).join("LSST_g_image.fits").is_file());
    assert!(std::path::Path::new(&out_dir).join("LSST_i_preview.png").is_file());
}

#[test]
fn simulate_rgb_only_optional_clean_fits_grid_smooth_light_and_stale_lock() {
    let e = Env::new("rgb-grid-lock");
    let iso = e.fixture_isochrone();

    // 1. `simulate` with `outputs.rgb` and empty `export_formats`:
    //    writes ONLY the shareable RGB PNG (no FITS clutter!) and zero persisted artifacts when `retain: []`.
    let out_png_only = e.path("png-only");
    let sim_png = e.ok(
        "simulate",
        json!({
            "population": {
                "isochrone": { "artifact_id": iso },
                "normalization": { "kind": "current_mass", "value": 5e5, "unit": "Msun" },
                "distance": { "value": 3, "unit": "Mpc" },
                "mag_limit": { "magnitude": 26.0, "band": "LSST_i" }
            },
            "source": {
                "spatial_model": { "kind": "sersic", "effective_radius": { "value": 150, "unit": "pc" }, "sersic_index": 1.0, "ellipticity": 0.3, "position_angle": { "value": 45, "unit": "deg" } },
                "geometry": { "width": 121, "height": 121, "pixel_scale_arcsec": 0.2 }
            },
            "psf": { "kind": "moffat", "fwhm": { "value": 0.6, "unit": "arcsec" }, "width": 21, "height": 21 },
            "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" }, "read_noise_electrons": 4.0 },
            "observations": [
                { "bandpass": "LSST_g", "exposure_s": 900, "sky_sb_mag_arcsec2": 22.0 },
                { "bandpass": "LSST_r", "exposure_s": 900, "sky_sb_mag_arcsec2": 21.0 },
                { "bandpass": "LSST_i", "exposure_s": 900, "sky_sb_mag_arcsec2": 20.5 }
            ],
            "render": { "kind": "artificial", "boundary": "fill", "output_zpt": 27.0 },
            "outputs": {
                "directory": out_png_only,
                "retain": [],
                "rgb": { "filename": "dwarf.png", "preset": "galaxy", "max_size": 256 }
            },
            "execution": seed("000000000000c101")
        }),
    );
    let png_path = std::path::Path::new(&out_png_only).join("dwarf.png");
    assert!(png_path.is_file(), "expected {}", png_path.display());
    assert_eq!(&std::fs::read(&png_path).unwrap()[1..4], b"PNG");
    assert!(!std::path::Path::new(&out_png_only).join("LSST_g_image.fits").exists(), "FITS must not be exported unless requested");
    assert_eq!(sim_png["artifacts"].as_array().unwrap().len(), 0, "retain: [] with outputs.directory writes zero store artifacts");
    let diag = &sim_png["result"]["stages"]["rgb"]["diagnostics"];
    assert_eq!(diag["auto_stretch_applied"], true);
    assert!(diag["luma_percentiles"][2].as_f64().unwrap() > 0.15, "diag={diag}");
    assert!(diag["zero_fraction"].as_f64().unwrap() < 0.08, "galaxy preset should preserve sky grain instead of black-clipping: diag={diag}");

    // 2. Optional clean FITS via `fits_planes: ["image"]` alongside RGB PNG:
    //    writes calibrated `*_image.fits` ONLY (no `*_source_counts.fits` or `*_raw_counts.fits`).
    let out_with_fits = e.path("png-plus-fits");
    let _sim_fits = e.ok(
        "simulate",
        json!({
            "population": { "isochrone": { "artifact_id": iso }, "normalization": { "kind": "count", "value": 5000 }, "distance": { "value": 3, "unit": "Mpc" } },
            "source": { "spatial_model": { "kind": "plummer", "scale_radius": { "value": 30, "unit": "pc" } }, "geometry": { "width": 65, "height": 65, "pixel_scale_arcsec": 0.2 } },
            "psf": { "kind": "gaussian", "fwhm": { "value": 0.6, "unit": "arcsec" }, "width": 15, "height": 15 },
            "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" }, "read_noise_electrons": 4.0 },
            "observations": [
                { "bandpass": "LSST_g", "exposure_s": 600, "sky_sb_mag_arcsec2": 22.0 },
                { "bandpass": "LSST_i", "exposure_s": 600, "sky_sb_mag_arcsec2": 20.5 }
            ],
            "render": { "kind": "artificial" },
            "outputs": {
                "directory": out_with_fits,
                "retain": ["observations"],
                "export_formats": ["fits"],
                "fits_planes": ["image"],
                "rgb": { "filename": "cluster.png", "preset": "cluster" }
            },
            "execution": seed("000000000000c102")
        }),
    );
    assert!(std::path::Path::new(&out_with_fits).join("cluster.png").is_file());
    assert!(std::path::Path::new(&out_with_fits).join("LSST_g_image.fits").is_file());
    assert!(std::path::Path::new(&out_with_fits).join("LSST_i_image.fits").is_file());
    assert!(!std::path::Path::new(&out_with_fits).join("LSST_g_raw_counts.fits").exists());
    assert!(!std::path::Path::new(&out_with_fits).join("LSST_g_source_counts.fits").exists());

    // 3. `SpatialModelSpec::Grid` with `mag_limit` + `smooth_light: true` renders unresolved light on the grid!
    let mut weights = vec![vec![0.0; 41]; 41];
    for (y, row) in weights.iter_mut().enumerate() {
        for (x, cell) in row.iter_mut().enumerate() {
            let dx = x as f64 - 20.0;
            let dy = y as f64 - 20.0;
            let r = dx.hypot(dy);
            let th = dy.atan2(dx);
            // 2-arm logarithmic spiral disk weights
            *cell = (-r / 6.0).exp() * (1.0 + 0.6 * (2.0 * (th - 1.8 * (1.0 + r / 3.0).ln())).cos());
        }
    }
    let grid = id(&e.ok("spatial.grid-build", json!({ "width": 41, "height": 41, "weights_yx": weights })), "spatial_grid_artifact_id");
    let pop = id(
        &e.ok(
            "population.build",
            json!({
                "isochrone": { "artifact_id": iso },
                "normalization": { "kind": "current_mass", "value": 1e7, "unit": "Msun" },
                "distance": { "value": 10, "unit": "Mpc" },
                "mag_limit": { "magnitude": 27.0, "band": "LSST_i" },
                "execution": seed("000000000000c103")
            }),
        ),
        "population_artifact_id",
    );
    let src_env = e.ok(
        "source.build",
        json!({
            "population": { "artifact_id": pop },
            "spatial_model": { "kind": "grid", "grid": { "artifact_id": grid } },
            "geometry": { "width": 41, "height": 41, "pixel_scale_arcsec": 0.2 },
            "smooth_light": true,
            "execution": seed("000000000000c104")
        }),
    );
    assert!(
        !src_env["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "SMOOTH_LIGHT_SKIPPED"),
        "Grid source should now render smooth light rather than skipping it: {:?}",
        src_env["warnings"]
    );
    let src = id(&src_env, "source_artifact_id");
    let obs_grid = e.ok("observe.ideal", json!({ "source": { "artifact_id": src }, "bandpass": "LSST_i", "output_zpt": 27.0 }));
    let smooth_comp = &obs_grid["result"]["smooth_components"][0];
    assert_eq!(smooth_comp["profile"], "grid");
    let intrinsic = smooth_comp["intrinsic_total"].as_f64().unwrap();
    let captured = smooth_comp["captured_in_frame"].as_f64().unwrap();
    assert!(intrinsic > 0.0 && (captured / intrinsic - 1.0).abs() < 1e-10, "intrinsic={intrinsic} captured={captured}");

    // 4. `image.rgb` direct `destination` export (no separate `artifact.export` needed).
    let obs_g = id(&e.ok("observe.ideal", json!({ "source": { "artifact_id": src }, "bandpass": "LSST_g", "output_zpt": 27.0 })), "observation_artifact_id");
    let obs_r = id(&e.ok("observe.ideal", json!({ "source": { "artifact_id": src }, "bandpass": "LSST_r", "output_zpt": 27.0 })), "observation_artifact_id");
    let obs_i = id(&obs_grid, "observation_artifact_id");
    let direct_png = e.path("direct-spiral.png");
    let rgb_res = e.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": obs_g, "bandpass": "LSST_g" },
                { "image": obs_r, "bandpass": "LSST_r" },
                { "image": obs_i, "bandpass": "LSST_i" }
            ],
            "preset": "galaxy",
            "destination": direct_png,
            "overwrite": true
        }),
    );
    assert!(std::path::Path::new(&direct_png).is_file());
    assert_eq!(&std::fs::read(&direct_png).unwrap()[1..4], b"PNG");
    assert_eq!(rgb_res["result"]["diagnostics"]["auto_stretch_applied"], true);

    // 5. `LockFile::acquire` auto-reaps stale lockfiles from dead PIDs.
    let lock_path = e.dir.join("stale.lock");
    std::fs::write(&lock_path, r#"{"pid": 99999999, "created_unix_s": 1}"#).unwrap();
    {
        let _guard = artpop_service::ops::data::LockFile::acquire(&lock_path).expect("stale dead-PID lock must be auto-reaped");
        assert!(lock_path.is_file());
    }
    assert!(!lock_path.exists());
}

#[test]
fn spiral_model_inline_pop_inline_psf_fits_wcs_numeric_version_and_zero_artifact_retain() {
    let e = Env::new("spiral-wcs-inline");
    let iso = e.fixture_isochrone();

    // 1. Native `kind: "spiral"` spatial model + inline `population` in `source.build` + `smooth_light: true`
    //    + inline analytic PSF in `observe.artificial` + 3-element `scales` in N-band `image.rgb`
    //    + calibrated FITS header `PIXSCALE` + synthetic TAN WCS!
    let src_env = e.ok(
        "source.build",
        json!({
            "population": {
                "isochrone": { "artifact_id": iso },
                "normalization": { "kind": "current_mass", "value": 5e6, "unit": "Msun" },
                "distance": { "value": 8, "unit": "Mpc" },
                "mag_limit": { "magnitude": 27.5, "band": "LSST_i" }
            },
            "spatial_model": {
                "kind": "spiral",
                "scale_radius": { "value": 450, "unit": "pc" },
                "arms": 2,
                "pitch_deg": 18.0,
                "arm_contrast": 0.8,
                "clumpiness": 0.5,
                "ellipticity": 0.25,
                "position_angle": { "value": 30, "unit": "deg" }
            },
            "geometry": { "width": 101, "height": 101, "pixel_scale_arcsec": 0.2 },
            "smooth_light": true,
            "execution": seed("000000000000d101")
        }),
    );
    let src = id(&src_env, "source_artifact_id");
    assert!(src_env["result"]["population_artifact_id"].as_str().unwrap().starts_with("sha256:"));

    // `observe.artificial` accepts inline analytic PSF directly (matching `simulate`).
    let mut obs_ids = Vec::new();
    for (i, bp) in ["LSST_g", "LSST_r", "LSST_i"].iter().enumerate() {
        let obs = e.ok(
            "observe.artificial",
            json!({
                "source": src,
                "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" }, "read_noise_electrons": 4.0 },
                "bandpass": bp,
                "exposure_s": 900.0,
                "sky_sb_mag_arcsec2": 21.0,
                "psf": { "kind": "moffat", "fwhm": { "value": 0.65, "unit": "arcsec" }, "width": 21, "height": 21 },
                "boundary": "fill",
                "execution": seed(&format!("000000000000d20{i}"))
            }),
        );
        assert_eq!(obs["result"]["smooth_components"][0]["profile"], "spiral");
        obs_ids.push(id(&obs, "observation_artifact_id"));
    }

    // Export calibrated science FITS and verify `PIXSCALE` + synthetic TAN WCS cards.
    let fits_path = e.path("spiral_i.fits");
    e.ok("artifact.export", json!({ "artifact_id": obs_ids[2], "destination": fits_path, "format": "fits", "plane": "image", "overwrite": true }));
    let fits_read = artpop_io::fits::read_image(std::path::Path::new(&fits_path), None, None).unwrap();
    assert!(fits_read.cards.iter().any(|c| c.starts_with("PIXSCALE")), "missing PIXSCALE in {:?}", fits_read.cards);
    assert!(fits_read.cards.iter().any(|c| c.starts_with("FILTER")), "missing FILTER in {:?}", fits_read.cards);
    assert!(fits_read.cards.iter().any(|c| c.starts_with("RADESYS") && c.contains("ICRS")), "missing RADESYS in {:?}", fits_read.cards);
    assert!(fits_read.cards.iter().any(|c| c.starts_with("CTYPE1") && c.contains("RA---TAN")), "missing TAN WCS in {:?}", fits_read.cards);
    assert!(fits_read.cards.iter().any(|c| c.starts_with("CDELT1")), "missing CDELT1 in {:?}", fits_read.cards);

    // `source.compose` must succeed when composing a fully-unresolved smooth-only bulge (`num_stars == 0`) with the spiral disk.
    let unres_bulge = id(
        &e.ok(
            "source.build",
            json!({
                "population": {
                    "isochrone": { "artifact_id": iso },
                    "normalization": { "kind": "current_mass", "value": 1e8, "unit": "Msun" },
                    "distance": { "value": 20, "unit": "Mpc" },
                    "mag_limit": { "magnitude": 20.0, "band": "LSST_i" }
                },
                "spatial_model": { "kind": "sersic", "effective_radius": { "value": 300, "unit": "pc" }, "sersic_index": 2.5 },
                "geometry": { "width": 101, "height": 101, "pixel_scale_arcsec": 0.2 },
                "smooth_light": true,
                "execution": seed("000000000000d250")
            }),
        ),
        "source_artifact_id",
    );
    let composed_unres = e.ok("source.compose", json!({ "sources": [{ "artifact_id": src }, { "artifact_id": unres_bulge }] }));
    assert_eq!(composed_unres["result"]["smooth_components"].as_array().unwrap().len(), 2);

    // Verify `Model::Spiral` smooth light vanishes cleanly outside `outer_radius` (matching discrete truncation with zero square seam).
    let spiral_check = artpop_core::spatial::Model::Spiral {
        x0: 50.0,
        y0: 50.0,
        amplitude: 1.0,
        scale_radius: 10.0,
        arms: 2,
        pitch_deg: 18.0,
        arm_contrast: 0.8,
        ellip: 0.0,
        theta: 0.0,
        inner_taper: 0.15,
        clumpiness: 0.5,
        outer_radius: 4.0,
        arm_start_radius: 0.0,
        flocculence: 0.0,
    }
    .prepare()
    .unwrap();
    assert!(spiral_check.eval(60.0, 50.0) > 0.0);
    assert_eq!(spiral_check.eval(90.0, 50.0), 0.0, "must vanish smoothly at r == outer_radius");
    assert_eq!(spiral_check.eval(95.0, 95.0), 0.0, "corners outside circular outer_radius must be 0");

    // N-band `image.rgb` accepts 3-element `scales` when `bands.len() == 3`.
    let rgb_path = e.path("spiral_scales.png");
    let rgb = e.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": obs_ids[0], "bandpass": "LSST_g" },
                { "image": obs_ids[1], "bandpass": "LSST_r" },
                { "image": obs_ids[2], "bandpass": "LSST_i" }
            ],
            "preset": "galaxy",
            "scales": [1.15, 1.0, 0.90],
            "destination": rgb_path,
            "overwrite": true
        }),
    );
    assert!(std::path::Path::new(&rgb_path).is_file());
    assert_eq!(rgb["result"]["diagnostics"]["auto_stretch_applied"], true);

    // 2. `simulate` with `retain: []` + full `outputs.rgb` controls (`disable_white_balance`, `scales`, `neutral_shadows`)
    //    persists ZERO artifacts on disk even with inline MIST!
    let e_zero = Env::new("zero-disk-retain");
    let iso_z = e_zero.fixture_isochrone();
    let before_count = std::fs::read_dir(e_zero.dir.join("artifacts/objects")).unwrap().count();
    let out_z = e_zero.path("zero-out");
    let sim_z = e_zero.ok(
        "simulate",
        json!({
            "population": {
                "isochrone": { "artifact_id": iso_z },
                "normalization": { "kind": "count", "value": 4000 },
                "distance": { "value": 3, "unit": "Mpc" }
            },
            "source": {
                "spatial_model": { "kind": "spiral", "scale_radius": { "value": 80, "unit": "pc" }, "arms": 2, "clumpiness": 0.4 },
                "geometry": { "width": 65, "height": 65, "pixel_scale_arcsec": 0.2 }
            },
            "psf": { "kind": "gaussian", "fwhm": { "value": 0.6, "unit": "arcsec" }, "width": 15, "height": 15 },
            "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" }, "read_noise_electrons": 4.0 },
            "observations": [
                { "bandpass": "LSST_g", "exposure_s": 600, "sky_sb_mag_arcsec2": 22.0 },
                { "bandpass": "LSST_r", "exposure_s": 600, "sky_sb_mag_arcsec2": 21.0 },
                { "bandpass": "LSST_i", "exposure_s": 600, "sky_sb_mag_arcsec2": 20.4 }
            ],
            "render": { "kind": "artificial", "boundary": "fill" },
            "outputs": {
                "directory": out_z,
                "retain": [],
                "rgb": {
                    "filename": "zero_art.png",
                    "preset": "galaxy",
                    "disable_white_balance": true,
                    "scales": [1.05, 1.0, 0.95],
                    "minimum": -0.02,
                    "origin": "upper",
                    "hdr_diffuse_strength": 0.4,
                    "hdr_diffuse_ref_percentile": 98.5,
                    "hdr_highlight_rolloff": 0.0,
                    "desaturate_cores": 0.0,
                    "disable_tame_halos": true,
                    "neutral_shadows": 0.12
                }
            },
            "execution": seed("000000000000d301")
        }),
    );
    let after_count = std::fs::read_dir(e_zero.dir.join("artifacts/objects")).unwrap().count();
    assert_eq!(before_count, after_count, "retain: [] must write zero new artifacts to disk");
    assert_eq!(sim_z["result"]["stages"]["rgb"]["diagnostics"]["white_balance_applied"], false);
    assert!(std::path::Path::new(&out_z).join("zero_art.png").is_file());

    // 2b. Upfront RGB validation rejects invalid `hdr_diffuse_ref_percentile` BEFORE writing artifacts or FITS!
    let bad_rgb_dir = e_zero.path("bad-rgb-out");
    let before_bad = std::fs::read_dir(e_zero.dir.join("artifacts/objects")).unwrap().count();
    let bad_rgb_err = e_zero.err(
        "simulate",
        json!({
            "population": { "isochrone": { "artifact_id": iso_z }, "normalization": { "kind": "count", "value": 1000 }, "distance": { "value": 3, "unit": "Mpc" } },
            "source": { "spatial_model": { "kind": "plummer", "scale_radius": { "value": 30, "unit": "pc" } }, "geometry": { "width": 31, "height": 31, "pixel_scale_arcsec": 0.2 } },
            "psf": { "kind": "gaussian", "fwhm": { "value": 0.6, "unit": "arcsec" }, "width": 11, "height": 11 },
            "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" }, "read_noise_electrons": 4.0 },
            "observations": [
                { "bandpass": "LSST_g", "exposure_s": 600, "sky_sb_mag_arcsec2": 22.0 },
                { "bandpass": "LSST_i", "exposure_s": 600, "sky_sb_mag_arcsec2": 20.4 }
            ],
            "render": { "kind": "artificial", "boundary": "fill" },
            "outputs": {
                "directory": bad_rgb_dir,
                "export_formats": ["fits"],
                "rgb": { "filename": "bad.png", "preset": "galaxy", "hdr_diffuse_ref_percentile": 101.0 }
            },
            "execution": seed("000000000000d302")
        }),
    );
    assert_eq!(bad_rgb_err["code"], "INVALID_PARAMETER");
    assert_eq!(bad_rgb_err["path"], "/outputs/rgb/hdr_diffuse_ref_percentile");
    assert_eq!(std::fs::read_dir(e_zero.dir.join("artifacts/objects")).unwrap().count(), before_bad, "upfront RGB error must leave zero artifacts");
    assert!(!std::path::Path::new(&bad_rgb_dir).join("LSST_g_image.fits").exists(), "upfront RGB error must write zero FITS files");

    // 2c. Byte-identical PNG parity between `simulate.outputs.rgb` and standalone `image.rgb`
    //     with `origin: "upper"`, active HDR, `hdr_diffuse_ref_percentile`, `minimum`, and `0.0` disables + `disable_tame_halos`.
    let par_dir = e_zero.path("rgb-parity");
    let sim_par = e_zero.ok(
        "simulate",
        json!({
            "population": { "isochrone": { "artifact_id": iso_z }, "normalization": { "kind": "count", "value": 3000 }, "distance": { "value": 3, "unit": "Mpc" } },
            "source": { "spatial_model": { "kind": "plummer", "scale_radius": { "value": 30, "unit": "pc" } }, "geometry": { "width": 65, "height": 65, "pixel_scale_arcsec": 0.2 } },
            "psf": { "kind": "gaussian", "fwhm": { "value": 0.6, "unit": "arcsec" }, "width": 15, "height": 15 },
            "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" }, "read_noise_electrons": 4.0 },
            "observations": [
                { "bandpass": "LSST_g", "exposure_s": 600, "sky_sb_mag_arcsec2": 22.0 },
                { "bandpass": "LSST_r", "exposure_s": 600, "sky_sb_mag_arcsec2": 21.0 },
                { "bandpass": "LSST_i", "exposure_s": 600, "sky_sb_mag_arcsec2": 20.4 }
            ],
            "render": { "kind": "artificial", "boundary": "fill" },
            "outputs": {
                "directory": par_dir,
                "retain": ["observations"],
                "rgb": {
                    "filename": "sim_par.png",
                    "preset": "galaxy",
                    "max_size": 65,
                    "origin": "upper",
                    "minimum": -0.02,
                    "hdr_diffuse_strength": 0.5,
                    "hdr_diffuse_ref_percentile": 98.5,
                    "hdr_highlight_rolloff": 0.0,
                    "desaturate_cores": 0.0,
                    "disable_tame_halos": true
                }
            },
            "execution": seed("000000000000d303")
        }),
    );
    let par_obs: Vec<String> =
        sim_par["result"]["stages"]["observations"].as_array().unwrap().iter().map(|o| o["observation_artifact_id"].as_str().unwrap().to_string()).collect();
    let img_par_path = e_zero.path("rgb-parity/img_par.png");
    let img_par = e_zero.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": par_obs[0], "bandpass": "LSST_g" },
                { "image": par_obs[1], "bandpass": "LSST_r" },
                { "image": par_obs[2], "bandpass": "LSST_i" }
            ],
            "preset": "galaxy",
            "max_size": 65,
            "origin": "upper",
            "minimum": -0.02,
            "hdr_diffuse_strength": 0.5,
            "hdr_diffuse_ref_percentile": 98.5,
            "hdr_highlight_rolloff": 0.0,
            "desaturate_cores": 0.0,
            "disable_tame_halos": true,
            "destination": img_par_path,
            "overwrite": true
        }),
    );
    assert_eq!(
        std::fs::read(std::path::Path::new(&par_dir).join("sim_par.png")).unwrap(),
        std::fs::read(&img_par_path).unwrap(),
        "simulate.outputs.rgb and standalone image.rgb must produce byte-identical PNGs"
    );
    // Negative `minimum` on `preset: "galaxy"` suppresses implicit negative `black_sigma` (no double lift).
    let img_explicit_bs0 = e_zero.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": par_obs[0], "bandpass": "LSST_g" },
                { "image": par_obs[1], "bandpass": "LSST_r" },
                { "image": par_obs[2], "bandpass": "LSST_i" }
            ],
            "preset": "galaxy",
            "max_size": 65,
            "origin": "upper",
            "minimum": -0.02,
            "black_sigma": 0.0,
            "hdr_diffuse_strength": 0.5,
            "hdr_diffuse_ref_percentile": 98.5,
            "hdr_highlight_rolloff": 0.0,
            "desaturate_cores": 0.0,
            "disable_tame_halos": true
        }),
    );
    assert_eq!(
        img_par["result"]["diagnostics"]["luma_percentiles"], img_explicit_bs0["result"]["diagnostics"]["luma_percentiles"],
        "explicit negative minimum must suppress galaxy preset's implicit negative black_sigma"
    );

    // 3. `population.sample-fraction` reports `brightest_apparent_mag` & `frac_num_brighter_than_limit`
    //    and `system.estimate` works on `simulate` + numeric MIST `version: 1.2` deserializes cleanly.
    let sf = e.ok(
        "population.sample-fraction",
        json!({
            "isochrone": { "artifact_id": iso },
            "mag_limit": { "magnitude": 27.0, "band": "LSST_i" },
            "distance": { "value": 5, "unit": "Mpc" }
        }),
    );
    assert!(sf["result"]["brightest_apparent_mag"].as_f64().unwrap().is_finite());
    assert!(sf["result"]["frac_num_brighter_than_limit"].as_f64().unwrap() <= sf["result"]["sample_fraction"]["frac_num_sampled"].as_f64().unwrap() + 1e-12);

    let est = e.ok("system.estimate", json!({ "operation": "simulate", "request": artpop_service::ops::system::example("simulate") }));
    assert_eq!(est["result"]["image_pixels"], 512 * 384);
    assert_eq!(est["result"]["num_bands"], 3);

    let v_num = e.ok("system.validate", json!({ "operation": "data.fetch", "request": { "photometric_system": "LSST", "version": 1.2 } }));
    assert_eq!(v_num["result"]["resolved_request"]["version"], "1.2");
}

#[test]
fn issue7_bright_intervals_total_mag_smooth_only_estimate_and_sample_fraction() {
    let e = Env::new("issue7-pop");
    let iso = e.fixture_isochrone();

    // 1. `population.sample-fraction` accepts full `normalization` and predicts drawn/kept/bright_intervals counts.
    let sf = e.ok(
        "population.sample-fraction",
        json!({
            "isochrone": { "artifact_id": iso },
            "normalization": { "kind": "current_mass", "value": 1.0e9, "unit": "Msun" },
            "mag_limit": { "magnitude": 29.0, "band": "LSST_i" },
            "distance": { "value": 16.5, "unit": "Mpc" }
        }),
    );
    let artpop_draws = sf["result"]["expected_draws"].as_u64().unwrap();
    let bright_draws = sf["result"]["bright_intervals_expected_draws"].as_u64().unwrap();
    let kept_est = sf["result"]["expected_kept_stars"].as_u64().unwrap();
    assert!(artpop_draws > bright_draws * 5, "artpop={artpop_draws} bright={bright_draws}");
    assert_eq!(bright_draws, kept_est);

    // 2. `system.estimate` defaults missing nested `schema_version`, respects `mag_limit`, and flags `exceeds_max_stars`.
    let cap = bright_draws * 2;
    let est = e.ok(
        "system.estimate",
        json!({
            "operation": "population.build",
            "request": {
                "isochrone": { "artifact_id": iso },
                "normalization": { "kind": "current_mass", "value": 1.0e9, "unit": "Msun" },
                "mag_limit": { "magnitude": 29.0, "band": "LSST_i" },
                "distance": { "value": 16.5, "unit": "Mpc" },
                "execution": { "max_stars": cap }
            }
        }),
    );
    assert_eq!(est["result"]["exceeds_max_stars"], true);
    assert!(est["result"]["stars"]["expected_draws"].as_u64().unwrap() > cap);
    assert!(est["result"]["stars"]["bright_intervals_expected_draws"].as_u64().unwrap() < cap);
    assert!(est["result"]["stars"]["hint"].as_str().unwrap().contains("bright_intervals"));

    // 3. `population.build` hits actionable RESOURCE_LIMIT under artpop_012, but succeeds cleanly under `bright_intervals`!
    let err = e.err(
        "population.build",
        json!({
            "isochrone": { "artifact_id": iso },
            "normalization": { "kind": "current_mass", "value": 1.0e9, "unit": "Msun" },
            "mag_limit": { "magnitude": 29.0, "band": "LSST_i" },
            "distance": { "value": 16.5, "unit": "Mpc" },
            "sampling": { "mode": "artpop_012" },
            "execution": { "seed": 42, "max_stars": cap }
        }),
    );
    assert_eq!(err["code"], "RESOURCE_LIMIT");
    assert!(err["message"].as_str().unwrap().contains("bright_intervals"));
    assert!(err["details"]["suggestions"].as_array().unwrap().len() >= 2);

    let bi = e.ok(
        "population.build",
        json!({
            "isochrone": { "artifact_id": iso },
            "normalization": { "kind": "current_mass", "value": 1.0e9, "unit": "Msun" },
            "mag_limit": { "magnitude": 29.0, "band": "LSST_i" },
            "distance": { "value": 16.5, "unit": "Mpc" },
            "sampling": { "mode": "bright_intervals" },
            "execution": { "seed": 42, "max_stars": cap }
        }),
    );
    assert_eq!(bi["result"]["components"][0]["sampling"]["evolved_faint_transferred"], 0);
    let m_bi = bi["result"]["total_mass_msun"].as_f64().unwrap();
    assert!(((m_bi - 1.0e9) / 1.0e9).abs() < 0.03, "m_bi={m_bi}");

    // 4. `resolved: false` + `normalization: {"kind": "total_mag", ...}` needs no seed, emits zero ALL_UNRESOLVED warnings,
    //    and hits the exact requested apparent magnitude!
    let smooth_only = e.ok(
        "population.build",
        json!({
            "isochrone": { "artifact_id": iso },
            "normalization": { "kind": "total_mag", "band": "LSST_r", "value": 22.3 },
            "distance": { "value": 16.5, "unit": "Mpc" },
            "extinction_mag": { "LSST_g": 0.4, "LSST_r": 0.3, "LSST_i": 0.2 },
            "resolved": false
        }),
    );
    assert_eq!(smooth_only["result"]["num_stars_discrete"], 0);
    assert!(!smooth_only["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "ALL_UNRESOLVED"));
    let pid = id(&smooth_only, "population_artifact_id");
    let phot = e.ok("population.photometry", json!({ "artifact_id": pid, "bands": ["LSST_r"] }));
    let got_r = phot["result"]["total_mag"]["LSST_r"].as_f64().unwrap();
    assert!((got_r - 22.3).abs() < 1e-10, "got_r={got_r}");

    // Reject conflicting `resolved: false` + `mag_limit`.
    let conflict = e.err(
        "population.build",
        json!({
            "isochrone": { "artifact_id": iso },
            "normalization": { "kind": "total_mag", "band": "LSST_r", "value": 22.3 },
            "mag_limit": { "magnitude": 28.0, "band": "LSST_r" },
            "resolved": false
        }),
    );
    assert_eq!(conflict["code"], "INVALID_PARAMETER");
    assert_eq!(conflict["path"], "/mag_limit");
}

#[test]
fn issue7_disk_model_subframe_grid_spiral_rgb_and_warning_dedup() {
    let e = Env::new("issue7-spatial-rgb");
    let iso = e.fixture_isochrone();

    // 1. Native edge-on `disk` spatial model (both discrete stars and smooth light).
    let disk_src = e.ok(
        "source.build",
        json!({
            "population": {
                "isochrone": { "artifact_id": iso },
                "normalization": { "kind": "total_mag", "band": "LSST_i", "value": 14.5 },
                "distance": { "value": 16.5, "unit": "Mpc" },
                "mag_limit": { "magnitude": 28.5, "band": "LSST_i" },
                "sampling": { "mode": "bright_intervals" }
            },
            "spatial_model": {
                "kind": "disk",
                "scale_radius": { "value": 4.0, "unit": "arcsec" },
                "scale_height": { "value": 0.6, "unit": "arcsec" },
                "inclination_deg": 90.0,
                "position_angle": { "value": 0.0, "unit": "deg" },
                "vertical_profile": "sech2"
            },
            "geometry": { "width": 121, "height": 121, "pixel_scale_arcsec": 0.2 },
            "smooth_light": true,
            "execution": seed("000000000000e101")
        }),
    );
    let disk_id = id(&disk_src, "source_artifact_id");
    let disk_smooth = e.ok("image.smooth", json!({ "source": disk_id, "bandpass": "LSST_i", "zpt": 27.0 }));
    assert_eq!(disk_smooth["result"]["smooth_components"][0]["profile"], "disk");
    let cap = disk_smooth["result"]["smooth_components"][0]["captured_in_frame"].as_f64().unwrap();
    let intr = disk_smooth["result"]["smooth_components"][0]["intrinsic_total"].as_f64().unwrap();
    assert!(cap > 0.85 * intr && cap <= intr * 1.02, "disk flux cap={cap} intr={intr}");

    // 2. Compact sub-frame `Grid` (21x21) placed with `offset_pixels: [30, -20]` on a 121x121 frame!
    let mut stamp = vec![vec![0.0; 21]; 21];
    stamp[10][10] = 100.0; // hot center cell at (10, 10) -> should land at (60 + 30, 60 - 20) = (90, 40)
    let grid_id = id(&e.ok("spatial.grid-build", json!({ "width": 21, "height": 21, "weights_yx": stamp })), "spatial_grid_artifact_id");
    let sub_src = id(
        &e.ok(
            "source.build",
            json!({
                "population": {
                    "isochrone": { "artifact_id": iso },
                    "normalization": { "kind": "total_mag", "band": "LSST_i", "value": 18.0 },
                    "distance": { "value": 10.0, "unit": "Mpc" },
                    "resolved": false
                },
                "spatial_model": { "kind": "grid", "grid": grid_id },
                "geometry": { "width": 121, "height": 121, "pixel_scale_arcsec": 0.2 },
                "offset_pixels": [30.0, -20.0],
                "smooth_light": true
            }),
        ),
        "source_artifact_id",
    );
    let sub_obs = e.ok("observe.ideal", json!({ "source": sub_src, "bandpass": "LSST_i", "output_zpt": 27.0 }));
    let sub_oid = id(&sub_obs, "observation_artifact_id");
    let cut = e.ok("observation.inspect", json!({ "artifact_id": sub_oid, "cutout": { "x0": 89, "y0": 39, "width": 3, "height": 3 } }));
    let vals = cut["result"]["cutout"]["values_yx"].as_array().unwrap();
    let center_flux = vals[1][1].as_f64().unwrap();
    let expected_flux = 10f64.powf(0.4 * (27.0 - 18.0));
    assert!((center_flux / expected_flux - 1.0).abs() < 1e-10, "sub-frame grid missed target pixel: {center_flux} vs {expected_flux}");

    // 3. Improved `spiral` with `arm_start_radius` and `flocculence` + fast parallel `source.compose`.
    let spiral_src = id(
        &e.ok(
            "source.build",
            json!({
                "population": {
                    "isochrone": { "artifact_id": iso },
                    "normalization": { "kind": "total_mag", "band": "LSST_r", "value": 17.0 },
                    "distance": { "value": 16.5, "unit": "Mpc" },
                    "resolved": false
                },
                "spatial_model": {
                    "kind": "spiral",
                    "scale_radius": { "value": 3.0, "unit": "arcsec" },
                    "arms": 2,
                    "arm_start_radius": 0.5,
                    "flocculence": 0.35
                },
                "geometry": { "width": 121, "height": 121, "pixel_scale_arcsec": 0.2 },
                "offset_pixels": [-20.0, 20.0],
                "smooth_light": true
            }),
        ),
        "source_artifact_id",
    );
    let scene_id = id(&e.ok("source.compose", json!({ "sources": [disk_id, sub_src, spiral_src] })), "source_artifact_id");

    // 4. Observe artificially in g, r, i -> verify exact halo-immune `sky_sigmas`, `white_balance: none`,
    //    `disable_white_balance: true`, `white_balance: color`, `crop`, and 16-bit PNG!
    let mut obs_ids = Vec::new();
    let mut expected_sigs = Vec::new();
    for (idx, (bp, sky_sb)) in [("LSST_g", 22.2), ("LSST_r", 21.2), ("LSST_i", 20.4)].iter().enumerate() {
        let obs = e.ok(
            "observe.artificial",
            json!({
                "source": scene_id,
                "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" }, "read_noise_electrons": 5.0 },
                "bandpass": bp,
                "exposure_s": 180.0,
                "sky_sb_mag_arcsec2": sky_sb,
                "psf": { "kind": "moffat", "fwhm": { "value": 0.65, "unit": "arcsec" }, "width": 21, "height": 21 },
                "boundary": "fill",
                "execution": seed(&format!("000000000000e20{idx}"))
            }),
        );
        let sky = obs["result"]["sky_counts"].as_f64().unwrap();
        let cal = obs["result"]["calibration"].as_f64().unwrap();
        expected_sigs.push(cal * (sky + 25.0).sqrt());
        obs_ids.push(id(&obs, "observation_artifact_id"));
    }

    let rgb_none = e.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": obs_ids[0], "bandpass": "LSST_g" },
                { "image": obs_ids[1], "bandpass": "LSST_r" },
                { "image": obs_ids[2], "bandpass": "LSST_i" }
            ],
            "preset": "galaxy",
            "white_balance": { "kind": "none" }
        }),
    );
    assert_eq!(rgb_none["result"]["diagnostics"]["white_balance_applied"], false);
    assert!(!rgb_none["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "WHITE_BALANCE_SKIPPED"));
    for (k, &want) in expected_sigs.iter().enumerate() {
        let got = rgb_none["result"]["diagnostics"]["sky_sigmas"][k].as_f64().unwrap();
        assert!((got - want).abs() / want < 1e-12, "band {k} sky_sigma got={got} want={want}");
    }

    let rgb_dis = e.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": obs_ids[0], "bandpass": "LSST_g" },
                { "image": obs_ids[1], "bandpass": "LSST_r" },
                { "image": obs_ids[2], "bandpass": "LSST_i" }
            ],
            "preset": "galaxy",
            "disable_white_balance": true
        }),
    );
    assert_eq!(rgb_dis["result"]["diagnostics"]["white_balance_applied"], false);
    assert!(!rgb_dis["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "WHITE_BALANCE_SKIPPED"));

    let rgb_color_crop16 = e.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": obs_ids[0], "bandpass": "LSST_g" },
                { "image": obs_ids[1], "bandpass": "LSST_r" },
                { "image": obs_ids[2], "bandpass": "LSST_i" }
            ],
            "preset": "galaxy",
            "white_balance": { "kind": "color", "reference_magnitudes": [0.95, 0.35, 0.0] },
            "crop": { "x0": 30, "y0": 30, "width": 60, "height": 50 },
            "bit_depth": 16
        }),
    );
    assert_eq!(rgb_color_crop16["result"]["width"], 60);
    assert_eq!(rgb_color_crop16["result"]["height"], 50);
    assert_eq!(rgb_color_crop16["result"]["diagnostics"]["bit_depth"], 16);
    assert_eq!(rgb_color_crop16["result"]["diagnostics"]["white_balance_applied"], true);

    // 5. `artifact.list` reports `total_bytes`.
    let listed = e.ok("artifact.list", json!({}));
    assert!(listed["result"]["total_bytes"].as_u64().unwrap() > 0);

    // 6. Verify `source.compose` preserves per-child `star_index` ([0,1,0,1,2], not global [0,1,2,3,4])
    //    and named `white_balance: {"kind": "color", "reference_magnitudes": {...}}` is order-independent in 3-band mode!
    let inl_a = id(
        &e.ok(
            "source.build",
            json!({
                "inline_stars": [
                    { "x_pixel": 10.0, "y_pixel": 10.0, "apparent_magnitudes": { "LSST_i": 20.0 } },
                    { "x_pixel": 11.0, "y_pixel": 11.0, "apparent_magnitudes": { "LSST_i": 21.0 } }
                ],
                "geometry": { "width": 31, "height": 31 }
            }),
        ),
        "source_artifact_id",
    );
    let inl_b = id(
        &e.ok(
            "source.build",
            json!({
                "inline_stars": [
                    { "x_pixel": 12.0, "y_pixel": 12.0, "apparent_magnitudes": { "LSST_i": 22.0 } },
                    { "x_pixel": 13.0, "y_pixel": 13.0, "apparent_magnitudes": { "LSST_i": 23.0 } },
                    { "x_pixel": 14.0, "y_pixel": 14.0, "apparent_magnitudes": { "LSST_i": 24.0 } }
                ],
                "geometry": { "width": 31, "height": 31 }
            }),
        ),
        "source_artifact_id",
    );
    let comp_ab = id(&e.ok("source.compose", json!({ "sources": [inl_a, inl_b] })), "source_artifact_id");
    let q_ab = e.ok("source.query", json!({ "artifact_id": comp_ab, "columns": ["component", "star_index"] }));
    assert_eq!(q_ab["result"]["rows"], json!([[0, 0], [0, 1], [1, 0], [1, 1], [1, 2]]));

    let rgb_named_3band = e.ok(
        "image.rgb",
        json!({
            "red": obs_ids[2],
            "green": obs_ids[1],
            "blue": obs_ids[0],
            "preset": "galaxy",
            "white_balance": { "kind": "color", "reference_magnitudes": { "LSST_g": 0.95, "LSST_r": 0.35, "LSST_i": 0.0 } }
        }),
    );
    let eff = &rgb_named_3band["result"]["diagnostics"]["effective_scales"];
    let b_over_r = eff[2].as_f64().unwrap() / eff[0].as_f64().unwrap();
    assert!((b_over_r - 10f64.powf(0.4 * 0.95)).abs() < 1e-10, "3-band named color WB b/r={b_over_r}");

    // `system.estimate` emits ESTIMATE_FALLBACK warning when isochrone cannot be resolved.
    let est_fb = e.ok(
        "system.estimate",
        json!({
            "operation": "population.build",
            "request": {
                "isochrone": { "artifact_id": "sha256:0000000000000000000000000000000000000000000000000000000000000000" },
                "normalization": { "kind": "current_mass", "value": 1e6 }
            }
        }),
    );
    assert!(est_fb["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "ESTIMATE_FALLBACK"));

    // 7. MIST off-grid interpolation warnings (`EXTRAPOLATED_TAIL` / `EEP_MISALIGNED`) are deduplicated per process.
    let dir = "MIST_v1.2_vvcrit0.4_LSST";
    for feh in artpop_core::mist::feh_grid() {
        let mut txt = synthetic_mist(feh, 0.4, &[10.0], feh * 0.1);
        if (feh - (-1.0)).abs() < 1e-6 {
            // Add an extra tail row and shifted EEP at [Fe/H] = -1.0 to trigger both warnings on [-1.25, -1.0].
            txt = txt.replace("# number of EEPs, cols =     4   13", "# number of EEPs, cols =     5   13");
            txt = txt.replace("500 1.0000000000000000E1", "505 1.0000000000000000E1");
            txt = txt.trim_end().to_string();
            txt.push_str("\n600 1.0000000000000000E1 9.0000000000000000E-1 8.9000000000000000E-1 3.600000 -0.100000 5.000000 4.000000 3.500000 3.000000 2.700000 2.500000 4.0\n\n\n");
        }
        e.write(&format!("grid/{dir}/{}", artpop_core::mist::file_name(feh, 0.4, "LSST")), &txt);
    }
    e.ok("data.import", json!({ "path": e.path(&format!("grid/{dir}")) }));
    let first = e.ok("isochrone.mist", json!({ "version": "1.2", "log_age_yr": 10.0, "feh": -1.1, "photometric_systems": ["LSST"] }));
    assert!(first["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "EXTRAPOLATED_TAIL"));
    assert!(first["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "EEP_MISALIGNED"));
    let second = e.ok("isochrone.mist", json!({ "version": "1.2", "log_age_yr": 10.0, "feh": -1.15, "photometric_systems": ["LSST"] }));
    assert!(!second["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "EXTRAPOLATED_TAIL"), "should deduplicate per bracket in the same Service");
    assert!(!second["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "EEP_MISALIGNED"), "should deduplicate per bracket in the same Service");
}

#[test]
fn mist_v2_5_fast_mirror_targeted_fetch_merge_and_fallback() {
    use sha2::Digest as _;
    use std::collections::BTreeMap;
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    let synth_roman = |feh: f64, afe: f64, rot: f64| -> Vec<u8> {
        let mut s = format!(
            "# MIST version number  = 2.5\n\
             # MESA revision number =    11701\n\
             # photometric system   = Roman (AB)\n\
             # ----\n\
             #  Yinit        Zinit   [Fe/H]   [a/Fe]  v/vcrit\n\
             # 0.2582  7.07035E-03  {feh:7.2}  {afe:7.2}  {rot:6.2}\n\
             # ----\n\
             # number of isochrones = 1\n\
             # extinction:   Av, Rv =  0.000 0.000\n\
             # ----\n\
             # number of EEPs, cols = 3 16\n\
             # 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16\n\
             # EEP log10_isochrone_age_yr initial_mass star_mass log_Teff log_R log_g log_L [Fe/H]_init [Fe/H] Roman_F062 Roman_F106 Roman_F158 Roman_F184 Roman_F213 phase\n"
        );
        for (i, m) in [0.5, 0.8, 1.0].iter().enumerate() {
            let base = 10.0 + feh * 2.0 + afe * 5.0 - *m;
            s.push_str(&format!(
                "{} 10.0 {m} {m} 3.7 0.0 4.5 0.0 {feh} {feh} {} {} {} {} {} 0\n",
                200 + i,
                base + 0.5,
                base + 0.2,
                base,
                base - 0.1,
                base - 0.2
            ));
        }
        s.into_bytes()
    };
    let sha_hex = |b: &[u8]| -> String { sha2::Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect() };

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let base_http = format!("http://{addr}");

    // Build zstd assets:
    //  - (-1.5, 0.4), (-1.75, 0.4): valid mirror files
    //  - (-2.5, 0.4): multi-frame zstd asset whose first HTTP attempt returns 503 (tests 5xx retry + multi-frame zstd)
    //  - (-1.5, 0.0): tampered SHA-256 bytes
    //  - (-1.25, 0.4): header-vs-filename mismatch (header reports feh=-1.00)
    //  - (-1.0, 0.4): oversized HTTP body (> declared compressed_bytes)
    //  - (-2.0, 0.4): listed in index, but missing (404) on server to test auto fallback to upstream `.txz`
    let mut routes: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut index_files = Vec::new();
    for &(feh, afe, mode) in &[
        (-1.5, 0.4, "ok"),
        (-1.75, 0.4, "ok"),
        (-2.5, 0.4, "retry_multiframe"),
        (-1.5, 0.0, "tamper"),
        (-1.25, 0.4, "bad_hdr"),
        (-1.0, 0.4, "oversize"),
        (-2.0, 0.4, "missing_404"),
    ] {
        let name = artpop_core::mist::file_name_for(artpop_core::mist::MistVersion::V2_5, feh, afe, 0.4, "Roman");
        let asset = format!("{name}.zst");
        let raw = if mode == "bad_hdr" { synth_roman(-1.0, afe, 0.4) } else { synth_roman(feh, afe, 0.4) };
        let zst = if mode == "retry_multiframe" {
            let mid = raw.len() / 2;
            let mut combined = ruzstd::encoding::compress_to_vec(&raw[..mid], ruzstd::encoding::CompressionLevel::Fastest);
            combined.extend_from_slice(&ruzstd::encoding::compress_to_vec(&raw[mid..], ruzstd::encoding::CompressionLevel::Fastest));
            combined
        } else {
            ruzstd::encoding::compress_to_vec(raw.as_slice(), ruzstd::encoding::CompressionLevel::Fastest)
        };
        let mut served = zst.clone();
        match mode {
            "tamper" => {
                let last = served.len() - 1;
                served[last] ^= 0xFF;
            }
            "oversize" => {
                served.extend_from_slice(b"EXTRA_TRAILING_BYTES");
            }
            _ => {}
        }
        if mode != "missing_404" {
            routes.insert(format!("/assets/{asset}"), served);
        }
        index_files.push(json!({
            "name": name,
            "asset": asset,
            "feh": feh,
            "afe": afe,
            "rotation": 0.4,
            "compressed_bytes": zst.len(),
            "compressed_sha256": sha_hex(&zst),
            "bytes": raw.len(),
            "sha256": sha_hex(&raw),
        }));
    }
    let index_json = serde_json::to_vec(&json!({
        "schema_version": "1",
        "mist_version": "2.5",
        "asset_base_url": format!("{base_http}/assets"),
        "systems": { "Roman": { "files": index_files } },
    }))
    .unwrap();
    let index_sha = sha_hex(&index_json);
    routes.insert("/mist-v2.5-index.json".into(), index_json);
    routes.insert("/bad-index.json".into(), b"{not valid json".to_vec());

    // Build an upstream fallback Roman.txz containing rot=0.0 (-1.5, 0.4) and rot=0.4 (-2.0, 0.4).
    let mut tar_buf = Vec::new();
    {
        let mut tb = tar::Builder::new(&mut tar_buf);
        for &(feh, afe, rot) in &[(-1.5, 0.4, 0.0), (-2.0, 0.4, 0.4)] {
            let name = artpop_core::mist::file_name_for(artpop_core::mist::MistVersion::V2_5, feh, afe, rot, "Roman");
            let raw = synth_roman(feh, afe, rot);
            let mut hdr = tar::Header::new_gnu();
            hdr.set_size(raw.len() as u64);
            hdr.set_mode(0o644);
            hdr.set_cksum();
            tb.append_data(&mut hdr, &name, raw.as_slice()).unwrap();
        }
        tb.finish().unwrap();
    }
    let mut xz_enc = lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(1)).unwrap();
    xz_enc.write_all(&tar_buf).unwrap();
    let txz_bytes = xz_enc.finish().unwrap();
    let txz_sha = sha_hex(&txz_bytes);
    // Flip a byte in the trailing XZ stream footer/CRC to verify L3 drain catches tail corruption.
    let mut corrupt_footer_txz = txz_bytes.clone();
    let tail_idx = corrupt_footer_txz.len() - 6;
    corrupt_footer_txz[tail_idx] ^= 0xFF;
    routes.insert("/upstream/Roman.txz".into(), txz_bytes);
    routes.insert("/corrupt-footer/Roman.txz".into(), corrupt_footer_txz);

    let flaky_path = format!("/assets/{}.zst", artpop_core::mist::file_name_for(artpop_core::mist::MistVersion::V2_5, -2.5, 0.4, 0.4, "Roman"));
    let routes = Arc::new(routes);
    let hits: Arc<Mutex<BTreeMap<String, usize>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let stop = Arc::new(AtomicBool::new(false));
    listener.set_nonblocking(true).unwrap();
    let srv_routes = Arc::clone(&routes);
    let srv_hits = Arc::clone(&hits);
    let srv_stop = Arc::clone(&stop);
    let srv_flaky = flaky_path.clone();
    let server = std::thread::spawn(move || {
        while !srv_stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let routes = Arc::clone(&srv_routes);
                    let hits = Arc::clone(&srv_hits);
                    let flaky = srv_flaky.clone();
                    std::thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let mut req_buf = [0u8; 4096];
                        let n = stream.read(&mut req_buf).unwrap_or(0);
                        let req_line = std::str::from_utf8(&req_buf[..n]).unwrap_or("").lines().next().unwrap_or("");
                        let path = req_line.split_whitespace().nth(1).unwrap_or("/").to_string();
                        let count = {
                            let mut map = hits.lock().unwrap();
                            let c = map.entry(path.clone()).or_insert(0);
                            *c += 1;
                            *c
                        };
                        if path == flaky && count == 1 {
                            let _ = stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 9\r\nConnection: close\r\n\r\ntry again");
                        } else if let Some(body) = routes.get(&path) {
                            let hdr = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                            let _ = stream.write_all(hdr.as_bytes());
                            let _ = stream.write_all(body);
                        } else {
                            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found");
                        }
                        let _ = stream.flush();
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let offline = Env::new("mist-v25-mirror-offline");
    let mirror_url = format!("{base_http}/mist-v2.5-index.json");
    let upstream_base = format!("{base_http}/upstream");
    assert_eq!(
        offline.err(
            "data.fetch",
            json!({ "photometric_system": "Roman", "rotation": 0.4, "alpha_enhancements": [0.4], "feh_values": [-1.5], "mirror_index_url": mirror_url })
        )["code"],
        "NETWORK_ERROR"
    );

    let e = Env::new_with_network("mist-v25-mirror");

    // 1. Targeted 1-file mirror fetch (`feh_values: [-1.5]`) with pinned `expected_mirror_index_sha256`
    //    succeeds with zero UNPINNED_CHECKSUM warnings, `requested_slice_complete: true`, and rejects bad index SHA.
    let bad_idx_sha = e.err(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.4,
            "alpha_enhancements": [0.4],
            "feh_values": [-1.5],
            "mirror_index_url": mirror_url,
            "expected_mirror_index_sha256": "0000000000000000000000000000000000000000000000000000000000000000",
        }),
    );
    assert_eq!(bad_idx_sha["code"], "DATA_CORRUPT");

    let f1 = e.ok(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.4,
            "alpha_enhancements": [0.4],
            "feh_values": [-1.5],
            "mirror_index_url": mirror_url,
            "expected_mirror_index_sha256": index_sha,
        }),
    );
    assert_eq!(f1["result"]["fetch_source"], "mirror");
    assert_eq!(f1["result"]["files_downloaded"], 1);
    assert_eq!(f1["result"]["files"], 1);
    assert_eq!(f1["result"]["requested_slice_complete"], true);
    assert_eq!(f1["result"]["full_grid_complete"], false);
    assert_eq!(f1["result"]["requested_feh_values"], json!([-1.5]));
    assert_eq!(f1["result"]["mirror_index_sha256"], index_sha);
    assert_eq!(f1["result"]["sources"].as_array().unwrap().len(), 1);
    assert!(!f1["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "UNPINNED_CHECKSUM"));

    // On-grid `isochrone.mist` works immediately; off-grid reports exact missing [Fe/H] corner hint (including explicit `data_dir`).
    let custom_data_dir = e.path("data");
    let iso_on = e
        .ok("isochrone.mist", json!({ "log_age_yr": 10.0, "feh": -1.5, "alpha_enhancement": 0.4, "photometric_systems": ["Roman"], "magnitude_system": "AB" }));
    assert_eq!(iso_on["status"], "completed");
    let miss_feh = e.err("isochrone.mist", json!({ "log_age_yr": 10.0, "feh": -1.625, "alpha_enhancement": 0.4, "photometric_systems": ["Roman"], "magnitude_system": "AB", "data_dir": custom_data_dir }));
    assert_eq!(miss_feh["code"], "DATA_MISSING");
    assert_eq!(miss_feh["details"]["missing_feh_values"], json!([-1.75]));
    assert_eq!(miss_feh["details"]["fetch_request"]["request"]["feh_values"], json!([-1.75]));
    assert_eq!(miss_feh["details"]["fetch_request"]["request"]["data_dir"], json!(custom_data_dir));

    // 2. Incremental merge via unpinned custom mirror warns UNPINNED_CHECKSUM, skips `-1.5`, downloads `-1.75`,
    //    and preserves both fetch records in `sources[]`.
    let f2 = e.ok(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.4,
            "alpha_enhancements": [0.4],
            "feh_values": [-1.75, -1.5],
            "mirror_index_url": mirror_url,
        }),
    );
    assert_eq!(f2["result"]["fetch_source"], "mirror");
    assert_eq!(f2["result"]["files_downloaded"], 1);
    assert_eq!(f2["result"]["files"], 2);
    assert_eq!(f2["result"]["sources"].as_array().unwrap().len(), 2);
    assert!(f2["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "UNPINNED_CHECKSUM"));
    let m150_asset = format!("/assets/{}.zst", artpop_core::mist::file_name_for(artpop_core::mist::MistVersion::V2_5, -1.5, 0.4, 0.4, "Roman"));
    assert_eq!(hits.lock().unwrap().get(&m150_asset).copied().unwrap_or(0), 1, "-1.5 asset must not be re-downloaded");

    // Off-grid interpolation at -1.625 now succeeds, and re-fetching is an instant cache hit.
    let iso_interp = e.ok(
        "isochrone.mist",
        json!({ "log_age_yr": 10.0, "feh": -1.625, "alpha_enhancement": 0.4, "photometric_systems": ["Roman"], "magnitude_system": "AB" }),
    );
    assert_eq!(iso_interp["status"], "completed");
    let hits_before_warm: usize = hits.lock().unwrap().values().sum();
    let warm = e.ok(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.4,
            "alpha_enhancements": [0.4],
            "feh_values": [-1.75, -1.5],
            "mirror_index_url": mirror_url,
        }),
    );
    assert_eq!(warm["result"]["already_registered"], true);
    assert_eq!(hits.lock().unwrap().values().sum::<usize>(), hits_before_warm);

    // 3. Integrity checks fail immediately as hard errors (even in auto mode) without disturbing existing files:
    //    (a) tampered SHA-256, (b) header-vs-filename mismatch, (c) oversized HTTP body (not retried!).
    let bad = e.err(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.4,
            "alpha_enhancements": [0.0],
            "feh_values": [-1.5],
            "mirror_index_url": mirror_url,
            "base_url": upstream_base,
        }),
    );
    assert_eq!(bad["code"], "DATA_CORRUPT");

    let bad_hdr = e.err(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.4,
            "alpha_enhancements": [0.4],
            "feh_values": [-1.25],
            "mirror_index_url": mirror_url,
            "base_url": upstream_base,
        }),
    );
    assert_eq!(bad_hdr["code"], "MODEL_ALIGNMENT");

    let oversize_asset = format!("/assets/{}.zst", artpop_core::mist::file_name_for(artpop_core::mist::MistVersion::V2_5, -1.0, 0.4, 0.4, "Roman"));
    let oversize_err = e.err(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.4,
            "alpha_enhancements": [0.4],
            "feh_values": [-1.0],
            "mirror_index_url": mirror_url,
            "base_url": upstream_base,
        }),
    );
    assert_eq!(oversize_err["code"], "DATA_CORRUPT");
    assert_eq!(hits.lock().unwrap().get(&oversize_asset).copied().unwrap_or(0), 1, "oversized asset must fail immediately without retrying");

    let still_ok = e.ok(
        "isochrone.mist",
        json!({ "log_age_yr": 10.0, "feh": -1.625, "alpha_enhancement": 0.4, "photometric_systems": ["Roman"], "magnitude_system": "AB" }),
    );
    assert_eq!(still_ok["status"], "completed");

    // 3b. Missing corners spanning BOTH a new [a/Fe] (0.2) and an existing [a/Fe] (0.4) emit both in the fetch hint.
    let mixed_miss = e.err(
        "isochrone.mist",
        json!({ "log_age_yr": 10.0, "feh": -1.25, "alpha_enhancement": 0.3, "photometric_systems": ["Roman"], "magnitude_system": "AB" }),
    );
    assert_eq!(mixed_miss["code"], "DATA_MISSING");
    assert_eq!(mixed_miss["details"]["fetch_request"]["request"]["alpha_enhancements"], json!([0.2, 0.4]));
    assert_eq!(mixed_miss["details"]["fetch_request"]["request"]["feh_values"], json!([-1.25]));

    // 4. Strict `source: "mirror"` rejects unmirrored `rotation: 0.0`.
    let strict_miss = e.err(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.0,
            "alpha_enhancements": [0.4],
            "feh_values": [-1.5],
            "source": "mirror",
            "mirror_index_url": mirror_url,
        }),
    );
    assert_eq!(strict_miss["code"], "DATA_MISSING");

    // 5. Upstream `.txz` rejects bad `expected_sha256`, and `source: "auto"` falls back to pipelined
    //    streaming upstream `.txz` both when a slice is unmirrored (`rotation: 0.0`) AND when a listed
    //    mirror asset returns HTTP 404 (`feh: -2.0`).
    let bad_txz_sha = e.err(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.0,
            "alpha_enhancements": [0.4],
            "feh_values": [-1.5],
            "source": "upstream",
            "base_url": upstream_base,
            "expected_sha256": "0000000000000000000000000000000000000000000000000000000000000000",
        }),
    );
    assert_eq!(bad_txz_sha["code"], "DATA_CORRUPT");

    let fb = e.ok(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.0,
            "alpha_enhancements": [0.4],
            "feh_values": [-1.5],
            "source": "auto",
            "mirror_index_url": mirror_url,
            "base_url": upstream_base,
        }),
    );
    assert_eq!(fb["result"]["fetch_source"], "upstream");
    assert_eq!(fb["result"]["archive_sha256"], txz_sha);
    assert_eq!(fb["result"]["files"], 3);
    assert_eq!(fb["result"]["rotations"], json!([0.0, 0.4]));
    let rot0 = e.ok(
        "isochrone.mist",
        json!({ "log_age_yr": 10.0, "feh": -1.5, "rotation": 0.0, "alpha_enhancement": 0.4, "photometric_systems": ["Roman"], "magnitude_system": "AB" }),
    );
    assert_eq!(rot0["status"], "completed");

    // Per-file HTTP 404 on the mirror (`feh = -2.0`) falls back cleanly to upstream `.txz` in auto mode,
    // and reports `mirror_fallback_reason`.
    let fb_404 = e.ok(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.4,
            "alpha_enhancements": [0.4],
            "feh_values": [-2.0],
            "source": "auto",
            "mirror_index_url": mirror_url,
            "base_url": upstream_base,
        }),
    );
    assert_eq!(fb_404["result"]["fetch_source"], "upstream");
    assert!(fb_404["result"]["mirror_fallback_reason"].as_str().unwrap().contains("404"));
    assert_eq!(fb_404["result"]["files"], 4);

    // 5b. 5xx retry + multi-frame zstd asset (`feh = -2.5`), plus `force: true` re-download.
    let retry_ok = e.ok(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.4,
            "alpha_enhancements": [0.4],
            "feh_values": [-2.5],
            "mirror_index_url": mirror_url,
        }),
    );
    assert_eq!(retry_ok["result"]["fetch_source"], "mirror");
    assert_eq!(hits.lock().unwrap().get(&flaky_path).copied().unwrap_or(0), 2, "503 must retry once and succeed");

    let before_force = hits.lock().unwrap().get(&m150_asset).copied().unwrap_or(0);
    let forced = e.ok(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.4,
            "alpha_enhancements": [0.4],
            "feh_values": [-1.5],
            "force": true,
            "mirror_index_url": mirror_url,
        }),
    );
    assert_eq!(forced["result"]["fetch_source"], "mirror");
    assert_eq!(hits.lock().unwrap().get(&m150_asset).copied().unwrap_or(0), before_force + 1, "force=true must re-download");
    let last_src = forced["result"]["sources"].as_array().unwrap().last().unwrap();
    assert_eq!(last_src["files_added"], 0, "forced refresh must record replacements, not additions");
    assert_eq!(last_src["files_replaced"], 1);

    // 5b2. Explicit `expected_mirror_index_sha256` is NEVER bypassed by a warm cache hit when a different pin is given.
    let bad_warm_pin = e.err(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.4,
            "alpha_enhancements": [0.4],
            "feh_values": [-1.5],
            "mirror_index_url": mirror_url,
            "expected_mirror_index_sha256": "1111111111111111111111111111111111111111111111111111111111111111",
        }),
    );
    assert_eq!(bad_warm_pin["code"], "DATA_CORRUPT");

    // 5b3. Upstream `.txz` missing a requested target reports `requested_slice_complete: false` + `INCOMPLETE_SLICE`.
    let e_inc = Env::new_with_network("mist-v25-incomplete-upstream");
    let inc = e_inc.ok(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.4,
            "alpha_enhancements": [0.4],
            "feh_values": [-2.0, -1.75],
            "source": "upstream",
            "base_url": upstream_base,
        }),
    );
    assert_eq!(inc["result"]["requested_slice_complete"], false);
    assert_eq!(inc["result"]["missing_requested_targets"], json!([{ "feh": -1.75, "afe": 0.4, "rotation": 0.4 }]));
    assert!(inc["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "INCOMPLETE_SLICE"));

    // 5b4. Legacy pre-PR manifest (no `sources` array) preserves its original provenance when upgraded on merge.
    let leg_mp = e_inc.dir.join("data/manifests/mist-v2.5-Roman.json");
    let mut leg_json: Value = serde_json::from_slice(&std::fs::read(&leg_mp).unwrap()).unwrap();
    leg_json.as_object_mut().unwrap().remove("sources");
    std::fs::write(&leg_mp, serde_json::to_vec_pretty(&leg_json).unwrap()).unwrap();
    let leg_merged = e_inc.ok(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.4,
            "alpha_enhancements": [0.4],
            "feh_values": [-1.5],
            "mirror_index_url": mirror_url,
            "expected_mirror_index_sha256": index_sha,
        }),
    );
    let merged_sources = leg_merged["result"]["sources"].as_array().unwrap();
    assert_eq!(merged_sources.len(), 2, "legacy upstream source must be preserved on mirror merge: {merged_sources:?}");
    assert_eq!(merged_sources[0]["fetch_source"], "upstream");
    assert_eq!(merged_sources[0]["archive_sha256"], txz_sha);
    assert_eq!(merged_sources[1]["fetch_source"], "mirror");
    assert_eq!(merged_sources[1]["files_added"], 1);
    assert_eq!(merged_sources[1]["files_replaced"], 0);

    // 5c. Corrupted XZ footer/CRC is caught by L3 drain; malformed/404 mirror index falls back in auto mode;
    //     fetching over an imported external root emits IMPORTED_ROOT_REPLACED.
    let bad_xz = e.err(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.0,
            "alpha_enhancements": [0.4],
            "feh_values": [-1.5],
            "force": true,
            "source": "upstream",
            "base_url": format!("{base_http}/corrupt-footer"),
        }),
    );
    assert_eq!(bad_xz["code"], "DATA_CORRUPT");

    let e_idx_fb = Env::new_with_network("mist-v25-mirror-idx-fb");
    let fb_404_idx = e_idx_fb.ok(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.0,
            "alpha_enhancements": [0.4],
            "feh_values": [-1.5],
            "source": "auto",
            "mirror_index_url": format!("{base_http}/missing-index.json"),
            "base_url": upstream_base,
        }),
    );
    assert_eq!(fb_404_idx["result"]["fetch_source"], "upstream");
    assert!(fb_404_idx["result"]["mirror_fallback_reason"].as_str().is_some());

    let fb_bad_idx = e_idx_fb.ok(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.4,
            "alpha_enhancements": [0.4],
            "feh_values": [-2.0],
            "source": "auto",
            "mirror_index_url": format!("{base_http}/bad-index.json"),
            "base_url": upstream_base,
        }),
    );
    assert_eq!(fb_bad_idx["result"]["fetch_source"], "upstream");
    assert!(fb_bad_idx["result"]["mirror_fallback_reason"].as_str().unwrap().contains("Malformed"));

    let e_imp = Env::new_with_network("mist-v25-mirror-imp-warn");
    let imp_fname = artpop_core::mist::file_name_for(artpop_core::mist::MistVersion::V2_5, -1.75, 0.4, 0.4, "Roman");
    e_imp.write(&format!("external/MIST_v2.5_Roman/{imp_fname}"), std::str::from_utf8(&synth_roman(-1.75, 0.4, 0.4)).unwrap());
    e_imp.ok("data.import", json!({ "path": e_imp.path("external/MIST_v2.5_Roman") }));
    let rep = e_imp.ok(
        "data.fetch",
        json!({
            "photometric_system": "Roman",
            "rotation": 0.4,
            "alpha_enhancements": [0.4],
            "feh_values": [-1.5],
            "mirror_index_url": mirror_url,
        }),
    );
    assert!(rep["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "IMPORTED_ROOT_REPLACED"));

    // 6. `data.list` exposes mirror scope and validation rejects invalid parameter combinations.
    let dl = e.ok("data.list", json!({ "photometric_system": "Roman" }));
    assert!(dl["result"]["fast_mirror_systems"].as_array().unwrap().contains(&json!("Roman")));
    assert_eq!(dl["result"]["fast_mirror_rotations"], json!([0.4]));
    assert_eq!(dl["result"]["fast_mirror_alpha_enhancements"], json!([0.0, 0.4]));
    assert_eq!(dl["result"]["available_remote"][0]["fast_mirror"], true);
    assert_eq!(dl["result"]["available_remote"][0]["fast_mirror_rotations"], json!([0.4]));
    assert_eq!(e.err("data.fetch", json!({ "version": "1.2", "photometric_system": "LSST", "feh_values": [-1.0] }))["code"], "INVALID_PARAMETER");
    assert_eq!(e.err("data.fetch", json!({ "version": "1.2", "photometric_system": "LSST", "source": "mirror" }))["code"], "INVALID_PARAMETER");
    assert_eq!(e.err("data.fetch", json!({ "version": "1.2", "photometric_system": "LSST", "mirror_index_url": mirror_url }))["code"], "INVALID_PARAMETER");
    assert_eq!(e.err("data.fetch", json!({ "photometric_system": "Roman", "source": "mirror", "expected_sha256": "abc" }))["code"], "INVALID_PARAMETER");
    assert_eq!(e.err("data.fetch", json!({ "photometric_system": "Roman", "source": "mirror", "base_url": upstream_base }))["code"], "INVALID_PARAMETER");
    assert_eq!(
        e.err("data.fetch", json!({ "photometric_system": "Roman", "source": "upstream", "mirror_index_url": mirror_url }))["code"],
        "INVALID_PARAMETER"
    );
    assert_eq!(
        e.err("data.fetch", json!({ "photometric_system": "Roman", "expected_sha256": "abc", "expected_mirror_index_sha256": index_sha }))["code"],
        "INVALID_PARAMETER"
    );
    assert_eq!(
        e.err("data.fetch", json!({ "photometric_system": "Roman", "base_url": upstream_base, "expected_mirror_index_sha256": index_sha }))["code"],
        "INVALID_PARAMETER"
    );
    assert_eq!(e.err("data.fetch", json!({ "photometric_system": "Roman", "feh_values": [-2.25] }))["code"], "INVALID_PARAMETER");
    assert_eq!(e.err("data.fetch", json!({ "photometric_system": "Roman", "alpha_enhancements": [0.6], "feh_values": [0.5] }))["code"], "OUT_OF_DOMAIN");

    stop.store(true, Ordering::Relaxed);
    let _ = server.join();
}

#[test]
fn efficiency_guardrails_schema_and_validate_notes() {
    let e = Env::new("efficiency-guardrails");

    // 1. Omitted efficiency on physical/bandpasses/dimensionless filter_curves warns DEFAULT_IDEAL_EFFICIENCY
    //    while preserving resolved_request efficiency = 1.0.
    let phys_omitted =
        e.ok("imager.inspect", json!({ "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" } } }));
    assert!(
        phys_omitted["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "DEFAULT_IDEAL_EFFICIENCY"),
        "omitted efficiency on kind=physical must warn: {phys_omitted}"
    );
    assert_eq!(phys_omitted["resolved_request"]["instrument"]["efficiency"], json!(1.0));

    let phys_explicit_real = e.ok(
        "imager.inspect",
        json!({ "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" }, "efficiency": 0.55 } }),
    );
    assert!(!phys_explicit_real["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "DEFAULT_IDEAL_EFFICIENCY"));

    let phys_explicit_one = e.ok(
        "imager.inspect",
        json!({ "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" }, "efficiency": 1.0 } }),
    );
    assert!(
        !phys_explicit_one["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "DEFAULT_IDEAL_EFFICIENCY" || w["code"] == "EFFICIENCY_ABOVE_UNITY")
    );

    let phys_above_one = e.ok(
        "imager.inspect",
        json!({ "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" }, "efficiency": 1.5 } }),
    );
    assert!(phys_above_one["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "EFFICIENCY_ABOVE_UNITY"));

    // Invalid physical efficiency returns clean non-duplicated pointer `/instrument/efficiency`.
    let phys_neg = e.err(
        "imager.inspect",
        json!({ "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" }, "efficiency": -0.5 } }),
    );
    assert_eq!(phys_neg["code"], "INVALID_PARAMETER");
    assert_eq!(phys_neg["path"], "/instrument/efficiency");

    let bp_omitted = e.ok(
        "imager.inspect",
        json!({ "instrument": { "kind": "bandpasses", "bands": { "g": { "dlam": { "value": 1200, "unit": "Angstrom" }, "lam_eff": { "value": 4800, "unit": "Angstrom" } } } } }),
    );
    assert!(bp_omitted["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "DEFAULT_IDEAL_EFFICIENCY"));

    // Dimensionless throughput filter curve divides out peak transmission, so omitted efficiency warns.
    let dimless_cat = id(
        &e.ok(
            "filters.import",
            json!({ "curves": [{ "name": "box", "wavelength": [4000.0, 5000.0, 6000.0], "transmission": [0.4, 0.4, 0.4], "transmission_kind": "throughput" }] }),
        ),
        "catalog_artifact_id",
    );
    let fc_dimless = e.ok("imager.inspect", json!({ "instrument": { "kind": "filter_curves", "catalog": dimless_cat } }));
    assert!(fc_dimless["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "DEFAULT_IDEAL_EFFICIENCY"));

    // Effective-area filter curves already include total throughput: omitted efficiency=1.0 is exact and silent,
    // and multiplicative corrections (> 1.0) do not emit EFFICIENCY_ABOVE_UNITY.
    let effarea_cat = id(
        &e.ok(
            "filters.import",
            json!({ "curves": [{ "name": "F062", "wavelength": [4800.0, 6200.0, 7600.0], "transmission": [2.0, 2.0, 2.0], "transmission_kind": "effective_area_m2" }] }),
        ),
        "catalog_artifact_id",
    );
    let fc_effarea = e.ok("imager.inspect", json!({ "instrument": { "kind": "filter_curves", "catalog": effarea_cat } }));
    assert!(!fc_effarea["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "DEFAULT_IDEAL_EFFICIENCY"));
    let fc_effarea_scale2 = e.ok("imager.inspect", json!({ "instrument": { "kind": "filter_curves", "catalog": effarea_cat, "efficiency": 2.0 } }));
    assert!(!fc_effarea_scale2["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "EFFICIENCY_ABOVE_UNITY"));

    let inst_zp = e.ok("imager.inspect", json!({ "instrument": { "kind": "instrumental", "zero_points": { "F062": 26.607 } } }));
    assert!(!inst_zp["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "DEFAULT_IDEAL_EFFICIENCY"));

    // 2. Schema examples & exclusiveMinimum: 0.
    let sch_sim = e.ok("system.schema", json!({ "operation": "simulate" }));
    assert_eq!(sch_sim["result"]["example"]["instrument"]["efficiency"], json!(0.55));
    let sch_obs = e.ok("system.schema", json!({ "operation": "observe.artificial" }));
    assert_eq!(sch_obs["result"]["example"]["instrument"]["efficiency"], json!(0.55));

    let sch = e.ok("system.schema", json!({ "operation": "imager.inspect" }));
    let variants = sch["result"]["schema"]["$defs"]["InstrumentSpec"]["oneOf"].as_array().unwrap();
    let phys_variant = variants.iter().find(|v| v["properties"]["kind"]["const"] == "physical").unwrap();
    let eff_schema = &phys_variant["properties"]["efficiency"];
    assert_eq!(eff_schema["type"], "number", "efficiency must remain a plain JSON number in schema: {eff_schema}");
    assert_eq!(eff_schema["default"], json!(1.0));
    assert_eq!(eff_schema["exclusiveMinimum"], json!(0.0));
    assert!(eff_schema["description"].as_str().unwrap().contains("throughput"));

    // 3. `system.validate` surfaces an omission note before resolving `efficiency: 1.0`.
    let val_omitted = e.ok(
        "system.validate",
        json!({
            "operation": "imager.inspect",
            "request": { "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" } } }
        }),
    );
    assert_eq!(val_omitted["result"]["resolved_request"]["instrument"]["efficiency"], json!(1.0));
    assert!(
        val_omitted["result"]["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap_or("").contains("instrument.efficiency was omitted")),
        "system.validate must note omitted physical efficiency: {val_omitted}"
    );
    let val_explicit = e.ok(
        "system.validate",
        json!({
            "operation": "imager.inspect",
            "request": { "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" }, "efficiency": 0.55 } }
        }),
    );
    assert!(val_explicit["result"]["notes"].as_array().unwrap().is_empty());
    let val_fc = e.ok(
        "system.validate",
        json!({
            "operation": "imager.inspect",
            "request": { "instrument": { "kind": "filter_curves", "catalog": effarea_cat } }
        }),
    );
    assert!(
        val_fc["result"]["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap_or("").contains("effective_area_m2")),
        "system.validate must qualify omitted filter_curves efficiency: {val_fc}"
    );
}

#[test]
fn galaxy_preset_intrinsic_colors_and_overrides() {
    let e = Env::new("galaxy-preset-colors");
    let iso = e.fixture_isochrone();
    let pop = id(
        &e.ok(
            "population.build",
            json!({
                "isochrone": { "artifact_id": iso },
                "normalization": { "kind": "count", "value": 4000 },
                "distance": { "value": 2, "unit": "Mpc" },
                "execution": seed("000000000000e101")
            }),
        ),
        "population_artifact_id",
    );
    let src = id(
        &e.ok(
            "source.build",
            json!({
                "population": { "artifact_id": pop },
                "spatial_model": { "kind": "sersic", "effective_radius": { "value": 120, "unit": "pc" }, "sersic_index": 0.9 },
                "geometry": { "width": 81, "height": 81, "pixel_scale_arcsec": 0.2 },
                "execution": seed("000000000000e102")
            }),
        ),
        "source_artifact_id",
    );
    let mut obs_ids = Vec::new();
    for (k, (bp, sb)) in [("LSST_g", 22.2), ("LSST_r", 21.2), ("LSST_i", 20.4)].iter().enumerate() {
        let o = e.ok(
            "observe.artificial",
            json!({
                "source": { "artifact_id": src },
                "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" }, "efficiency": 0.55, "read_noise_electrons": 5.0 },
                "bandpass": bp,
                "exposure_s": 900.0,
                "sky_sb_mag_arcsec2": sb,
                "psf": { "kind": "moffat", "fwhm": { "value": 0.73, "unit": "arcsec" }, "width": 17, "height": 17 },
                "boundary": "fill",
                "output_zpt": 27.0,
                "execution": seed(&format!("000000000000e11{k}"))
            }),
        );
        assert!(!o["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "DEFAULT_IDEAL_EFFICIENCY"));
        obs_ids.push(id(&o, "observation_artifact_id"));
    }

    // Default preset="galaxy": preserves input flux ratios, zero WB shift, zero calibration warnings.
    let gal_def = e.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": obs_ids[0], "bandpass": "LSST_g" },
                { "image": obs_ids[1], "bandpass": "LSST_r" },
                { "image": obs_ids[2], "bandpass": "LSST_i" }
            ],
            "preset": "galaxy"
        }),
    );
    assert_eq!(gal_def["result"]["diagnostics"]["white_balance_applied"], false);
    assert_eq!(gal_def["result"]["diagnostics"]["effective_scales"], json!([1.0, 1.0, 1.0]));
    assert!(gal_def["warnings"].as_array().unwrap().is_empty(), "{:?}", gal_def["warnings"]);

    // Explicit percentile WB still works when opted into.
    let gal_pct = e.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": obs_ids[0], "bandpass": "LSST_g" },
                { "image": obs_ids[1], "bandpass": "LSST_r" },
                { "image": obs_ids[2], "bandpass": "LSST_i" }
            ],
            "preset": "galaxy",
            "white_balance": { "kind": "percentile", "percentile": 99.0 }
        }),
    );
    assert_eq!(gal_pct["result"]["diagnostics"]["white_balance_applied"], true);

    // Preset="cluster" still defaults to stars WB, and disable_white_balance cleanly overrides it.
    let cl_dis = e.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": obs_ids[0], "bandpass": "LSST_g" },
                { "image": obs_ids[1], "bandpass": "LSST_r" },
                { "image": obs_ids[2], "bandpass": "LSST_i" }
            ],
            "preset": "cluster",
            "disable_white_balance": true
        }),
    );
    assert_eq!(cl_dis["result"]["diagnostics"]["white_balance_applied"], false);
    assert_eq!(cl_dis["result"]["diagnostics"]["effective_scales"], json!([1.0, 1.0, 1.0]));
}

#[test]
fn rgb_calibration_warnings_across_observations_convolved_fits_and_wb() {
    let e = Env::new("rgb-cal-warnings");
    let iso = e.fixture_isochrone();
    let pop = id(
        &e.ok(
            "population.build",
            json!({
                "isochrone": { "artifact_id": iso },
                "normalization": { "kind": "count", "value": 3000 },
                "distance": { "value": 2, "unit": "Mpc" },
                "execution": seed("000000000000e201")
            }),
        ),
        "population_artifact_id",
    );
    let src = id(
        &e.ok(
            "source.build",
            json!({
                "population": { "artifact_id": pop },
                "spatial_model": { "kind": "sersic", "effective_radius": { "value": 120, "unit": "pc" }, "sersic_index": 0.9 },
                "geometry": { "width": 65, "height": 65, "pixel_scale_arcsec": 0.2 },
                "execution": seed("000000000000e202")
            }),
        ),
        "source_artifact_id",
    );
    let psf_id = id(
        &e.ok("psf.build", json!({ "kind": "gaussian", "fwhm": { "value": 0.6, "unit": "arcsec" }, "pixel_scale_arcsec": 0.2, "width": 11, "height": 11 })),
        "psf_artifact_id",
    );

    let mut obs_ids = Vec::new();
    for (k, (bp, sb)) in [("LSST_g", 22.2), ("LSST_r", 21.2), ("LSST_i", 20.4)].iter().enumerate() {
        let o = e.ok(
            "observe.artificial",
            json!({
                "source": { "artifact_id": src },
                "instrument": { "kind": "physical", "photometric_systems": ["LSST"], "diameter": { "value": 6.4, "unit": "m" }, "efficiency": 0.55, "read_noise_electrons": 5.0 },
                "bandpass": bp,
                "exposure_s": 900.0,
                "sky_sb_mag_arcsec2": sb,
                "psf": { "artifact_id": psf_id },
                "boundary": "fill",
                "output_zpt": 27.0,
                "execution": seed(&format!("000000000000e21{k}"))
            }),
        );
        obs_ids.push(id(&o, "observation_artifact_id"));
    }

    // 1. Uncalibrated raw_counts warns UNCALIBRATED_RGB_INPUTS; explicit non-uniform scales or data-driven WB silences it.
    let raw_warn = e.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": { "artifact_id": obs_ids[0], "plane": "raw_counts" }, "bandpass": "LSST_g" },
                { "image": { "artifact_id": obs_ids[1], "plane": "raw_counts" }, "bandpass": "LSST_r" },
                { "image": { "artifact_id": obs_ids[2], "plane": "raw_counts" }, "bandpass": "LSST_i" }
            ],
            "preset": "galaxy"
        }),
    );
    assert!(raw_warn["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "UNCALIBRATED_RGB_INPUTS"));

    let raw_scaled = e.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": { "artifact_id": obs_ids[0], "plane": "raw_counts" }, "bandpass": "LSST_g" },
                { "image": { "artifact_id": obs_ids[1], "plane": "raw_counts" }, "bandpass": "LSST_r" },
                { "image": { "artifact_id": obs_ids[2], "plane": "raw_counts" }, "bandpass": "LSST_i" }
            ],
            "preset": "galaxy",
            "scales": [1.4, 1.0, 0.8]
        }),
    );
    assert!(!raw_scaled["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "UNCALIBRATED_RGB_INPUTS"));

    // 2. Variance planes emit dedicated NON_FLUX_RGB_INPUTS rather than UNCALIBRATED_RGB_INPUTS.
    let var_warn = e.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": { "artifact_id": obs_ids[0], "plane": "expected_variance_calibrated" }, "bandpass": "LSST_g" },
                { "image": { "artifact_id": obs_ids[1], "plane": "expected_variance_calibrated" }, "bandpass": "LSST_r" },
                { "image": { "artifact_id": obs_ids[2], "plane": "expected_variance_calibrated" }, "bandpass": "LSST_i" }
            ],
            "preset": "galaxy"
        }),
    );
    assert!(var_warn["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "NON_FLUX_RGB_INPUTS"));
    assert!(!var_warn["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "UNCALIBRATED_RGB_INPUTS"));

    // 3. Mismatched zero points [27, 27, 25]:
    //    - galaxy default -> MIXED_BAND_ZEROPOINTS
    //    - failed Region WB (outside image) -> BOTH WHITE_BALANCE_SKIPPED and MIXED_BAND_ZEROPOINTS
    //    - Color WB [0, 0, 0] -> STILL emits MIXED_BAND_ZEROPOINTS (Color WB assumes calibrated flux)
    //    - tiny compensating scales [1e-20, 1e-20, 6.31e-20] -> ZERO MIXED_BAND_ZEROPOINTS (true relative comparison!)
    let obs_z25 = id(&e.ok("observe.ideal", json!({ "source": { "artifact_id": src }, "bandpass": "LSST_i", "output_zpt": 25.0 })), "observation_artifact_id");
    let mut mixed = json!({
        "bands": [
            { "image": obs_ids[0], "bandpass": "LSST_g" },
            { "image": obs_ids[1], "bandpass": "LSST_r" },
            { "image": obs_z25, "bandpass": "LSST_i" }
        ],
        "preset": "galaxy"
    });
    let mixed_zpt = e.ok("image.rgb", mixed.clone());
    assert!(mixed_zpt["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "MIXED_BAND_ZEROPOINTS"));

    // Bounded scene balancing cannot fully compensate arbitrary zero points.
    mixed["white_balance"] = json!({"kind":"scene"});
    let balanced = e.ok("image.rgb", mixed);
    assert!(balanced["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "MIXED_BAND_ZEROPOINTS"));

    let mixed_failed_wb = e.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": obs_ids[0], "bandpass": "LSST_g" },
                { "image": obs_ids[1], "bandpass": "LSST_r" },
                { "image": obs_z25, "bandpass": "LSST_i" }
            ],
            "preset": "galaxy",
            "white_balance": { "kind": "region", "x_pixel": 5000.0, "y_pixel": 5000.0, "radius_pixels": 5.0 }
        }),
    );
    let failed_codes: Vec<&str> = mixed_failed_wb["warnings"].as_array().unwrap().iter().filter_map(|w| w["code"].as_str()).collect();
    assert!(failed_codes.contains(&"WHITE_BALANCE_SKIPPED"), "codes={failed_codes:?}");
    assert!(failed_codes.contains(&"MIXED_BAND_ZEROPOINTS"), "codes={failed_codes:?}");

    let mixed_color_wb = e.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": obs_ids[0], "bandpass": "LSST_g" },
                { "image": obs_ids[1], "bandpass": "LSST_r" },
                { "image": obs_z25, "bandpass": "LSST_i" }
            ],
            "preset": "galaxy",
            "white_balance": { "kind": "color", "reference_magnitudes": [0.0, 0.0, 0.0] }
        }),
    );
    assert!(mixed_color_wb["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "MIXED_BAND_ZEROPOINTS"));

    let mixed_tiny_comp = e.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": obs_ids[0], "bandpass": "LSST_g" },
                { "image": obs_ids[1], "bandpass": "LSST_r" },
                { "image": obs_z25, "bandpass": "LSST_i" }
            ],
            "preset": "galaxy",
            "scales": [1e-20, 1e-20, 6.3095734448e-20]
        }),
    );
    assert!(
        !mixed_tiny_comp["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "MIXED_BAND_ZEROPOINTS"),
        "tiny compensating scales must not trigger spurious MIXED_BAND_ZEROPOINTS: {:?}",
        mixed_tiny_comp["warnings"]
    );

    // 4. Processed `image.convolve` and exported/re-imported FITS preserve calibration warnings!
    let vega_src = id(
        &e.ok(
            "source.build",
            json!({
                "inline_stars": { "magnitude_system": "Vega", "stars": [{ "x_pixel": 32.0, "y_pixel": 32.0, "apparent_magnitudes": { "LSST_i": 20.0 } }] },
                "geometry": { "width": 65, "height": 65, "pixel_scale_arcsec": 0.2 }
            }),
        ),
        "source_artifact_id",
    );
    let vega_obs =
        id(&e.ok("observe.ideal", json!({ "source": { "artifact_id": vega_src }, "bandpass": "LSST_i", "output_zpt": 27.0 })), "observation_artifact_id");
    let conv_z25 = id(&e.ok("image.convolve", json!({ "image": obs_z25, "psf": { "artifact_id": psf_id } })), "image_artifact_id");
    let conv_vega = id(&e.ok("image.convolve", json!({ "image": vega_obs, "psf": { "artifact_id": psf_id } })), "image_artifact_id");
    let conv_raw = id(
        &e.ok("image.convolve", json!({ "image": { "artifact_id": obs_ids[0], "plane": "raw_counts" }, "psf": { "artifact_id": psf_id } })),
        "image_artifact_id",
    );

    let conv_zpt_warn = e.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": obs_ids[0], "bandpass": "LSST_g" },
                { "image": obs_ids[1], "bandpass": "LSST_r" },
                { "image": conv_z25, "bandpass": "LSST_i" }
            ],
            "preset": "galaxy"
        }),
    );
    assert!(conv_zpt_warn["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "MIXED_BAND_ZEROPOINTS"));

    let conv_vega_warn = e.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": obs_ids[0], "bandpass": "LSST_g" },
                { "image": obs_ids[1], "bandpass": "LSST_r" },
                { "image": conv_vega, "bandpass": "LSST_i" }
            ],
            "preset": "galaxy"
        }),
    );
    assert!(conv_vega_warn["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "MIXED_MAGNITUDE_SYSTEMS"));

    let conv_raw_warn = e.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": conv_raw, "bandpass": "LSST_g" },
                { "image": obs_ids[1], "bandpass": "LSST_r" },
                { "image": obs_ids[2], "bandpass": "LSST_i" }
            ],
            "preset": "galaxy"
        }),
    );
    assert!(conv_raw_warn["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "UNCALIBRATED_RGB_INPUTS"));

    // Exported & re-imported FITS preserve PLANE, BUNIT, ZPT, MAGSYS headers.
    let fits_g = e.path("g_z27.fits");
    let fits_i_z25 = e.path("i_z25.fits");
    let fits_i_vega = e.path("i_vega.fits");
    let fits_g_raw = e.path("g_raw.fits");
    e.ok("artifact.export", json!({ "artifact_id": obs_ids[0], "format": "fits", "plane": "image", "destination": fits_g, "overwrite": true }));
    e.ok("artifact.export", json!({ "artifact_id": obs_z25, "format": "fits", "plane": "image", "destination": fits_i_z25, "overwrite": true }));
    e.ok("artifact.export", json!({ "artifact_id": vega_obs, "format": "fits", "plane": "image", "destination": fits_i_vega, "overwrite": true }));
    e.ok("artifact.export", json!({ "artifact_id": obs_ids[0], "format": "fits", "plane": "raw_counts", "destination": fits_g_raw, "overwrite": true }));

    let imp_g = id(&e.ok("artifact.import", json!({ "format": "fits", "path": fits_g })), "image_artifact_id");
    let imp_z25 = id(&e.ok("artifact.import", json!({ "format": "fits", "path": fits_i_z25 })), "image_artifact_id");
    let imp_vega = id(&e.ok("artifact.import", json!({ "format": "fits", "path": fits_i_vega })), "image_artifact_id");
    let imp_raw = id(&e.ok("artifact.import", json!({ "format": "fits", "path": fits_g_raw })), "image_artifact_id");

    let fits_zpt_warn =
        e.ok("image.rgb", json!({ "bands": [{ "image": imp_g, "bandpass": "LSST_g" }, { "image": imp_z25, "bandpass": "LSST_i" }], "preset": "galaxy" }));
    assert!(fits_zpt_warn["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "MIXED_BAND_ZEROPOINTS"));

    let fits_vega_warn =
        e.ok("image.rgb", json!({ "bands": [{ "image": imp_g, "bandpass": "LSST_g" }, { "image": imp_vega, "bandpass": "LSST_i" }], "preset": "galaxy" }));
    assert!(fits_vega_warn["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "MIXED_MAGNITUDE_SYSTEMS"));

    let fits_raw_warn =
        e.ok("image.rgb", json!({ "bands": [{ "image": imp_raw, "bandpass": "LSST_g" }, { "image": imp_g, "bandpass": "LSST_i" }], "preset": "galaxy" }));
    assert!(fits_raw_warn["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "UNCALIBRATED_RGB_INPUTS"));

    // 5. Re-convolving a calibrated `image` artifact with an ignored `plane: "raw_counts"` must NOT corrupt
    //    its plane metadata into `UNCALIBRATED_RGB_INPUTS`; genuine `MIXED_BAND_ZEROPOINTS` must still fire.
    let reconv_z25 = id(
        &e.ok("image.convolve", json!({ "image": { "artifact_id": conv_z25, "plane": "raw_counts" }, "psf": { "artifact_id": psf_id } })),
        "image_artifact_id",
    );
    let reconv_warn = e.ok(
        "image.rgb",
        json!({
            "bands": [
                { "image": obs_ids[0], "bandpass": "LSST_g" },
                { "image": obs_ids[1], "bandpass": "LSST_r" },
                { "image": reconv_z25, "bandpass": "LSST_i" }
            ],
            "preset": "galaxy"
        }),
    );
    let reconv_codes: Vec<&str> = reconv_warn["warnings"].as_array().unwrap().iter().filter_map(|w| w["code"].as_str()).collect();
    assert!(reconv_codes.contains(&"MIXED_BAND_ZEROPOINTS"), "codes={reconv_codes:?}");
    assert!(!reconv_codes.contains(&"UNCALIBRATED_RGB_INPUTS"), "ignored plane on non-observation must not mark flux as raw_counts: {reconv_codes:?}");

    // 6. Valid flux-density/surface-brightness units with `^2` (`Jy/arcsec^2`, `erg/s/cm^2/Angstrom`) must NOT
    //    trigger `NON_FLUX_RGB_INPUTS`, and FITS `D`-exponent `ZPT = 2.70D+01` must parse cleanly.
    use artpop_service::ops::image::{RgbBandCalibration, collect_rgb_warnings};
    let card_flux_a = RgbBandCalibration::from_fits_cards(&[
        "BUNIT   = 'Jy/arcsec^2'        / surface brightness".into(),
        "ZPT     =             2.70D+01 / FITS Fortran D exponent".into(),
        "MAGSYS  = 'AB'                 / magnitude system".into(),
    ]);
    let card_flux_b = RgbBandCalibration::from_fits_cards(&[
        "BUNIT   = 'erg/s/cm^2/Angstrom' / flux density".into(),
        "ZPT     =                 25.0 / zero point".into(),
        "MAGSYS  = 'AB'                 / magnitude system".into(),
    ]);
    assert_eq!(card_flux_a.zpt, Some(27.0));
    let dummy_diag = artpop_io::preview::RgbDiagnostics {
        width: 10,
        height: 10,
        block_factor: 1,
        num_bands: 2,
        bit_depth: 8,
        band_rgb_weights: vec![[0.0, 0.0, 1.0], [1.0, 0.0, 0.0]],
        effective_scales: vec![1.0, 1.0],
        sky_levels: vec![0.0, 0.0],
        sky_sigmas: vec![1.0, 1.0],
        white_balance_applied: false,
        psf_match_applied: false,
        psf_sigmas_px: None,
        tamed_halo_count: 0,
        resolved_q: 8.0,
        auto_dynamic_range_applied: false,
        resolved_stretch: 5.0,
        auto_stretch_applied: false,
        luma_percentiles: [0.0; 4],
        black_fraction: 0.0,
        zero_fraction: 0.0,
        saturated_fraction: 0.0,
        display_sky_rms_dn: 0.0,
    };
    let card_warns = collect_rgb_warnings(&[card_flux_a, card_flux_b], &[1.0, 1.0], &artpop_io::preview::RgbAdvancedOptions::default(), &dummy_diag);
    let card_codes: Vec<&str> = card_warns.iter().map(|(c, _)| *c).collect();
    assert!(!card_codes.contains(&"NON_FLUX_RGB_INPUTS"), "valid flux units with ^2 must not warn as variance: {card_warns:?}");
    assert!(card_codes.contains(&"MIXED_BAND_ZEROPOINTS"), "FITS ZPT=2.70D+01 vs 25.0 must warn: {card_warns:?}");
}
