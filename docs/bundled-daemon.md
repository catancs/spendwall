# Bundled daemon binary

Both SDKs ship the compiled `spendwall-daemon` binary inside the package you
install, so there is no separate daemon-install step. This is the esbuild
model: the package you `npm install` / `pip install` carries a
platform-specific native binary, and the SDK resolves it at runtime.

## How resolution works

`findDaemonBinary` (TypeScript) and `find_daemon_binary` (Python) resolve the
binary in the same order:

1. **`SPENDWALL_DAEMON_BIN`** — explicit override. If set, it must exist (an
   absent path is a hard error); the bundled binary is not consulted.
2. **Bundled** — the binary shipped inside the installed package, if present.
3. **`$PATH`** — a `spendwall-daemon` on `PATH` (the dev fallback, for working
   from a `cargo build` checkout).
4. **Error** — none of the above; the message tells you to set
   `SPENDWALL_DAEMON_BIN`, install the bundled package, or put the binary on
   `PATH`.

Steps 2 and 3 are skipped only when a valid override is set; otherwise the
resolver always tries bundled before falling through to `PATH`.

## npm mechanism

`@spendwall/client` declares `optionalDependencies` on four per-platform
packages:

```
@spendwall/daemon-darwin-arm64
@spendwall/daemon-darwin-x64
@spendwall/daemon-linux-arm64
@spendwall/daemon-linux-x64
```

Each of those packages physically contains the `spendwall-daemon` binary for
one platform and sets npm's `os`/`cpu` fields, so npm installs **only** the
package matching the host and silently skips the rest (that is why they are
*optional* dependencies — a skipped one is not an install failure). At runtime
`resolveBundledBinary("spendwall-daemon")` resolves
`@spendwall/daemon-<os>-<arch>` via node module resolution and returns the
absolute path to the executable inside it.

`scripts/build-npm-daemon-packages.mjs` generates one such package from a built
binary (`<binary> <os> <arch> <version> <out-dir>`).

Both `findDaemonBinary` and `resolveBundledBinary` are exported from
`@spendwall/client` for callers who want the resolved path directly.

## Python mechanism

The `spendwall` wheel embeds the binary at `spendwall/_bin/spendwall-daemon`.
`resolve_bundled_binary("spendwall-daemon")` returns that path when it exists
and is executable, so a platform-specific wheel needs no extra dependency.
`sdk/python/scripts/embed_binary.py` embeds a built binary into the package
tree.

## This is resolution only — auto-spawn is still opt-in

Setting up the bundled binary changes **nothing** about runtime behavior on its
own. `ensureDaemon` / `ensure_daemon` still only spawn the daemon when
auto-spawn is explicitly enabled — `autoSpawn: true` (TS),
`auto_spawn=True` (Python), or `SPENDWALL_AUTOSPAWN=1` in the environment. The
default is off: with no daemon running and auto-spawn off, the SDKs raise
`DaemonNotRunningError` rather than starting one. A later sub-project flips that
default to deliver true zero-install start-up; until then bundling only
guarantees that *when* a spawn is requested, the binary can be found without a
manual install.

## Local verification

`scripts/smoke-bundled-binary.sh` proves the chain end-to-end on your machine:
it builds the daemon, generates and installs the per-platform package / wheel
from disk (no registry), and asserts that resolution returns the bundled binary
rather than falling through to `PATH`. It is a local check and is **not** wired
into CI.

## Known limitations and deferred work

- **Nothing is published.** This sub-project ships the package *generator* and
  the runtime resolver, not the release-pipeline jobs that build and publish
  the four `@spendwall/daemon-*` packages and the per-platform Python wheels. A
  real install from a registry is not yet possible.
- **Per-platform wheel tagging is required at release.** The wheel the smoke
  builds locally is tagged `py3-none-any` but contains the host binary. The
  release pipeline must build properly platform-tagged wheels
  (cibuildwheel-style) so that, e.g., a Linux user cannot `pip install` a macOS
  binary. The resolver falls through to `$PATH` when no bundled binary is
  present, but a *wrong-platform* binary present in a mis-tagged wheel would
  resolve and then fail to exec — so correct tagging is a release requirement,
  not a nicety.
- **Only the daemon is bundled today.** A bundled `spendwall` CLI package
  (`@spendwall/cli-<os>-<arch>`) is a future addition; the resolver already
  accepts `"spendwall"` as a name and maps it to the `cli` package base, so the
  mechanism is in place ahead of the packages.
