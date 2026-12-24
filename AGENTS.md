# Agent Instructions — Society (`society`)

## Quick Orientation
- Rust 2024 workspace with 9 crates under `crates/` (`soc-core`, `soc-matter`, `soc-objects`, `soc-world`, `soc-biology`, `soc-mind`, `soc-sim`, `soc-cli`, `soc-viewer`).
- Workspace lints deny all compiler warnings, `unsafe_code`, and `clippy::all`. Always run:
  ```bash
  cargo test --release --workspace
  cargo clippy --workspace --all-targets
  python3 scripts/check_docs.py
  ```
- See [`README.md`](README.md), [`docs/ADRs.md`](docs/ADRs.md), and [`GLOSSARY.md`](GLOSSARY.md) for architecture and invariants (`INV-01`..`INV-07`).

## Debugging Past or Intermittent Failures
- Follow [`docs/DEBUG_RUNBOOK.md`](docs/DEBUG_RUNBOOK.md) before guessing causes or re-running blind.
- Structured operational evidence is written to `$SOC_LOG_DIR` (default `.soc-logs/events.jsonl`) via `soc_core::observability` and queried with `society-cli query-evidence`.
- Every diagnosis must cite retrieved evidence (`op_id`, `ts_iso`, `event`, `version`, and payload fields) and check `search_metadata.status` (`ok` vs. `partial` vs. `unavailable`).
- Never let observability or logging affect simulation determinism (`state_hash` / `INV-04`), and never leak secrets or personal data into event payloads.
- If you add or rename a `society-cli` subcommand, update `docs/site/reference.html` and `docs/urls.txt` (`python3 scripts/check_docs.py --write-urls`) so CI docs checks pass.
