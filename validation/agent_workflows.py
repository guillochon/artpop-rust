#!/usr/bin/env python3
"""Offline regression probes for ArtPop Rust. Run from a checkout after a release build.

    python3 validation/agent_workflows.py [--binary /path/to/artpop-rust] [--check]

All simulation outputs and stores live in a private temporary directory. Only
--check needs the packages in validation/requirements.txt. The default
report measures a binary with support for the unified simulation interface.
"""
import argparse
import hashlib
import json
import os
import re
import shlex
import sys
from pathlib import Path
import subprocess
import tempfile
import time


def run(binary, repo, tmp, check):
    cli = [str(binary), "--offline", "--artifact-dir", str(tmp / "store"),
           "--data-dir", str(tmp / "data")]

    def call(*args, payload=None):
        return subprocess.run(
            [*cli, *args], input=json.dumps(payload) + "\n" if payload is not None else None,
            text=True, capture_output=True, cwd=tmp, timeout=120,
            env={**os.environ, "HOME": str(tmp), "USERPROFILE": str(tmp),
                 "ARTPOP_EPHEMERAL": "0"},
        )

    def invoke(operation, request):
        proc = call("invoke", operation, "--input", "-", payload=request)
        if not proc.stdout:
            raise RuntimeError(proc.stderr)
        return json.loads(proc.stdout)

    def result(operation, request):
        env = invoke(operation, request)
        if env["status"] != "completed":
            raise ValueError(env.get("error"))
        return env["result"]

    def summary(env):
        return env["result"]["stages"]["observations"][0]["summary"]

    def status(env):
        return (env.get("error") or {}).get("code", env["status"])

    def check_scene(request):
        wrapper = {"operation": "simulate", "request": request}
        validation = json.loads(call("simulate", "--validate", payload=request).stdout)
        estimate = json.loads(call("simulate", "--estimate", payload=request).stdout)
        batch = call("batch", "--validate", "--input", "-", payload=wrapper)
        rendered = invoke("simulate", request)
        return {
            "validation": status(validation),
            "estimate": status(estimate),
            "estimate_path": (estimate.get("error") or {}).get("path"),
            "valid": (validation.get("result") or {}).get("valid"),
            "notes": (validation.get("result") or {}).get("notes", []),
            "batch_exit": batch.returncode,
            "validation_path": (validation.get("error") or {}).get("path"),
            "render_path": (rendered.get("error") or {}).get("path"),
            "render": status(rendered),
            "warnings": [w["code"] for w in rendered["warnings"]],
        }

    caps = result("system.capabilities", {})
    out = {"revision": caps.get("source_revision"), "version": caps["engine_version"], "operations": caps["operation_count"]}
    iso = json.loads((repo / "examples/isochrone-import.json").read_text())
    iso["path"] = str(repo / iso["path"])
    iso_id = result("isochrone.import", iso)["isochrone_artifact_id"]
    population = {
        "isochrone": iso_id, "distance": {"value": 19, "unit": "Mpc"},
        "resolved": False, "normalization": {"kind": "total_mag", "band": "LSST_i", "value": 25},
    }
    geometry = {"width": 161, "height": 161, "pixel_scale_arcsec": 0.2}
    common = {"render": {"kind": "ideal", "output_zpt": 25},
              "observations": [{"bandpass": "LSST_i"}], "outputs": {"retain": []}}
    size = {"value": 6, "unit": "pc"}
    profiles = {
        "plummer": {"scale_radius": size},
        "spiral": {"scale_radius": size},
        "king": {"core_radius": size, "concentration": 1.5},
        "sersic": {"effective_radius": size, "sersic_index": 1},
        "disk": {"scale_radius": size, "scale_height": {"value": 1.2, "unit": "pc"},
                 "inclination_deg": 90},
    }
    out["smooth_profiles"] = {}
    for kind, fields in profiles.items():
        measurements = []
        for step in range(11):
            offset = step / 20
            source = {"geometry": geometry, "smooth_light": True,
                      "offset_pixels": [offset, offset], "spatial_model": {"kind": kind, **fields}}
            env = invoke("simulate", {**common, "population": population, "source": source,
                                          "execution": {"seed": 42}})
            m = {"dx_dy_pixels": offset, "status": status(env), "warnings": [w["code"] for w in env["warnings"]]}
            if env.get("result"):
                m["flux_for_unit_input"] = summary(env)["image_sum"]
            measurements.append(m)
        out["smooth_profiles"][kind] = measurements

    source = {"geometry": geometry,
              "spatial_model": {"kind": "sersic", "effective_radius": {"value": 0.4, "unit": "arcsec"}, "sersic_index": 1},
              "inline_stars": [{"x_pixel": 63, "y_pixel": 62, "apparent_magnitudes": {"LSST_i": 22.5}}]}
    first = invoke("simulate", {**common, "population": population, "source": source,
                                    "execution": {"seed": 42}, "outputs": {"retain": ["source"]}})
    replay = invoke("simulate", {**common, "source_artifact_id": first["result"]["source_artifact_id"]})
    out["retained_source"] = {"target_plus_star": summary(first)["image_sum"],
                              "replayed": summary(replay)["image_sum"],
                              "warnings": first["warnings"] + replay["warnings"]}

    star = {"type":"point_source","x_pixel": 32, "y_pixel": 32, "apparent_magnitudes": {"g": 18, "r": 19, "i": 20}}
    base = {"catalog": {"geometry": {"width": 64, "height": 64, "pixel_scale_arcsec": 0.2}, "sources": [star]},
            "execution": {"seed": 42}, "outputs": {"retain": []}}
    preset = {"instrument": "Subaru_HSC", "filters": ["g", "r", "i"], "exposure_s": 10}
    scene = {**base, "telescope": preset}
    cases = {"missing_seed": {**scene, "execution": {}},
             "ideal_counts": {**scene, "render": {"kind": "ideal"},
                              "outputs": {"directory": "ideal", "retain": [], "export_formats": ["fits"],
                                          "fits_planes": ["raw_counts"]}},
             "collision": {**scene, "outputs": {"directory": "collision", "retain": [],
                           "overwrite": True, "export_formats": ["fits"], "fits_planes": ["image"],
                           "rgb": {"filename": "g_image.fits"}}}}
    for name, override in [("negative_read_noise", {"read_noise_electrons": -10}),
                           ("wrong_system", {"magnitude_system": "Vega"}),
                           ("uncalibrated_band", {"zero_points": {"k": 26}})]:
        cases[name] = {**base, "render": {"kind": "artificial"},
                       "observations": [{"bandpass": "g", "exposure_s": 30}],
                       "instrument": {"kind": "instrumental", "zero_points": {"g": 26}, **override}}
    cases["preview_collision"] = {**scene, "outputs": {"directory": "collision", "retain": [],
                               "overwrite": True, "export_formats": ["png"], "rgb": {"filename": "g_preview.png"}}}
    cases["sky_without_scale"] = {
        **base, "catalog": {**base["catalog"], "geometry": {"width":64,"height":64}},
        "render": {"kind":"artificial"}, "instrument": {"kind":"instrumental","zero_points":{"g":26,"r":26}},
        "observations": [{"bandpass":"g","exposure_s":30},{"bandpass":"r","exposure_s":30,"sky_sb_mag_arcsec2":21}]}
    for name, rgb in [
        ("invalid_hues", {"hue_range": [0, 30]}),
        ("short_white_balance", {"white_balance": {"kind": "color", "reference_magnitudes": [0]}}),
        ("unknown_white_balance_band", {"white_balance": {"kind": "color", "reference_magnitudes": {"g": 1, "r": 0, "x": 0}}}),
    ]:
        cases[name] = {**scene, "outputs": {"directory": "rgb-errors", "export_formats": ["fits"],
                                           "fits_planes": ["image"], "rgb": rgb, "retain": []}}
    modeled = {**common, "source": {"geometry": geometry, "spatial_model": {"kind": "uniform"}},
               "execution": {"seed": 42, "compact": True}}
    pop = {"isochrone": iso_id, "normalization": {"kind": "count", "value": 100}}
    for name, change in [
        ("zero_count", {"normalization": {"kind": "count", "value": 0}}),
        ("bad_mass_tolerance", {"mass_tolerance": -1}),
        ("bad_mass_edges", {"sampling": {"num_mass_edges": 0}}),
        ("bad_mass_unit", {"normalization": {"kind": "current_mass", "value": 100, "unit": "pc"}}),
        ("bad_limit_band", {"mag_limit": {"band": "unavailable", "magnitude": 24}}),
    ]:
        cases[name] = {**modeled, "population": {**pop, **change}}
    for flag in ("--validate", "--estimate"):
        compact = json.loads(call("simulate", flag, payload={**modeled, "population": pop}).stdout)
        assert compact["status"] == "completed" and "resolved_request" not in compact
        assert "resolved_request" not in compact["result"]
    out["preflight"] = {k: check_scene(q) for k, q in cases.items()}
    out["files"] = {str(f.relative_to(tmp)): f.read_bytes()[:8].hex()
                    for name in ("collision", "ideal", "rgb-errors") for f in (tmp / name).glob("*") if f.is_file()}

    out["point_samples"] = {}
    for x in (49.51, 50.49, 50.51):
        q = {"catalog": {"geometry": {"width": 101, "height": 101, "pixel_scale_arcsec": 0.168},
                        "sources": [{"type":"point_source","x_pixel": x, "y_pixel": 50, "apparent_magnitudes": {"g": 25}}]},
             "telescope": {"instrument": "Subaru_HSC", "filters": ["g"]},
             "render": {"kind": "ideal", "output_zpt": 25},
             "outputs": {"directory": "point", "retain": [], "overwrite": True, "export_formats": ["fits"]}}
        result("simulate", q)
        fits = (tmp / "point/g_image.fits").read_bytes()
        end = next(i for i in range(0, len(fits), 80) if fits[i:i+8] == b"END     ")
        offset = (end // 2880 + 1) * 2880
        out["point_samples"][x] = hashlib.sha256(fits[offset:]).hexdigest()

    point_request = q
    out["catalog"] = []
    for n in (1000, 50000):
        (tmp / "catalog.csv").write_text("type,x_pixel,y_pixel,g,r,i\n" + "point_source,32,33,25,24,23\n" * n)
        q = {"catalog": {"geometry": {"width": 128, "height": 128, "pixel_scale_arcsec": 0.2},
                        "csv": {"path": "catalog.csv", "magnitude_columns": {b: b for b in "gri"}}},
             "observations": [{"bandpass": b} for b in "gri"], "render": {"kind": "ideal"},
             "outputs": {"retain": []}, "execution": {"max_memory_bytes": 2097152}}
        estimate = invoke("system.estimate", {"operation": "simulate", "request": q})
        render = invoke("simulate", q)
        out["catalog"].append({"rows": n, "estimate": estimate.get("result", estimate.get("error")),
                               "estimate_metrics": estimate["metrics"], "render": status(render),
                               "render_metrics": render["metrics"]})

    q["execution"] = {}
    large = invoke("simulate", q)
    assert status(large) == "completed", large.get("error")
    out["large_catalog"] = {"metrics": large["metrics"], "image_sum": summary(large)["image_sum"]}
    prompt = "an arbitrary cluster that fits on a poster, no FITS"
    doc = json.loads(call("agent", "simulate", prompt, "--format", "json").stdout)
    assert doc["request"] == prompt and "--offline" in doc["instructions"]
    text = call("agent", "simulate", prompt).stdout
    assert prompt in text and doc["instructions"] in text
    out["brief_words"] = len(text.split())
    out["mcp"] = {}
    for profile in ("core", "full"):
        messages = [
            {"id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": {"name": "audit", "version": "1"}}},
            {"method": "notifications/initialized", "params": {}},
            {"id": 2, "method": "tools/list", "params": {}},
            {"id": 3, "method": "tools/call", "params": {
                "name": "artpop_telescope_list", "arguments": {}}},
        ]
        if check and profile == "core":
            for offset, tool in [(10, "artpop_system_validate"), (50, "artpop_system_estimate")]:
                for i, request in enumerate(cases.values(), offset):
                    messages.append({"id": i, "method": "tools/call", "params": {
                        "name": tool, "arguments": {"operation": "simulate", "request": request}}})
            ideal = {**base, "execution": {}, "render": {"kind": "ideal"}, "observations": [{"bandpass": "g"}]}
            for i, (tool, arguments) in enumerate([
                ("artpop_system_estimate", {"operation": "simulate", "request": ideal}),
                ("artpop_simulate", ideal)], 100):
                messages.append({"id": i, "method": "tools/call", "params": {"name": tool, "arguments": arguments}})
        wire = "".join(json.dumps({"jsonrpc": "2.0", **m}) + "\n" for m in messages)
        p = subprocess.run([*cli, "mcp", "serve", "--profile", profile, "--allow-path", str(tmp)], cwd=tmp,
                           input=wire, text=True, timeout=20, capture_output=True,
                           env={**os.environ, "HOME": str(tmp), "USERPROFILE": str(tmp)})
        replies = {json.loads(line).get("id"): line for line in p.stdout.splitlines(True)}
        items = json.loads(replies[2])["result"]["tools"]
        listed = json.loads(replies[3])["result"]
        if check and profile == "core":
            advertised = {t["name"] for t in items}
            for message in messages[3:]:
                assert message["params"]["name"] in advertised
            for offset in (10, 50):
                for i, case in enumerate(out["preflight"].values(), offset):
                    err = json.loads(replies[i])["result"]["structuredContent"]["error"]
                    assert err["code"] == case["render"] and err.get("path") == case["validation_path"], err
            for i in (100, 101):
                assert json.loads(replies[i])["result"]["structuredContent"]["status"] == "completed"
        out["mcp"][profile] = {
            "tools": len(items), "list_bytes": len(replies[2].encode()),
            "require_version": sum("schema_version" in t["inputSchema"].get("required", [])
                                   for t in items),
            "preflight_advertised": [t["name"] for t in items if t["name"] in
                                       ("artpop_system_validate", "artpop_system_estimate")],
            "annotations": {t["name"]: t.get("annotations") for t in items if t["name"] in
                            ("artpop_simulate", "artpop_image_rgb", "artpop_job_submit","artpop_artifact_export")},
            "telescope_response_bytes": len(replies[3].encode()),
            "telescope_bands_without_version": len(listed["structuredContent"]["result"]["bands"]),
        }
    if check:
        from astropy.io import fits as astrofits
        import numpy as np

        # Stored CSV and transient field rows must obey the same budgeting rules.
        stored = result("source.catalog", q["catalog"])["source_artifact_id"]
        limited = {**{k:v for k,v in q.items() if k != "catalog"},"source_artifact_id":stored,"execution":{"max_memory_bytes":2097152}}
        for op in ("system.validate","system.estimate"):
            assert status(invoke(op,{"operation":"simulate","request":limited}))=="RESOURCE_LIMIT"
        assert status(invoke("simulate", limited)) == "RESOURCE_LIMIT"
        layer = {"catalog":{"geometry":{"width":60,"height":60,"pixel_scale_arcsec":1.0},
                           "sources":[{"type":"point_source","x_pixel":25,"y_pixel":25,"apparent_magnitudes":{"LSST_g":22}}]},
                 "render":{"kind":"ideal"}, "observations":[{"bandpass":"LSST_g"}],
                 "field":{"seed":1,"galaxies_per_arcmin2":220},
                 "execution":{"max_memory_bytes":2097152}, "outputs":{"retain":[]}}
        result("system.validate",{"operation":"simulate","request":layer})
        result("simulate",layer)
        layer["execution"]["max_memory_bytes"] = 512000
        rejected=check_scene(layer)
        assert rejected["validation"]==rejected["render"]=="RESOURCE_LIMIT", rejected
        out["stored_and_field_budgets"]=True

        # Independent Plummer strip integral at unequal phases, clipped at the left edge.
        # Integrating density over one axis gives a normalized 1D primitive.
        w = 0.326
        cx, cy = 0.21, 79.63
        plummer = {"geometry": geometry, "smooth_light":True, "offset_pixels":[cx-80, cy-80],
                   "spatial_model":{"kind":"plummer","scale_radius":{"value":w*0.2, "unit":"arcsec"}}}
        result("simulate",{**common, "source":plummer, "population":population,"execution":{"seed":42},
                               "outputs":{"directory":"clip", "retain":[], "export_formats":["fits"]}})
        frame = astrofits.getdata(tmp / "clip/LSST_i_image.fits")
        edges = np.arange(frame.shape[1]+1)-0.5-cx
        strips = np.diff(0.5*edges/np.hypot(edges,w))
        residual = float(abs(frame.sum(axis=0)-strips).sum())
        assert residual < 0.001 and frame.sum() < 0.99, residual
        out["plummer_strip_l1"] = residual

        # Verify replay at pixel precision and successful mixed exports by signature.
        original = {**common, "population": population, "source": source, "execution": {"seed": 42},
                    "outputs": {"retain": ["source"], "directory": "original", "export_formats": ["fits"]}}
        saved = result("simulate", original)
        result("simulate", {**common, "source_artifact_id": saved["source_artifact_id"],
                                  "outputs": {"retain": [], "directory": "replay", "export_formats": ["fits"]}})
        np.testing.assert_array_equal(astrofits.getdata(tmp / "original/LSST_i_image.fits"),
                                      astrofits.getdata(tmp / "replay/LSST_i_image.fits"))
        obs = result("observe.ideal", {"source": saved["source_artifact_id"],"bandpass":"LSST_i","output_zpt":25})
        assert abs(obs["image_sum"]-summary(first)["image_sum"]) < 1e-10
        obs = result("observe.artificial", {"source": saved["source_artifact_id"],"bandpass":"LSST_i","exposure_s":1,
                                         "instrument":{"kind":"instrumental","zero_points":{"LSST_i":25}},
                                         "execution":{"seed":42}})
        assert abs(obs["expected_source_counts"]-summary(first)["image_sum"]) < 1e-10, obs
        directory = tmp / "user-files"
        directory.mkdir()
        note = directory / "personal.txt"
        note.write_text("keep")
        unsafe = invoke("artifact.export", {"artifact_id": stored, "format":"bundle",
                                            "destination":str(directory),"overwrite":True})
        assert status(unsafe) != "completed" and note.read_text() == "keep"
        mixed = {**scene, "outputs": {"retain": [], "directory": "mixed", "export_formats": ["fits", "png"],
                                      "fits_planes": ["image"], "rgb": {"filename": "all.png"}}}
        rendered = result("simulate", mixed)
        assert len(rendered["stages"]["effective"]["observations"]) == 3
        files = list((tmp / "mixed").iterdir())
        assert len(files) == 8
        for f in files:
            if f.name == "simulation.json":
                assert json.loads(f.read_bytes())["execution"]["seed"] == "000000000000002a"
                continue
            assert f.read_bytes().startswith(b"SIMPLE" if f.suffix == ".fits" else b"\x89PNG")
        out["valid_exports"] = sorted(f.name for f in files)
        big = {**base, "catalog": {**base["catalog"],"sources": [star] * 1500},
               "observations": [{"bandpass":"g"}], "render":{"kind":"ideal"}}
        echoed = invoke("simulate", big)
        compact = invoke("simulate", {**big,"execution":{"compact":True}})
        assert summary(echoed)["image_sum"] == summary(compact)["image_sum"]
        out["response_bytes"] = {kind:len(json.dumps(value, separators=(",",":")).encode())
                                 for kind, value in [("regular", echoed), ("compact", compact)]}
        assert out["response_bytes"]["compact"] < 10000
        rubin = json.loads((repo / "examples/simulations/open-cluster-with-rubin-lsst.json").read_text())
        rubin["population"]["isochrone"]["feh"] = -0.1  # Require both neighboring grid points.
        mist = result("system.estimate", {"operation":"simulate","request":rubin})["mist"][0]
        assert len(mist["missing_feh_alpha"]) == 2 and mist["default_mirror_bytes"] > 0, mist
        out["cold_mist"] = mist

        # A detached job sees the same empty cache and offline policy as its parent.
        fetch = json.loads(call("telescope", "fetch", "--example").stdout)
        job = {"operation": "telescope.fetch", "request": fetch}
        direct = invoke(job["operation"], fetch)
        assert status(direct) == "NETWORK_ERROR", direct
        jid = result("job.submit", job)["job_id"]
        deadline = time.monotonic() + 10
        while True:
            reply = invoke("job.result", {"job_id": jid})
            if status(reply) != "JOB_NOT_READY":
                break
            assert time.monotonic() < deadline, reply
            time.sleep(0.05)
        worker = reply["result"]["envelope"]
        assert worker["error"] == direct["error"], worker
        ephemeral = call("--ephemeral", "invoke", "job.submit", "--input", "-", payload=job)
        assert status(json.loads(ephemeral.stdout)) == "INVALID_PARAMETER"
        out["offline_worker"] = worker["error"]

        # Compare both width definitions on the same clean centered stamp.
        from importlib.util import module_from_spec, spec_from_file_location
        spec = spec_from_file_location("match_psf", repo / "skills/astro-scene-modeling/scripts/match_psf.py")
        helper = module_from_spec(spec)
        spec.loader.exec_module(helper)
        y, x = np.mgrid[-12:13, -12:13]
        stamp = np.exp(-0.5 * (x*x + y*y))
        astrofits.writeto(tmp / "clean.fits", stamp)
        imported = result("psf.import", {"fits":{"path":"clean.fits"}, "normalize":True})
        measured = result("psf.transform", {"psf":{"artifact_id":imported["psf_artifact_id"]},
                                              "blur_sigma_pixels":0.0})
        widths = [helper.fit_core(stamp[8:17, 8:17]), measured["measured_fwhm_pixels"]]
        assert abs(widths[0] - widths[1]) < 1e-4, widths
        out["clean_stamp_fwhm"] = widths

        # Measure a star after convolution, including the cost of interpolation.
        def point(x, sampling):
            q["catalog"]["sources"][0]["x_pixel"] = x
            q["render"]["point_sampling"] = sampling
            result("simulate", q)
            plane = astrofits.getdata(tmp / "point/g_image.fits")
            # The 101-pixel HSC cutout clips PSF wings even for a centered star.
            assert abs(plane.sum() - 1) < 5e-6
            xx = np.arange(plane.shape[1])
            center = float((plane * xx).sum() / plane.sum())
            return {"sum": float(plane.sum()),"centroid": center, "sigma_x": float(np.sqrt((plane * (xx-center)**2).sum()))}

        # Use the same HSC point request as the byte-level check.
        q = point_request
        out["sampling"] = {mode: [point(x, mode) for x in (49.51, 50.49, 50.51)]
                           for mode in ("nearest", "linear")}
        out["surface_brightness"] = []
        for scale in (0.1, 0.2):
            q = {**base, "render": {"kind": "ideal", "output_unit": "MJy/sr"},
                 "observations": [{"bandpass": "g"}],
                 "outputs": {"directory": "units", "retain": [], "overwrite": True, "export_formats": ["fits"]}}
            q["catalog"]["geometry"]["pixel_scale_arcsec"] = scale
            result("simulate", q)
            data, header = astrofits.getdata(tmp / "units/g_image.fits", header=True)
            assert header["BUNIT"] == "MJy/sr" and header["MAGSYS"] == "AB"
            recovered = float(data.sum() * 1e6 * np.deg2rad(scale / 3600)**2)
            np.testing.assert_allclose(recovered, 3631 * 10**(-0.4 * 18), rtol=1e-9)
            out["surface_brightness"].append({"arcsec_per_pixel": scale, "flux_jy": recovered})

        # A CLI discovery round trip uses no snapshots of help paragraphs or option lists.
        domains = {}
        for op in caps["operations"]:
            name = op["operation"]
            domain = name.split(".", 1)[0]
            if domain not in domains:
                domains[domain] = call(domain, "--help").stdout
            assert op["mcp_tool"] in domains[domain], name
            help_text = call(*name.split("."), "--help").stdout
            assert name in help_text.splitlines()[0].split(), name
            assert f"system schema --set operation={name}" in help_text
            assert "--example" in help_text
        out["help_domains"] = sorted(domains)
        # Execute the README quickstart using this exact binary. No network or package lookup.
        quickstart = re.search(r"`uvx artpop-rust (agent simulate [^`]+)`", (repo / "README.md").read_text())
        assert quickstart
        args = shlex.split(quickstart.group(1))
        plan = call(*args)
        assert plan.returncode == 0 and args[-1] in plan.stdout and "simulate --help" in plan.stdout
        out["quickstart"] = args
        schema = result("system.schema", {"operation": "simulate"})["schema"]
        sources, = json.loads(call("simulate", "--help", "catalog.sources").stdout)
        variants = sources["items"]["oneOf"]
        assert {v["properties"]["type"]["const"] for v in variants} == {"point_source", "sersic"}
        for path in ("outputs.rgb.preset", "render.point_sampling"):
            field = schema
            for name in path.split("."):
                for node in [field, *field.get("anyOf", [])]:
                    if "$ref" in node:
                        field = schema["$defs"][node["$ref"].rsplit("/", 1)[1]]
                        break
                field = field["properties"][name]
            nested, = json.loads(call("simulate", "--help", path).stdout)
            assert nested["default"] == field["default"]
            assert nested["description"] == field["description"]
            choices = nested.get("enum") or [choice["const"] for choice in nested["oneOf"]]
            assert nested["default"] in choices
        if os.name == "posix":
            # A closed reader makes even the first write fail, independent of pipe capacity.
            read, write = os.pipe()
            os.close(read)
            with os.fdopen(write, "wb") as dest:
                short = subprocess.run([*cli, "simulate", "--help"], stdout=dest,
                                       stderr=subprocess.PIPE, timeout=10)
            assert short.returncode == 0 and not short.stderr, short.stderr
        assert call("simulate", "--help", "outputs.nonexistent").returncode != 0

        # Discover literal help commands from the bundled guidance, including optional helpers.
        help_calls = []
        for skill in sorted((repo / "skills").glob("*/SKILL.md")):
            doc = call("agent", "skills", skill.parent.name).stdout
            assert doc.strip() == skill.read_text().strip()
            for command in re.findall(r"`([^`\n]*--help(?: [\w.]+)?)`", doc):
                args = shlex.split(command)
                if args == ["--help"]:
                    continue
                if args[0] == "artpop-rust":
                    proc = call(*args[1:])
                else:
                    script = next(a for a in args if a.endswith(".py"))
                    proc = subprocess.run([sys.executable, script, "--help"], cwd=skill.parent,
                                          capture_output=True, text=True, timeout=30)
                assert proc.returncode == 0 and proc.stdout.strip(), (command, proc.stderr)
                help_calls.append(command)
        assert help_calls
        out["skill_help"] = sorted(set(help_calls))

        skills = json.loads(call("agent", "skills", "--format", "json").stdout)["skills"]
        assert {item["name"] for item in skills} == {p.parent.name for p in (repo/"skills").glob("*/SKILL.md")}
        assert all(item["description"] for item in skills)
        config = json.loads(call("mcp","config","--cache-mb","7").stdout)
        launcher = config["mcpServers"]["artpop-rust"]["args"]
        assert "--offline" in launcher and launcher[launcher.index("--cache-mb")+1]=="7"
        from jsonschema import Draft202012Validator
        bad = {}
        out["offline_examples"] = []
        for op in caps["operations"]:
            name = op["operation"]
            packet = result("system.schema", {"operation": name})
            if name != "simulate":
                assert json.loads(call(*name.split("."), "--example").stdout) == packet["example"]
            else:
                out["simulations"] = {}
                validator = Draft202012Validator(packet["schema"])
                for path in sorted((repo / "examples/simulations").glob("*.json")):
                    assert path.stem in domains[name]
                    spec = json.loads(call("simulate", "--example", path.stem).stdout)
                    assert spec == json.loads(path.read_text())
                    validator.validate(spec)
                    for flag in ("--validate", "--estimate"):
                        test = call("simulate", flag, payload=spec)
                        assert test.returncode == 0, (path, flag, test.stdout, test.stderr)
                    estimate = json.loads(test.stdout)["result"]
                    assert not (tmp / "output").exists()
                    offline = not estimate.get("mist") and not estimate.get("reference_assets")
                    if offline:
                        spec["outputs"]["directory"] = path.stem
                        rendered = call("simulate", payload=spec)
                        assert rendered.returncode == 0, (path, rendered.stdout)
                        replay = tmp / path.stem / "simulation.json"
                        validator.validate(json.loads(replay.read_text()))
                        rerun = call("simulate", str(replay), "--override", f"outputs.directory={path.stem}-replay")
                        assert rerun.returncode == 0, rerun.stdout
                        png = spec["outputs"]["rgb"]["filename"]
                        assert (replay.parent/png).read_bytes() == (tmp/f"{path.stem}-replay"/png).read_bytes()
                    out["simulations"][path.stem] = "replayed" if offline else "preflight"
                assert list(out["simulations"].values()).count("replayed") >= 2
            if packet["example_kind"] == "offline":
                result(name, packet["example"])
                out["offline_examples"].append(name)
            schema = packet["schema"]
            Draft202012Validator.check_schema(schema)
            errors = [e.message for e in Draft202012Validator(schema).iter_errors(packet["example"])]
            if errors:
                bad[name] = errors
        out["examples_rejected_by_schema"] = bad
    return out


