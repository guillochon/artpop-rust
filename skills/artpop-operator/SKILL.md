---
name: artpop-operator
description: Set up or troubleshoot artpop-rust workspaces, MCP servers, offline data, batch processing, durable jobs and artifact storage.
---

Start with `artpop-rust --help` using the intended executable. Follow the relevant subcommand's help. Install the skills bundled with that executable. Preserve local edits and use a fresh workspace if a managed file conflicts.

For MCP use the server's advertised tools and input schemas. Check `artpop-rust mcp --help` before changing discovery profiles. Keep the same data and artifact roots across calls. Use allowed file roots and keep protocol stdout clean.

Discover preflight via `artpop-rust system --help`. Check the exact compositions and optics needed. A partial grid can suffice. Fetch missing inputs with permission, then retest offline. An estimated working set excludes some process overhead. Star chunks still compete with images, catalogs, optics, retained products and concurrent requests.

Test a single seeded case before scaling out. Use persistent storage for durable jobs. After a timeout, inspect job state and existing files before retrying. Preserve the request, warnings and artifact IDs. Check dependencies before cleanup.
