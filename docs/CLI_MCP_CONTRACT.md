# CLI and MCP guide

Use `artpop-rust agent --help` for read-only guidance. The calling agent performs the work. `artpop-rust simulate --help` lists simulation inputs, executable examples, preflight options and field lookup. For other operations use `artpop-rust operations --help` and inspect the relevant command's help. Discovery templates can require your own files, IDs or data. MCP clients should discover the tools and schemas from the connected server.

## Execute and replay

Check errors, estimates, required data and effective settings before a small render. Preflight cannot promise that downloads, a referenced file, memory or output space will be available at execution. A partial MIST grid can cover a request. A locally recorded hash alone establishes no upstream provenance.

Keep the input, seed, engine revision, reference hashes and warnings. Exports include a replayable `simulation.json` with resolved defaults and seed. Reuse the original working directory, model data, input files and artifact store. Select a fresh output directory for the replay. Without exports, keep the envelope's resolved request. Simulation stages report effective settings after preset expansion. Compact responses omit the echoed request. Separately supplied field layers need their own inputs for replay. An inline stellar overlay replays with the retained source in scenes and unselected observations. It has no population rows, so materializing the source for composition, selections or individual magnitude errors is unsupported.

The artifact root stores reusable intermediates and jobs. Set the simulation's output directory for exports. Keep filenames unique even when replacing earlier files. Use a fresh directory for each experiment. Bundle exports preserve nonempty directories even with overwrite. MCP file roots restrict reads and writes. Durable jobs require persistent storage and inherit the submitting service's execution policy. Check job status before retrying a timeout.

## Interpreting images

- Coordinates are zero-based pixel centers. FITS WCS uses one-based reference pixels. Check orientation when comparing a display to an array. A clipped frame loses light. PSF boundary handling also affects edge flux.
- Use explicit distance, angle, magnitude system and bandpass conventions. For AB surface brightness, convert calibrated flux to Jy and divide by a million and the solid angle of a square pixel in steradians. Check FITS units and the effective zero point. Display stretches do not calibrate data.
- Nearest-pixel deposition quantizes positions before convolution. Linear deposition conserves interior flux and centroid but adds up to 0.25 pixel² variance per axis. It approximates subpixel positions. Precision astrometry and undersampled diffraction patterns require a separately validated detector response.
- Check convergence at finer sampling for compact or highly flattened components. Compare adjacent grids when interpolation pairs different evolutionary points or extends a shorter track. Treat illustrative fields, PSF extensions and preset observing conditions as model assumptions.

[Development and historical evidence](README.md)
