# AGENTS.md

## Checks

Use Python 3.11. The [CI workflow](.github/workflows/ci.yml) pins the upstream ArtPop checkout for parity tests and checks the packages.

```bash
python3 -m pip install -r validation/requirements.txt
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --release --locked
python3 validation/agent_workflows.py --check
python3 -m unittest discover -s tools -p 'test_*.py' -v
```

## Performance against `main`

```bash
python3 tools/perf_suite.py ab-git --base-ref main --suite standard --repeat 6
python3 tools/perf_suite.py run --help
```

## Skills

The binary embeds `skills/*/SKILL.md`. Optional scripts are available in the repository and standalone release archives. Keep scientific guidance in skills and use live CLI help for options.

## Releases

Cut releases from a clean, up-to-date `main` after CI passes.

```bash
git checkout main && git pull --ff-only origin main
tools/release.sh <patch|minor|major|X.Y.Z> --dry-run
tools/release.sh <patch|minor|major|X.Y.Z>
```

`tools/release.sh` bumps `Cargo.toml` + `Cargo.lock` (unless tagging the current version), runs clippy and tests (`--locked`), commits, creates annotated tag `vX.Y.Z`, and pushes atomically to trigger `.github/workflows/release.yml` (5-target binaries, `SHA256SUMS.txt`, and PyPI wheels/sdist).

- Re-run a failed release job via GitHub Actions or `workflow_dispatch` with the existing `vX.Y.Z` tag for transient runner/network failures; code fixes require a new `patch` tag.
- Never force-move a published tag; cut a `patch` release instead.
