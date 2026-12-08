# Twelve Humans benchmark and verification report

Reference machine: 18-core Apple M5 Pro, 48 GB RAM, arm64, macOS 27.0.1 (26A434). Release builds use Rust 1.99.0 with thin LTO.

## Headless throughput

Run a one-year benchmark with 12 founders and seed 101.

```sh
cargo build --release --workspace
./target/release/twelve-humans-cli benchmark --days 365 --grid-size 32
./target/release/twelve-humans-cli benchmark --days 365 --grid-size 64
```

These measurements were taken while other verification jobs were active. The intermediate build includes indexed object queries, per-person pacing, corrected combustion, and storage tracking.

| Build | Grid | Simulated days | Founders → living | Ticks | Wall time | Simulated years per minute |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Resumed checkpoint | 32 × 32 | 365.01 | 12 → 3 | 47,241 | 211.749 s | 0.28 |
| Intermediate build | 32 × 32 | 365.01 | 12 → 3 | 25,820 | 170.128 s | 0.35 |
| Intermediate build | 64 × 64 | 365.03 | 12 → 4 | 38,951 | 263.730 s | 0.23 |
| Draft revision `b7d3577` | 32 × 32 | 365.04 | 12 → 5 | 14,770 | 73.394 s | 0.82 |
| Draft revision `b7d3577` | 64 × 64 | 365.03 | 12 → 3 | 49,628 | 167.463 s | 0.36 |
| Draft revision `26db736` | 32 × 32 | 365.03 | 12 → 4 | 15,292 | 40.812 s | 1.47 |
| Draft revision `26db736` | 64 × 64 | 365.00 | 12 → 10 | 17,022 | 62.829 s | 0.95 |

Revision `26db736` met the 1.0 target from OQ-04 at 32 × 32. Its 64 × 64 run was 2.8 seconds over the one-minute budget.

A fixed-seed comparison for the object-query changes used seed 3, a 32 × 32 region, and 120 days. The two executables produced the same final state hash (`f5b5a32d468cb626`) and all 12 people survived. Observed wall time fell from 27.44 to 16.10 seconds. After the combustion fix, the peak temperature in the same scenario fell from 89,583,016 K to 1,150 K. The former figure came from retaining combustion heat as the fuel mass approached zero.

## Verification commands

```sh
cargo test --release --workspace
cargo clippy --workspace --all-targets -- -D warnings
./target/release/twelve-humans-cli validate-materials
./target/release/twelve-humans-cli determinism-audit --seed 42 --steps 200 --threads 8
./target/release/twelve-humans-cli fuzz-tools --trials 5000 --seed 2026
```

The release suite passed 59 tests, including all nine tracked offscreen reference frames. The junction test matched all 16 cached outputs to the uncached model and verified that the cache only activates after repeated stable operation. The channel test checked antenna coupling and the receive-noise threshold. The seed-42 determinism audit for draft revision `b7d3577` produced `b1d43c37950bc397` across straight, save/reload, and eight-thread runs.

## Long-horizon milestone gates

```sh
./target/release/twelve-humans-cli sweep --seeds 30 --days 8030 --grid-size 32 --require-v1
```

The v1 gate uses seeds 1–30 in the mild, bare-hands scenario with all 12 founders in full simulation. It requires zero invariant failures and 3–29 seeds reaching all five v1 milestones. The sweep reports the five individual events to identify which ones a run lacks. Extinction ends a seed early and counts as a completed trial.

A separate 200-day sweep of four seeds with `--with-distant-settlement` completed with zero invariant failures. The M2–M7 indicators are signals for further verification against the [PRD exit criteria](plan/PRD.md#13-phased-engineering-roadmap--milestone-exit-criteria). For example, seeing a voltage peak and a mechanical power peak does not prove sustained power. Seeing a settlement receive symbols does not prove two-way exchange or growth in range and bitrate.

The first-winter probe used six mild, bare-hands seeds over 430 days each. Four seeds produced seven births in total. All six reached the end with no invariant failures or extinctions. Five reached sustained fire and all six made a cutting edge and an enclosed shelter. None kept edible food through the lean season. This probe could not test adulthood for children born during the run.

The earlier M0–M7 counts were measured on a different engine that included scripted milestone paths. The results in this report are limited to the revised engine and the commands above.
