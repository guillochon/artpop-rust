---
name: simulate-astro-object
description: Simulate stellar populations and telescope images from physical parameters or observed photometry. Use for a new render, including calibrated science images.
---

Carry the request through to a verified image. Use the same executable throughout. Start with `artpop-rust simulate --help` and adapt the closest example in a fresh directory. List specialized guidance with `artpop-rust agent skills`. Append a skill name to read it.

For named targets look up physical parameters and cite sources. Preserve measured positions, apparent magnitudes, bands and units when supplied. Otherwise choose a stellar population, spatial profile and field of view. Explain any unsupported physics before substituting a model.

Use the field help for configuration details. Check presets via `artpop-rust telescope --help`. For custom setups use `artpop-rust filters --help` and `artpop-rust psf --help`. Validate and estimate before rendering. Check `artpop-rust data --help` for missing model grids. Fetch only the required compositions within the allowed download budget.

Render with a fixed seed. Inspect the PNG, warnings, framing, sampling, captured flux and clipping. Refine and rerender as needed. Preserve calibrated planes for measurements. Report interpolation uncertainty, illustrative choices and material limitations.

Return the PNG and replay configuration with the seed, assumptions and any requested science products.
