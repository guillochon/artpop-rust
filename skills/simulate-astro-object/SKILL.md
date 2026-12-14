---
name: simulate-astro-object
description: Create synthetic telescope images and stellar populations with artpop-rust from physical parameters or observed photometry. Use for new simulations, including requests for calibrated science images.
---

## Choose the model

Use the same executable for discovery and rendering. Start with `artpop-rust simulate --help`. Choose an advertised action that fits the evidence.

- With measured positions and apparent magnitudes, preserve the catalog, bands and units.
- With age, composition, distance and luminosity or mass, use population synthesis. Check model coverage and download size first.

If no action fits, explain the limitation before changing the physical model.

## Build the request

Follow the action help command printed by the CLI. Treat its example as a template and supply missing inputs. For nested options, use the field lookup printed in help or inspect the relevant part of the schema. Find other operations through `artpop-rust operations --help`. Check each additional command with `--help` before using it. Look up supported instruments and filters only as needed. Reuse discoveries within the task.

## Verify the result

Use `artpop-rust system --help` to find validation and cost checks. Then make a small seeded render in a fresh directory. Check warnings, field coverage, captured flux and clipping. Test finer sampling for compact sources. Inspect the preview while preserving calibrated planes.

If interpolation aligns rows instead of matching evolutionary points, or extrapolates the tail, compare adjacent grids and report the uncertainty.

Return the requested files, request and seed. Identify illustrative inputs and material scientific limitations.
