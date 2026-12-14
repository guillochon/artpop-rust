![artpop-rust — Building synthetic galaxies one star at a time. Mosaic of eight synthetic observations: Hubble Ultra Deep Field, M13 Globular Cluster, Whirlpool Galaxy, Young Open Cluster, Markarian's Chain, Giant Elliptical & GC Halo, Ultra-Diffuse Galaxy (DF2), and Double Cluster (h & χ Persei).](assets/artpop-rust-hero.jpg)

# ArtPop Rust

Simulate stellar populations and telescope images from physical parameters or observed photometry. A Rust port of [ArtPop](https://github.com/ArtificialStellarPopulations/ArtPop) with a CLI and an MCP server.

## Quickstart with a coding agent

Paste this into your agent and replace the subject as needed.

> Run `uvx artpop-rust simulate plan "M13 observed with Roman WFI"` and follow the brief to render a realistic telescope image. Inspect the result and return the PNG.

The command prints a brief. The agent runs the simulation. Check `uvx artpop-rust simulate --help` for the actions in your installed release. If planning is unavailable, use the checkout below.

## Run from source

Build from the repository root. This example needs no downloaded astronomy data and writes into a fresh directory.

```sh
cargo build --release --locked
app="$PWD/target/release/artpop-rust"
"$app" simulate --help
"$app" simulate scene --help
work=$(mktemp -d)
(cd "$work" && "$app" --offline example simulate.scene > scene.json &&
 "$app" --offline simulate scene --input scene.json)
echo "$work/output/scene.png"
```

For workspace setup or MCP configuration, start with `artpop-rust --help` using your chosen executable. Keep calibrated planes for measurement. Colors, fields and telescope presets can be illustrative. Check sampling, interpolation warnings and aperture losses before quantitative use.

[Gallery](examples/README.md) · [Interface and scientific limits](docs/CLI_MCP_CONTRACT.md) · [Development and evidence](docs/README.md)

## License

`artpop-rust` is licensed under the [Apache License 2.0](LICENSE). Bundled filter metadata, zero points, and the test isochrone are converted from [ArtPop](https://github.com/ArtificialStellarPopulations/ArtPop) (see the [MIT license](LICENSE-ArtPop)). MIST model grids are distributed by the [MIST project](https://mist.science) under its own terms and are downloaded on demand.
