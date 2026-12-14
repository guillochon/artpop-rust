# Synthetic observations

The [gallery](../assets/artpop-rust-hero.jpg) shows agent-generated images. Use these ideas for scene design. Preserve the distinction between measured inputs and illustrative choices.

For runnable [simulation examples](simulations/), start with `artpop-rust simulate --help`. The [smoke test](run.sh) exercises the CLI from a checkout.

## Ideas to try

Substitute any of these subjects in the [coding-agent prompt](../README.md#quickstart-with-a-coding-agent).

- `an ancient globular cluster observed with the Roman Space Telescope`
- `a nearby dwarf spheroidal galaxy with Rubin/LSST`
- `an edge-on spiral galaxy with a glowing golden bulge and blue star-forming disk`
- `an ultra-diffuse galaxy like NGC 1052-DF2 — keep the FITS files too`
- `M13 globular cluster observed with the Roman Space Telescope`
- `the Double Cluster (h & χ Persei) with Roman WFI`
- `a giant elliptical galaxy with a globular cluster halo and surface brightness fluctuations in Hubble ACS/WFC`
- `a Whirlpool-style interacting spiral galaxy pair with young star-forming clusters`
- `Markarian's Chain — a Virgo-like galaxy group with luminous ellipticals, spirals, globular cluster halos, and a deep Rubin/LSST background`
- `a Hubble Ultra Deep Field with ~1,500 diverse galaxies across redshifts and 4-spoke Hubble diffraction spikes on foreground stars`

## M13 through Roman WFI

The comparison pairs [Roman commissioning observations of M13](https://roman-docs.stsci.edu/roman-news-hub/roman-commissioning-datasets/high-cadence-time-series-datasets) with an illustrative simulation in F062, F106 and F184. The insets show the cluster core and halo, diffraction spikes and the background galaxies NGC 6207 and IC 4617.

![Real Roman WFI L3 coadd of M13 compared side by side with an artpop-rust synthetic reproduction, including zoomed insets of M13's core and halo, 12-spoke diffraction spikes on a bright star, NGC 6207, and IC 4617.](../assets/m13-roman-wfi-real-vs-sim.jpg)

*Observations from NASA/STScI/MAST Roman WFI Program 1055. See the [annotated simulation](../assets/m13-roman-wfi-sim.jpg).*
