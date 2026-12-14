# AGENTS.md

## Checks

Use Python 3.11 with `validation/requirements.txt`. See CI for the pinned Python ArtPop checkout and package tests.

```bash
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --release --locked
python3 validation/agent_workflows.py --check
python3 -m unittest discover -s tools -p 'test_*.py' -v
```

Perf comparison against `main`:

```bash
python3 tools/perf_suite.py ab-git --base-ref main --suite standard --repeat 6
python3 tools/perf_suite.py run --help
```

## Releases

Cut from an up-to-date, clean `main` after CI is green:

```bash
git checkout main && git pull --ff-only origin main
tools/release.sh <patch|minor|major|X.Y.Z> --dry-run
tools/release.sh <patch|minor|major|X.Y.Z>
```

`tools/release.sh` bumps `Cargo.toml` + `Cargo.lock` (unless tagging the current version), runs clippy and tests (`--locked`), commits, creates annotated tag `vX.Y.Z`, and pushes atomically to trigger `.github/workflows/release.yml` (5-target binaries, `SHA256SUMS.txt`, and PyPI wheels/sdist).

- Re-run a failed release job via GitHub Actions or `workflow_dispatch` with the existing `vX.Y.Z` tag for transient runner/network failures; code fixes require a new `patch` tag.
- Never force-move a published tag; cut a `patch` release instead.
- Top-level `skills/` ships in the binary. Use live help for options and keep scientific guidance in the skills.
