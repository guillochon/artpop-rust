![artpop-rust — Building synthetic galaxies one star at a time. Mosaic of eight synthetic observations: Hubble Ultra Deep Field, M13 Globular Cluster, Whirlpool Galaxy, Young Open Cluster, Markarian's Chain, Giant Elliptical & GC Halo, Ultra-Diffuse Galaxy (DF2), and Double Cluster (h & χ Persei).](assets/artpop-rust-hero.jpg)

# ArtPop Rust

Simulate stellar populations and telescope images from physical parameters or observed photometry. A Rust port of [ArtPop](https://github.com/ArtificialStellarPopulations/ArtPop) with a CLI and an MCP server.

## Quickstart with a coding agent

Paste this into your coding agent and change the subject as needed.

> Show me what the globular cluster M13 would look like through the Roman Space Telescope. Use artpop-rust to simulate it by running `uvx artpop-rust agent simulate 'M13 observed with Roman WFI'`.

The command prints instructions for the agent. Use a release with `agent` in its help or build from source.

## Run from source

Build from the repository root. This example runs offline in a fresh directory.

```sh
cargo build --release --locked
app="$PWD/target/release/artpop-rust"
"$app" simulate --help
work=$(mktemp -d)
(cd "$work" && "$app" simulate --example stars-and-galaxies-from-photometry | "$app" --offline simulate)
echo "$work/output/scene.png"
```

Exports include `simulation.json` for replay. Use `artpop-rust --help` for discovery. Keep calibrated planes for measurement and check sampling, interpolation warnings and aperture losses.

[Gallery](examples/README.md) · [Interface and scientific limits](docs/CLI_MCP_CONTRACT.md) · [Development and evidence](docs/README.md)

## License

`artpop-rust` is licensed under the [Apache License 2.0](LICENSE). Bundled filter metadata, zero points, and the test isochrone are converted from [ArtPop](https://github.com/ArtificialStellarPopulations/ArtPop) (see the [MIT license](LICENSE-ArtPop)). MIST model grids are distributed by the [MIST project](https://mist.science) under its own terms and are downloaded on demand.
