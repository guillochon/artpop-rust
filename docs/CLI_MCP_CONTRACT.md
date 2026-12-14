# CLI and MCP guide

Start with `artpop-rust --help`. Run `artpop-rust simulate --help` and follow the action help it prints. Planning prints a brief for an agent without rendering. The rendering actions accept simulation requests. Look up one nested field at a time. Use the printed schema command for JSON types and the example command for a template. Supply the referenced files, data, IDs and physical inputs. The [offline walkthrough](../README.md) runs without external inputs. MCP clients should discover the tools and input schemas from their connected server.

## Plan and execute

Discover validation, estimates and build capabilities with `artpop-rust system --help`. Check errors, estimates, required data and effective settings before a small render. Preflight cannot promise that downloads, a referenced file, memory or output space will be available at execution. A partial MIST grid can cover a request. A locally recorded hash alone establishes no upstream provenance.

Keep the input, seed, engine revision, reference hashes and warnings. The envelope's resolved request records normalized inputs. Simulation stages report effective settings after preset expansion. Compact responses omit the echoed request. Separately supplied field layers need their own inputs for replay. An inline stellar overlay replays with the retained source in scenes and unselected observations. It has no population rows, so materializing the source for composition, selections or individual magnitude errors is unsupported.

The artifact root stores reusable intermediates and jobs. Set the simulation's output directory for exports. Keep filenames unique even when replacing earlier files. Use a fresh directory for each experiment. Bundle exports preserve nonempty directories even with overwrite. MCP file roots restrict reads and writes. Durable jobs require persistent storage and inherit the submitting service's execution policy. Check job status before retrying a timeout.

## Interpreting images

- Coordinates are zero-based pixel centers. FITS WCS uses one-based reference pixels. Check orientation when comparing a display to an array. A clipped frame loses light. PSF boundary handling also affects edge flux.
- Use explicit distance, angle, magnitude system and bandpass conventions. For AB surface brightness, convert calibrated flux to Jy and divide by a million and the solid angle of a square pixel in steradians. Check FITS units and the effective zero point. Display stretches do not calibrate data.
- Nearest-pixel deposition quantizes positions before convolution. Linear deposition conserves interior flux and centroid but adds up to 0.25 pixel² variance per axis. It approximates subpixel positions. Precision astrometry and undersampled diffraction patterns require a separately validated detector response.
- Check convergence at finer sampling for compact or highly flattened components. Compare adjacent grids when interpolation pairs different evolutionary points or extends a shorter track. Treat illustrative fields, PSF extensions and preset observing conditions as model assumptions.

[Development and historical evidence](README.md)
