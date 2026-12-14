#!/usr/bin/env python3
"""Download and import official NASA Roman WFI filters, zero points, and PSFs into artpop-rust.

Zero external Python dependencies (stdlib only).
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import urllib.request
import zipfile

ROMAN_TECH_BASE = (
    "https://raw.githubusercontent.com/RomanSpaceTelescope/"
    "roman-technical-information/14a9b0c98b0da723d0f2e4c6277956183c1fdd06/roman_technical_information/data/WideFieldInstrument/Imaging"
)
GSFC_PSF_ZIP = "https://asd.gsfc.nasa.gov/roman/wfi_obs_perf/PSF_20221019/psf_imaging_basic_K0V.zip"
FILTERS = ["F062", "F087", "F106", "F129", "F146", "F158", "F184", "F213"]


# Roman Technical Information (revision above) and the GSFC 2022-10-19 K0V pack.
SHA256 = {
    "Roman_effarea_v8_SCA02_20240301.ecsv": "f45b5e87ab87d9defd6f1b7d10b1dd275906217ffa08a0442fe4de200cc7aa33",
    "Roman_effarea_v8_SCA09_20240301.ecsv": "8bff8cdb679bec081152e6c10837081ca5574a84896c2fa2c271744e186ba703",
    "Roman_effarea_v8_SCA18_20240301.ecsv": "140392a0eb9789784eeb797f075fdb87059cf4f19a44fd1c8e1abe2783bad113",
    "Roman_zeropoints_20240301.ecsv": "c43973428cf65cacf7f513c7b1771de8c93cb1d8b097e1071eebf43ed48d50f9",
    "internal_thermal_backgrounds.ecsv": "860f3152edb8bc477b40048a862e86bc2d0b337a267b80cf0f47d0e459b14714",
    "psf_imaging_basic_K0V.zip": "3115c198076ab3ebf5907254e18d06ea2faf0b41422f30267ca58b48dcb608ef",
    "zodiacal_light.ecsv": "913fb2a77c0a2151e2f6966aa65bcf78a25244f458dc9d1098c267a5577baf14"
}


def digest(path: str) -> str:
    sha = hashlib.sha256()
    with open(path, "rb") as stream:
        for chunk in iter(lambda: stream.read(256 * 1024), b""):
            sha.update(chunk)
    return sha.hexdigest()


def download(url: str, dest: str) -> None:
    name = os.path.basename(dest)
    expected = SHA256[name]
    if os.path.isfile(dest) and digest(dest) == expected:
        return
    directory = os.path.dirname(dest)
    os.makedirs(directory, exist_ok=True)
    print(f"[fetch_roman_kit] downloading {name} ...", file=sys.stderr, flush=True)
    with tempfile.TemporaryDirectory(dir=directory) as tmp:
        path = os.path.join(tmp, name)
        with urllib.request.urlopen(url, timeout=120) as response, open(path, "wb") as output:
            shutil.copyfileobj(response, output)
        if digest(path) != expected:
            raise ValueError(f"Unexpected SHA-256 for {name}. Check the source product before updating the pin.")
        os.replace(path, dest)


def resolve_artpop_cmd(bin_spec: str) -> list[str]:
    if os.path.exists(bin_spec):
        return [bin_spec]
    parts = shlex.split(bin_spec, posix=(os.name != "nt"))
    if not parts:
        parts = ["artpop-rust"]
    if parts == ["artpop-rust"] and shutil.which("artpop-rust") is None:
        if shutil.which("uvx") is not None:
            return ["uvx", "artpop-rust"]
    return parts


def run_artpop(
    bin_spec: str | list[str],
    artifact_dir: str,
    args: list[str],
    *,
    stream_stderr: bool = False,
) -> dict:
    prefix = bin_spec if isinstance(bin_spec, list) else resolve_artpop_cmd(bin_spec)
    cmd = prefix + ["--artifact-dir", artifact_dir] + args
    if stream_stderr:
        res = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=None, text=True)
    else:
        res = subprocess.run(cmd, capture_output=True, text=True)
    if res.returncode != 0:
        raise RuntimeError(f"artpop-rust failed ({res.returncode}): {res.stdout}\n{res.stderr or ''}")
    return json.loads(res.stdout)


def extract_effarea_csvs(ecsv_path: str, out_dir: str) -> dict[str, str]:
    os.makedirs(out_dir, exist_ok=True)
    waves = []
    cols = None
    data = {}
    with open(ecsv_path, encoding="utf-8") as f:
        for line in f:
            s = line.strip()
            if not s or s.startswith("#"):
                continue
            parts = [p.strip() for p in s.split(",")]
            if cols is None:
                cols = parts
                for c in cols[1:]:
                    data[c] = []
                continue
            waves.append(float(parts[0]))
            for c, v in zip(cols[1:], parts[1:]):
                data[c].append(float(v))
    out = {}
    for flt in FILTERS:
        p = os.path.join(out_dir, f"Roman_WFI_{flt}.csv")
        with open(p, "w", encoding="utf-8") as f:
            f.write("wave,trans\n")
            for w, a in zip(waves, data[flt]):
                f.write(f"{w:.4f},{a:.6f}\n")
        out[flt] = p
    return out


def default_artpop_home() -> str:
    return os.environ.get("ARTPOP_HOME") or os.path.join(os.path.expanduser("~"), ".artpop-rust")


def main() -> None:
    ap = argparse.ArgumentParser(description="Fetch & import official NASA Roman WFI filters and PSFs for artpop-rust.")
    ap.add_argument("--out", default="./roman-kit", help="Output directory for downloaded NASA assets and manifest.")
    ap.add_argument("--artifact-dir", default=None, help="artpop-rust artifact store directory (default: $ARTPOP_ARTIFACT_DIR or ~/.artpop-rust/artifacts).")
    ap.add_argument("--data-dir", default=None, help="artpop-rust MIST data directory (default: $ARTPOP_DATA_DIR or ~/.artpop-rust/data).")
    ap.add_argument("--artpop-bin", default="artpop-rust", help="artpop-rust binary or command prefix (auto-falls back to 'uvx artpop-rust' if not on PATH).")
    ap.add_argument("--sca", type=int, default=2, choices=[2, 9, 18], help="SCA in basic GSFC PSF pack (2=center, 9/18=corners).")
    ap.add_argument("--fetch-mist", action="store_true", help="Also run `artpop-rust data fetch` for MIST v2.5 native AB Roman.")
    ap.add_argument("--skip-import", action="store_true", help="Download assets only; skip importing into artpop-rust.")
    args = ap.parse_args()

    out = os.path.abspath(args.out)
    filt_dir = os.path.join(out, "filters")
    psf_dir = os.path.join(out, "psf")
    home = default_artpop_home()
    art_dir = os.path.abspath(args.artifact_dir or os.environ.get("ARTPOP_ARTIFACT_DIR") or os.path.join(home, "artifacts"))
    data_dir = os.path.abspath(args.data_dir or os.environ.get("ARTPOP_DATA_DIR") or os.path.join(home, "data"))
    os.makedirs(filt_dir, exist_ok=True)
    os.makedirs(psf_dir, exist_ok=True)

    sca_tag = f"SCA{args.sca:02d}"
    eff_ecsv = os.path.join(filt_dir, f"Roman_effarea_v8_{sca_tag}_20240301.ecsv")
    zp_ecsv = os.path.join(filt_dir, "Roman_zeropoints_20240301.ecsv")
    download(f"{ROMAN_TECH_BASE}/EffectiveAreas/Roman_effarea_v8_{sca_tag}_20240301.ecsv", eff_ecsv)
    download(f"{ROMAN_TECH_BASE}/ZeroPoints/Roman_zeropoints_20240301.ecsv", zp_ecsv)
    download(f"{ROMAN_TECH_BASE}/ZodiacalLight/zodiacal_light.ecsv", os.path.join(filt_dir, "zodiacal_light.ecsv"))
    download(f"{ROMAN_TECH_BASE}/Backgrounds/internal_thermal_backgrounds.ecsv", os.path.join(filt_dir, "internal_thermal_backgrounds.ecsv"))

    curve_csvs = extract_effarea_csvs(eff_ecsv, os.path.join(filt_dir, "curves"))

    psf_zip = os.path.join(psf_dir, "psf_imaging_basic_K0V.zip")
    download(GSFC_PSF_ZIP, psf_zip)
    psf_fits = {}
    with zipfile.ZipFile(psf_zip) as zf:
        for flt in FILTERS:
            member = f"psf_imaging_basic_K0V/WFI_PSF_{flt}_{sca_tag}_x2048_y2048_j008mas_os8_K0V_o.fits"
            dest = os.path.join(psf_dir, os.path.basename(member))
            with tempfile.TemporaryDirectory(dir=psf_dir) as tmp:
                staged = os.path.join(tmp, "stamp.fits")
                with zf.open(member) as src, open(staged, "wb") as dst:
                    shutil.copyfileobj(src, dst)
                os.replace(staged, dest)
            psf_fits[flt] = dest

    summary = {"sha256": {os.path.basename(f): SHA256[os.path.basename(f)] for f in
                          (eff_ecsv, zp_ecsv, psf_zip, "zodiacal_light.ecsv", "internal_thermal_backgrounds.ecsv")},
               "technical_information": ROMAN_TECH_BASE, "psf_archive": GSFC_PSF_ZIP,
               "out_dir": out, "artifact_dir": art_dir, "data_dir": data_dir, "sca": sca_tag, "effective_area_ecsv": eff_ecsv, "zeropoints_ecsv": zp_ecsv, "psf_fits": psf_fits}

    if not args.skip_import:
        artpop_cmd = resolve_artpop_cmd(args.artpop_bin)
        import_req = {
            "schema_version": "1",
            "magnitude_system": "AB",
            "curves": [
                {
                    "name": flt,
                    "path": curve_csvs[flt],
                    "wavelength_unit": "um",
                    "transmission_kind": "effective_area_m2",
                }
                for flt in FILTERS
            ],
        }
        req_path = os.path.join(filt_dir, "import_filters.json")
        with open(req_path, "w", encoding="utf-8") as f:
            json.dump(import_req, f, indent=2)
        filt_res = run_artpop(artpop_cmd, art_dir, ["filters", "import", "--input", req_path])["result"]
        summary["filter_catalog_artifact_id"] = filt_res["catalog_artifact_id"]
        summary["ab_zero_points"] = {e["name"]: round(e["ab_zero_point"], 4) for e in filt_res["filters"]}

        det_ids, ov_ids = {}, {}
        for flt, fp in psf_fits.items():
            det_ids[flt] = run_artpop(
                artpop_cmd,
                art_dir,
                ["psf", "import", "--set", 'fits=' + json.dumps({"path": fp, "extname": "DET_SAMP"}), "--set", "normalize=true"],
            )["result"]["psf_artifact_id"]
            ov_ids[flt] = run_artpop(
                artpop_cmd,
                art_dir,
                ["psf", "import", "--set", 'fits=' + json.dumps({"path": fp, "extname": "OVERSAMP"}), "--set", "normalize=true"],
            )["result"]["psf_artifact_id"]
        summary["psf_det_samp_artifacts"] = det_ids
        summary["psf_oversamp_artifacts"] = ov_ids

        if args.fetch_mist:
            os.makedirs(data_dir, exist_ok=True)
            mist_res = run_artpop(
                artpop_cmd,
                art_dir,
                [
                    "--data-dir",
                    data_dir,
                    "data",
                    "fetch",
                    "--set",
                    "photometric_system=Roman",
                    "--set",
                    "rotation=0.4",
                    "--set",
                    "alpha_enhancements=[0.0,0.4]",
                ],
                stream_stderr=True,
            )["result"]
            summary["mist_dataset_id"] = mist_res["dataset_id"]
            summary["data_dir"] = data_dir

    manifest_path = os.path.join(out, "roman_kit_manifest.json")
    with open(manifest_path, "w", encoding="utf-8") as f:
        json.dump(summary, f, indent=2)
    print(json.dumps(summary, indent=2))


if __name__ == "__main__":
    main()
