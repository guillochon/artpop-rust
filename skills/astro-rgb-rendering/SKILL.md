---
name: astro-rgb-rendering
description: Compose or refine an astronomical color image from existing multiband planes, diagnose clipping and adjust display choices in artpop-rust.
---

Use `artpop-rust rgb --help` for FITS files or artifacts. For full control over stored images through JSON or MCP, see `artpop-rust image rgb --help`. To make a composite during simulation, see `artpop-rust simulate --help outputs.rgb`. Start with one preset and inspect the effective settings.

Confirm registration, pixel scale, units, band order and background. Map wavelengths to colors deliberately. Explain any false color. Preserve the original calibrated planes. Correct mismatched PSFs or astrometric shifts before trying to fix colored halos with saturation.

Inspect the composite at full resolution and as a thumbnail. Check channel clipping, sky color, faint structure and bright cores. Adjust one setting at a time and compare with the same inputs. Avoid inventing faint structure from noise. Report the mapping, display adjustments and any unresolved saturation.
