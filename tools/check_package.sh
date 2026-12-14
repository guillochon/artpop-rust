#!/usr/bin/env bash
# Exercise a native wheel or build one from the actual source archive.
set -euo pipefail
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
case "$1" in
    *.tar.gz)
        if tar -tzf "$1" | grep -E '(__pycache__|\.pyc$)' > /dev/null; then
            echo "Source archive contains bytecode" >&2
            exit 1
        fi
        tar -xzf "$1" -C "$tmp"
        (cd "$tmp"/artpop_rust-* && maturin build --locked -o "$tmp/wheels")
        wheels=("$tmp"/wheels/*.whl)
        ;;
    *.whl) wheels=("$@") ;;
    *) echo "Expected a wheel or source archive" >&2; exit 2 ;;
esac
if command -v uv >/dev/null; then
    uv venv --offline "$tmp/env"
    uv pip install --offline --python "$tmp/env/bin/python" "${wheels[0]}"
else
    python3 -m venv "$tmp/env"
    "$tmp/env/bin/python" -m pip install --no-deps --no-index "${wheels[0]}"
fi
app="$tmp/env/bin/artpop-rust"
mkdir "$tmp/smoke"
cd "$tmp/smoke"
export HOME="$PWD" ARTPOP_HOME="$PWD" ARTPOP_DATA_DIR="$PWD/data" ARTPOP_ARTIFACT_DIR="$PWD/store"
"$app" --offline agent skills simulate-astro-object > SKILL.md
test -s SKILL.md
"$app" --offline telescope list --get /result/bands/0/instrument
"$app" --offline simulate --help
"$app" --offline agent simulate "M13 observed with Roman WFI" > brief.md
grep -q "simulate --help" brief.md
"$app" --offline simulate --help outputs.rgb.preset
"$app" --offline simulate --example stars-and-galaxies-from-photometry | "$app" --offline simulate --get /result/rgb_path
"$app" --offline simulate output/simulation.json --override outputs.directory=./replay
cmp output/scene.png replay/scene.png
python3 -c 'from pathlib import Path; assert Path("output/scene.png").read_bytes().startswith(b"\x89PNG\r\n\x1a\n")'
echo "Installed package smoke test passed"
