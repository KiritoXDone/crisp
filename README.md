# Crisp

Lightweight native screenshot and clipboard manager built in Rust with [CPUI](https://cpui.io), targeting macOS, Windows, and Linux.

See the [architecture specification](docs/ARCHITECTURE.md) for the process topology, rendering and IPC contracts, privacy rules, release budgets, and phased roadmap.

## Phase 0 process and transport probe

Use Rust 1.89 or newer. Start the resident agent in one terminal.

```sh
cargo build --release
target/release/crisp agent
```

Run the following commands in another terminal. Running `crisp` without arguments starts the agent or wakes the existing instance's managed UI.

```sh
target/release/crisp ping
target/release/crisp capture
target/release/crisp status
target/release/crisp pressure
target/release/crisp shutdown
```

- `capture` writes a **synthetic** 5120 × 2880 BGRA8 image directly into a new shared mapping. It does not read your screen. The managed UI is headless. Run `crisp ui` separately for the interactive CPUI starter window.
- The agent negotiates a 25-second warm idle timeout. Change it with `crisp agent --warm-idle-ms 350` or `CRISP_WARM_IDLE_MS`. The flag takes precedence. `pressure` exercises the same eviction path as a native memory warning.
- Set `CRISP_RUNTIME_DIR` for isolated instances. On Unix this must be a private, user-owned directory with mode 0700 and a short socket path. Windows uses it to namespace a local, user-only named pipe.
- `clip` reports unsupported and `mcp` denies access until the corresponding services and grants exist. Worker commands exercise lifecycle only. The default features enable `vision` and `media`. Enable `sync` explicitly with `--features sync`.

## Verification

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo check --no-default-features
cargo check --all-features
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release
python3 benchmarks/handoff.py --runs 100 --cooldown
```

The macOS probe starts a private agent, includes the first capture, and reports the median and nearest-rank P95. The agent starts its clock just before shared-memory allocation, after initiating any UI spawn. `handoff_ns` ends on receipt of `SnapshotMapped` after descriptor, backing, generation and boundary pixel checks. `release_ns` also includes a full byte comparison, unmapping and receipt of `SnapshotReleased`. The CLI waits for release. These times exclude CLI startup, native screen acquisition and visible rendering.

The probe sums process-tree `phys_footprint` from `footprint` and RSS from `ps`, checks `vmmap` summaries and counts open descriptors with `lsof`. The optional cooldown waits 60 seconds for the default idle policy to return to the agent alone.
