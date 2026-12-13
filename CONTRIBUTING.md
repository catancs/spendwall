# Contributing to Spendwall

Thanks for your interest! Spendwall is a young project, so the process is light.
Open an issue to discuss anything non-trivial before you start, then send a PR.

By contributing you agree that your contributions are licensed under the
project's [Apache-2.0](LICENSE) license. Please also read our
[Code of Conduct](CODE_OF_CONDUCT.md).

## Project layout

Spendwall is a Rust workspace (the daemon, proxy, gateway, CLI, MCP server, and
panel backend live in `crates/`) plus:

- `sdk/typescript` — the `@spendwall/client` TypeScript SDK,
- `sdk/python` — the `spendwall` Python SDK,
- `ui/` — the React control panel,
- `docs/` — user and architecture docs.

## Build & run

You need a recent stable Rust toolchain (the repo pins `1.92.0` via
`rust-toolchain.toml`) and Node 18+ for the panel UI, which release builds
embed and refuse to build without.

```bash
npm --prefix ui ci && npm --prefix ui run build
cargo build --release          # binaries land in target/release
export PATH="$PWD/target/release:$PATH"
spendwall demo                 # seeds a throwaway scenario and opens the panel
```

See [docs/quickstart.md](docs/quickstart.md) to get an agent metered.

## Tests

```bash
cargo nextest run --workspace  # preferred (CI uses nextest)
cargo test --workspace         # works too if you don't have nextest
```

Install nextest with `cargo install cargo-nextest` (or via
`taiki-e/install-action`, which is what CI uses).

## Gates your PR must pass

CI (`.github/workflows/ci.yml`) enforces these on every PR — run them locally
first:

```bash
npm --prefix ui ci && npm --prefix ui run build   # the panel asset tests need it
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build --workspace --bins --tests
cargo nextest run --workspace --profile ci
cargo deny check
```

The test job runs on both macOS and Linux. There is also a Helm/workspace
version check (`scripts/check-appversion.sh`) — only relevant if you bump the
workspace version.

### SDK changes

If you touch `sdk/**`, the `sdk` workflow (`.github/workflows/sdk.yml`) runs:

TypeScript (`sdk/typescript`):

```bash
npm ci
npm run lint
npx vitest run
npm run build
```

Python (`sdk/python`):

```bash
pip install -e .[dev]
pytest -q
```

## Commit & PR

- Keep PRs focused; logically scoped commits are easier to review.
- Reference any related issue in the PR description.
- Make sure all gates above are green before requesting review.
