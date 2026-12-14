---
name: astro-rgb-rendering
description: Compose or refine an astronomical color image from existing multiband planes, diagnose clipping and adjust display choices in artpop-rust.
---

Check `artpop-rust rgb --help` for standalone flags. For an inline composite use `artpop-rust simulate --help` and follow the action's field help for RGB. JSON and flag spellings can differ. Start with one advertised preset and inspect the effective settings.

Confirm registration, pixel scale, units, band order and background. Map wavelengths to colors deliberately. Explain any false color. Preserve the original calibrated planes. Correct mismatched PSFs or astrometric shifts before trying to fix colored halos with saturation.

Inspect the composite at full resolution and as a thumbnail. Check channel clipping, sky color, faint structure and bright cores. Adjust one setting at a time and compare with the same inputs. Avoid inventing faint structure from noise. Report the mapping, display adjustments and any unresolved saturation.