def verify(r):
    for profile, samples in r["smooth_profiles"].items():
        assert all(abs(p["flux_for_unit_input"] - 1) <= 0.005 for p in samples), profile
    source = r["retained_source"]
    assert abs(source["target_plus_star"] - source["replayed"]) < 1e-8
    for key, case in r["preflight"].items():
        assert case["batch_exit"] and not case["valid"], (key, case)
        assert case["render"] == case["validation"] == case["estimate"] != "completed", (key, case)
        assert case["estimate_path"] == case["validation_path"], (key, case)
        assert case["validation_path"].removeprefix("/request") == case["render_path"], (key, case)
    assert not r["files"]
    for p, pos in zip(r["sampling"]["linear"], (49.51, 50.49, 50.51)):
        assert abs(p["centroid"] - pos) < 1e-5, p
    assert r["catalog"][0]["render"] == "completed"
    assert r["catalog"][1]["render"] == "RESOURCE_LIMIT"
    assert r["catalog"][1]["estimate"]["code"] == "RESOURCE_LIMIT"
    assert r["brief_words"] < 250
    assert not r["examples_rejected_by_schema"], r["examples_rejected_by_schema"]
    core = r["mcp"]["core"]
    assert len(core["preflight_advertised"]) == 2 and core["require_version"] == 0
    assert core["list_bytes"] < 210_000
    assert core["annotations"]["artpop_artifact_export"]["destructiveHint"]
    assert not core["annotations"]["artpop_simulate"]["idempotentHint"]
    assert r["mcp"]["full"]["annotations"]["artpop_job_submit"]["openWorldHint"]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=Path("target/release/artpop-rust"))
    parser.add_argument("--check", action="store_true", help="Assert the numerical and agent contracts")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="artpop-audit-") as scratch:
        report = run(args.binary.resolve(), Path.cwd(), Path(scratch), args.check)
        print(json.dumps(report, indent=2))
        if args.check:
            verify(report)
