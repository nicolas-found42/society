# The omp `ratchet` command: what it is and how to run it

Question: is `ratchet` an `omp` CLI subcommand? If not, what is it, where does it live, and how do you run the init → split → approve → check → run → gate → train loop?

Short answer: `ratchet` is **not** a CLI subcommand. It is a **session-scoped eval-kernel helper**: a `ratchet(flow)` global injected into both the Python and JavaScript `eval` runtimes, plus a **`/ratchet` slash command** that enables it for the current session only and kicks off the loop. The host (not the model) owns approvals, the frozen train/test split, completeness and held-out checks, and the keep/revert gate decision. All flow state lives under `.omp/ratchet/<flow>/`.

Adapted from the claude-api skill's build-eval, eval-audit, and hillclimb guides (Apache-2.0, github.com/anthropics/skills) — `src/prompts/tools/ratchet.md:5`.

## 1. CLI subcommand vs eval global — verdict

| Hypothesis | Verdict | Evidence |
|---|---|---|
| `omp ratchet ...` CLI subcommand | **No.** No such subcommand exists. | `omp://cli-reference.md` subcommand table (all commands "as registered in `packages/coding-agent/src/cli-commands.ts"`) has no `ratchet` or `eval` row; upstream `packages/coding-agent/src/commands/` lists 52 `*.ts` command files, none named `ratchet.*`. |
| Python/JS `eval` global `ratchet(flow)` | **Yes.** Both preludes export a `ratchet` global. | `src/ratchet/prelude.js` and `src/ratchet/prelude.py` each define `ratchet(flow)`; `prelude-definition.ts` sets `exports: ["ratchet"]`. |
| `/ratchet` slash command | **Yes.** Enables the prelude session-only and submits a kickoff prompt. | `src/slash-commands/builtin-modes.ts`: `{ name: "ratchet", description: "Build (or reuse) an eval for an LLM flow, then hillclimb it unattended" }`, wired through `prepareRatchet()` + `executeAcpBuiltinSlashCommand`. |
| Persistent setting | No, session-only by default. | `ratchet.enabled` defaults `false` (`omp://settings.md`); `/ratchet` applies a session override that is never persisted (`test/slash-commands/ratchet.test.ts` asserts global settings stay `{}`). |

`xd://eval/ratchet` (the doc route named in the task) is the in-session route to the model-facing doc: the prelude registers `documentation: ratchetDocumentation` imported from `src/prompts/tools/ratchet.md`, and `omp://tools/eval.md` states extension-prelude docs are served at `xd://eval/<name>`. From outside a session, that same file is the doc — its full text is the contract/API/phases reference used below.

## 2. Where it lives (upstream source map, `can1357/oh-my-pi`, `main` as fetched 2026-11-13)

| Piece | Path |
|---|---|
| Prelude factory, params schema, approval tiers, headless rule | `packages/coding-agent/src/ratchet/prelude-definition.ts` (319 lines; `"/** Create the ratchet eval prelude; /ratchet enables it for the session via ratchet.enabled. */"`) |
| JS global installed into the JS eval VM | `packages/coding-agent/src/ratchet/prelude.js` |
| Python global installed into the Python eval kernel | `packages/coding-agent/src/ratchet/prelude.py` |
| Host core: state, stats, keep/revert gate | `packages/coding-agent/src/ratchet/ratchet.ts` (~1050 lines; header: "host-side state, statistics, and keep/revert gate for the `/ratchet` eval hillclimb") |
| Model-facing doc (served as `xd://eval/ratchet`) | `packages/coding-agent/src/prompts/tools/ratchet.md` |
| Kickoff prompt rendered by `/ratchet` | `packages/coding-agent/src/prompts/ratchet-kickoff.md` |
| `/ratchet` spec + `prepareRatchet()` | `packages/coding-agent/src/slash-commands/builtin-modes.ts` (`RATCHET_REQUIRED_TOOLS`, `prepareRatchet`, `name: "ratchet"` spec) |
| `ratchet.enabled` setting registration | `packages/coding-agent/src/tools/settings.ts:606-608` (`id: "ratchet.enabled"`, `type: "boolean"`; default `false` per `omp://settings.md`) |
| Session wiring (mid-session toggle reconcile) | `packages/coding-agent/src/session/agent-session.ts:2464` (`cfgRatchetEnabled.listen(...)` → `#reconcileEvalPreludeSetting`, `:2509-2511`) |
| Prelude framework (stale-capture fail-closed, approval flow) | `packages/coding-agent/src/eval/preludes.ts` (`EvalPreludeDefinition`, `invokeEvalPrelude`) |
| Tests | `packages/coding-agent/test/ratchet.test.ts`, `packages/coding-agent/test/slash-commands/ratchet.test.ts` |

## 3. Invocation forms

### 3.1 `/ratchet [flow and goal]` (slash command, TUI and ACP/text)

- Description shown to the model: `"Build (or reuse) an eval for an LLM flow, then hillclimb it unattended"`, `inlineHint: "[flow and goal]"`, `allowArgs: true`.
- `prepareRatchet()` requires the **`eval` and `task` tools** active (`RATCHET_REQUIRED_TOOLS = ["eval", "task"]`); otherwise it fails with `` `/ratchet needs the <missing> tool active.` `` and leaves the prelude off.
- On success it flips `cfgRatchetEnabled` via **session override** (`override`, "never persisted") and renders `ratchet-kickoff.md` with the user's request wrapped as data: `<ratchet-request>\n<request>\n</ratchet-request>`. With no request: `"No flow named \u2014 the ask form MUST establish which flow to climb."`
- If the session cannot host the prelude, the override is **rolled back** and it fails with `"The ratchet eval prelude is unavailable in this session."`
- TUI delivery: hidden developer/synthetic message queued behind any in-flight run ("Same delivery as /guided-goal"); the agent's batched `ask` grill is the first thing the user sees. ACP/text delivery: returns `{ prompt: kickoff }`.
- Without the `ask` tool the kickoff says: `"No ask in this session: NEVER build or approve. Continue only an existing flow whose status() shows every approval current"` (matches the Headless rule below).

### 3.2 `ratchet(flow)` eval global (Python shown; JS identical except camelCase `offLimits`, `testFraction`)

Every method is async and returns plain data (`details` of the host result; non-empty `text` is printed). `r = ratchet("inbox-routing")` binds flow dir `.omp/ratchet/<flow>/`.

| Method | Host action | Returns |
|---|---|---|
| `await r.init(cases=[...], harness=[...], change=[...], off_limits=None, command=None)` | Creates/resumes `_state.json`; repo-relative paths only; `change` may not overlap cases/harness/off-limits/flow state | state (`"ratchet flow <flow> ready"`) |
| `await r.plan(goal={...}, reps=2, stop={...}, command=..., prices={...})` | Sets target/direction/holds, reps, stop rule, runner command, model prices | state (`"plan updated for <flow>"`) |
| `await r.split({id: tag, ...}, test_fraction=0.4, seed=None)` | Random tag-stratified train/test split; frozen once the baseline is gated | `{train_ids, test_ids, seed}` + `"split <flow>: <n> train / <m> test (seed <s>)"` |
| `await r.approve(stage, question=..., preview=...)` | Host dialog for `inputs \| grader \| plan`; binds current content hash | `{approved}` or `{approved: False, aborted, feedback}`; already-current → `{approved: True, already: True}` |
| `await r.check(variant)` | Preflight: approvals current, variant is next (`baseline`, then `v1`...), command substituted | `{variant, command, cases, reps, expected_rows, out_dir}` |
| `await r.gate(variant, change="one line")` | Validates completeness/isolation, computes paired deltas vs best, records round, writes `status.md` | `{decision, reasons, warnings, deltas, best, plateau, done, table}` |
| `await r.train(variant)` | Analyzer input: train rows, train trace paths, per-case target history | `{variant, rows, traces, history}` |
| `await r.status()` | Approvals (`missing \| stale \| current`) + round table (★ marks best) | full state + `approval_status` |

Flow names match `/^[a-z0-9][a-z0-9_-]{0,63}$/`; variants match `/^(baseline\|v[1-9][0-9]*)$/` (`ratchet.ts`). `plan()` goal shape: `target` (a `grade` key, `score` for scalar grades, `cost_usd`, `latency_s`, or a numeric row field), `direction` (default higher; `cost_usd`/`latency_s` default lower), `hold` (guardrails), `directions` (per-metric overrides). `reps` is a positive int and **cannot shrink after the baseline**; `stop` is `{plateau: int >= 2 (default 3), rounds: int >= 1?}`; `prices` is `{model: {in, out, cache_read?, cache_write?}}` in USD per MTok; `command` supports `{variant}` and `{flow_dir}` substitution.

Approval tiers (`ratchetApproval`): `status`/`check`/`train` → `"read"`; everything else → `"write"`. The status line of a successful host call renders as `` ratchet("<flow>").<action>(<variant\|stage>) `` plus ` → <decision>` for gates.

## 4. End-to-end workflow (per `src/prompts/tools/ratchet.md`)

- **Phase 1 — Grill (one `ask` form).** Read the code, then ask everything in one form with recommendations preselected: flow + entry point, input source (best first: production transcripts → bug reports/tickets → 5–10 hand-written cases → anchored synthesis), goal (raise metric / cut cost or latency holding quality / move model), what may change vs off-limits, stop rule (plateau / N rounds / one round at a time). Existing eval → reuse cases/grader/runner plus a thin adapter to the layout below.
- **Phase 2 — Build.** 15–100 cases, positives AND negatives, hard-for-human reasons (never today's-model failures), gold answers with provenance (never a compared model's outputs). `init` → `approve("inputs")` (every case as a compact table; revise until approved). Cheapest sufficient grader: programmatic check → pairwise blind judge → pointwise rubric of checkable claims → human spot-check; judge model ≠ model under test. Pilot 3–5 cases and read one full row. Preflight: oracle ~100% / null ~0%, judge rejects empty/"I don't know"/confident-wrong-answer, grade determinism, induced API error lands in `errors.jsonl`. `approve("grader")` on 5 pilot cases. Any user-disagreed grade = grader not ready.
- **Phase 3 — Plan and baseline.** `split` → `plan` → `approve("plan")` (change/no-change table, goal, cases × reps × model, measured pilot wall-clock scaled up, stop rule; last stop). Noise floor for a pass rate ≈ `1/sqrt(n_test · reps)` (25×2 ≈ ±14 pts) — raise reps/cases if it exceeds the actionable gain. `check("baseline")` → run its command with `bash` async → `gate("baseline")`. Heed warnings (near-ceiling → switch goal to cost/latency; train/test mismatch → report; infra errors → fix runner first).
- **Phase 4 — Climb (unattended).** Per round `vN`: (1) **Analyze** — `train(prev)` view into one fresh `agent(prompt, schema=CHANGE)` subagent (`{behavior, evidence: [{trace, quote}], diff, expected_regressions}`); describe failing behavior, never paste case content into the tuned surface. (2) **Apply** — de-fluff, edit only `change` paths, write `vN/change.md` (first line = one-line summary) and `vN/change.patch`. (3) **Run** — `check("vN")` then its command via `bash` async; stay idle, results auto-deliver. (4) **Gate** — obey the verdict: `keep` → build on it; `revert` → `git apply -R vN/change.patch`; `rerun` → resume errored slots or append reps to `vN` and the best round, then gate again. One status line per round (decision, test score ± noise, best so far). `plateau: True` → categorize before any further content round; `done: True` → report.
- **Stall — categorize, don't grind.** Freeze the rubric, then `judge_batch` remaining train failures into `artifact_gap | grader | harness | structural | variance`; read low-confidence verdicts yourself. `grader` → fix grader, re-approve `grader`, re-grade every stored variant, restart from baseline if the ranking flips. `harness` → fix runner, re-approve. `structural` → reorganize instead of adding content. `variance` → report best-so-far or raise reps. Grader/reps/price changes mid-loop invalidate approvals by design (content-hash staleness, §7); changing cases after the baseline cannot be re-approved — start a new flow.
- **Phase 5 — Report.** Leave tuned files at the best round (`status()` ★). Rewrite `narrative.md`: status table, recommended change, versus-baseline test delta with intervals (within noise → say so, recommend not merging), why-trust-it, what else was tried. Tag changes `[REQUIRED]`/`[TUNE]`; 2–3 before/after train pairs; failure taxonomy; untried levers. Then ask once whether to commit the eval (runner, cases, grader, flow dir minus `traces/`).

## 5. File layout + runner contract

On-disk layout (`.omp/ratchet/<flow>/`, follows the claude-api skill's eval layout so its report builders can read it — `ratchet.ts` header): `_state.json`, `baseline/`, `v<N>/`, each variant dir holding `results.jsonl`, optional `errors.jsonl`, and `traces/<id>_rep<k>.json` (train cases only). `gate()` also writes `status.md` (markdown round table). All paths are resolved against the session cwd and must stay inside the workspace (`normalizeRepoPath` rejects escapes).

The runner is the user's code in the user's idiom; it calls the app's real entry point, never a re-implemented model call. Its output under `{flow_dir}/{variant}/`:

- `results.jsonl`: one line per (case, rep), appended as each finishes — `prompt_id`, `rep`, `prompt`, `tags` (`tags[0]` = split stratum), `grade` (bool, number, or `{metric: number}`), `explanation?`, `status` (`ok \| truncated`), `model` read from the response, `usage`, `latency_s`, optional `judge_model`/`judge_usage`.
- `errors.jsonl`: attempts that never produced a scorable output (API error after retries, timeout, grader crash, served-model mismatch) with a failure class. **Never a zero in `results.jsonl`.** `errors.jsonl` is append-only across resumes; a result row supersedes earlier error rows for its slot.
- `traces/<id>_rep<k>.json`: full transcript as `[{role, content, thinking?, name?}]`, `role \in {system, user, assistant, tool_call, tool_result}`. **Train ids only — the gate throws on any test trace.**
- Discipline: resume idempotent on (case, rep); hard per-case wall-clock ceiling; jittered backoff with recorded retry counts; strict scoring (pass-on-retry is a fail unless the user decides otherwise); bounded concurrency near the rate limit; fresh state per trial. Ground truth reachable by the grader only — not in the app's prompt, tools, sandbox, or anything the model under test can read.

## 6. Gate decisions, plateau, done

`gate()` first re-runs `check()` (approvals current, variant next-in-sequence — a repeat is allowed only when the last round's decision was `rerun`), then enforces, in order: no duplicate (case, rep) result rows; every slot scored or error-recorded (baseline refuses errored-only slots outright); no test transcripts; valid target metric present; guardrails measurable (≥2 measured cases per split, else it throws rather than silently pass). Warnings (non-fatal): stray ids ignored, unpriced models, truncated rows (excluded from quality means), infra-error counts, near-ceiling baseline (≥0.95 on a higher/0–1 metric → aim at cost/latency or harder cases), train/test mean mismatch beyond noise.

| Decision | Meaning | When (vs best round, paired per-case deltas) |
|---|---|---|
| `baseline` | Reference recorded | First gate; sets `best`, records `baseline_inputs_sha`; reports the test noise floor |
| `keep` | Build on it; becomes new `best` | Target **up on train AND test**, no guardrail down |
| `revert` | Throw the change away (`git apply -R vN/change.patch`) | Any guardrail down; target down; train-only up (**overfit suspect**); or flat within noise |
| `rerun` | Don't decide yet; fix and re-gate | Slots only errored; or test-only up ("append reps to `vN` and best, then gate again") |

Statistics: per-case means over reps, two-sided 95% CI half-width via Student-t (`T_CRITICAL` df 1–30, else 1.96); paired per-case deltas with verdicts `up \| down \| flat` (gain outside the CI). `cost_usd` is always computed: explicit row value wins, else served-`model \times usage` (+ judge) priced from the model catalog, else `plan(prices=...)`; unpriced models warn. Truncated rows are excluded from quality means.

Bookkeeping per round: `{round, variant, change, decision, reasons, train, test, errors, truncated, at}`; `rerun` replaces the round in place, else appends. `baseline`/`keep` reset `flat_rounds` to 0 and set `best`; `revert` increments it. `plateau = flat_rounds >= stop.plateau`; `done = plateau || (stop.rounds reached)`; the host prints `"plateau reached: categorize remaining train failures before another content round"` or `"round limit reached: report"`.

## 7. Approvals, staleness, headless

- **Host-owned approval dialog** (`askApproval`): no recommended option, no timeout; only an explicit **Approve** records. Options: Approve ("Record this approval and continue") / Revise ("Say what to change; nothing is recorded") / Abort ("Stop the ratchet run"). Question + preview go in the dialog body so every surface (incl. ACP) renders the reviewed material. Chat-away → `{approved: False, feedback: "User asked to discuss first"}`; timeout → `feedback: "No answer before timeout"`.
- **Staleness = content hashes** (`stageDigest`): `inputs` → sha256 over case files; `grader` → sha256 over harness files; `plan` → sha256 over the canonical plan (goal, reps, stop, command, change/off-limits paths, frozen split, prices — so price overrides reopen the plan). `status()` reports `missing \| stale \| current` per stage; `check()`/`gate()` require all three current.
- **Freshness is re-verified at record time**: after the user approves, the host reloads state and records only if the digest is unchanged, else `{approved: False, feedback: "The material changed during review; approve again"}`. Already-current approvals return immediately without asking. `plan` approval additionally requires goal + reps + command + split to exist.
- **Cases are immutable after the baseline**: `check()` compares the live inputs digest to `baseline_inputs_sha` and refuses ("Start a new flow with init() under a new name"); `split()` throws once any round exists.
- **Stale-capture fail-closed** (`invokeEvalPrelude`): authorization resolves against the live session registry before the handler runs and is re-checked after any awaited approval; a disabled/replaced prelude's captured function cannot retain host access.
- **Headless**: approvals need an interactive UI — otherwise `ToolError("ratchet approvals need an interactive session; headless runs can only continue a flow whose approvals are current")`, which also suggests `tools.approval.ratchet: allow`. Without `ask`, never build or approve: continue only a flow whose `status()` is all-`current`, else stop. Headless subagents run `yolo` with prompt-resolution failing closed (`omp://approval-mode.md`), so the same all-current rule is what keeps unattended climbs safe. Concurrent same-flow calls are serialized by an in-process lock (`withFlowLock`); per-flow state also survives kernel resets (it lives in `_state.json`, not VM memory).

## 8. What it is NOT

- **Not a CLI subcommand.** There is no `omp ratchet ...`; it cannot run outside a session. (Verified §1.)
- **Not a generic test runner.** It runs nothing itself: `check()` only resolves the runner command; the agent executes it (typically `bash` async) and the host only reads the result files — and throws on duplicates, gaps, or malformed rows instead of papering over them.
- **Not a prompt-optimizer that edits arbitrary files.** It edits only approved `change` paths (overlap with cases/harness/off-limits/flow state is rejected at `init`); one idea per round; gate verdicts must be obeyed (`revert` means revert).
- **Not a judge/model router.** Grading policy is the user's (programmatic → blind pairwise → rubric → spot-check); the one hard rule is judge model ≠ model under test. `judge_batch` is used only for failure categorization in stall analysis.
- **Not persistent enablement.** Default off; `/ratchet` flips a session override (global config untouched); mid-session toggles reconcile the live prelude with a hidden notice instead of rebuilding the cached system prompt.
- **Not test-transparent.** Test transcripts must never exist (gate rejects them); the analyzer sees train rows/traces/history only; the driver reads scores only. `status.md` is host-written; `change.md`/`change.patch`/`narrative.md` are agent-written conventions from the doc, not host outputs.

## 9. Sources and verification status

Primary sources only. Upstream = `github.com/can1357/oh-my-pi`, `main`, fetched 2026-11-13. Local CLI = `/Users/nicolas/.local/bin/omp` (213 MB compiled binary, not UTF-8 readable); local session transcripts written 2026-11-13 record `"runtime":{"version":"18.20.0"}` (e.g. `~/.omp/agent/sessions/-Documents-github-pool-cpp/2026-11-13T03-08-14-273Z_*/TablePhotoResearch.jsonl:3`).

| Claim | Source |
|---|---|
| Not a CLI subcommand | `omp://cli-reference.md` full subcommand table + "registered in `packages/coding-agent/src/cli-commands.ts`"; upstream `src/commands/` listing (52 files, no `ratchet.*`) |
| Eval-global + prelude wiring | `src/ratchet/prelude.js`, `src/ratchet/prelude.py`, `src/ratchet/prelude-definition.ts`, `src/eval/preludes.ts`; `src/tools/settings.ts:606-608`; `src/session/agent-session.ts:2464,2509-2511` |
| `/ratchet` behavior | `src/slash-commands/builtin-modes.ts` (`prepareRatchet`, spec), `src/prompts/ratchet-kickoff.md`, `test/slash-commands/ratchet.test.ts`, `omp://settings.md` (`ratchet.enabled`, default `false`, session-only) |
| Contract, API, runner, phases, headless | `src/prompts/tools/ratchet.md` (= the doc served at `xd://eval/ratchet`); `omp://tools/eval.md` (prelude docs live at `xd://eval/<name>`) |
| Layout, gate math, plateau/done, approvals | `src/ratchet/ratchet.ts` (header, `RATCHET_ROOT`, `RATCHET_STAGES`, `FLOW_NAME`/`VARIANT_NAME`, `T_CRITICAL`, `gateVariant`, `stageDigest`, `checkVariant`, `trainView`) |
| Headless/fail-closed rules | `prelude-definition.ts` (`askApproval` error), `preludes.ts` (`invokeEvalPrelude`, `approvePreludeInvocation`), `omp://approval-mode.md` (headless subagents, prompt fail-closed) |
| Corroboration (older snapshot) | `~/.omp/.../url-search/1dj0kcp5iwwth.ts:302-303,329-330,2581-2598` and `96siw6atchr5.ts:2867-2937` (verbatim 18.14.0 source captures; line numbers have since shifted) |

Explicitly **unverified** (could not verify from here — no shell to run the binary, binary not text-searchable with available tools, `xd://eval/*` in this harness is the MCP-tool namespace, not an omp session): exact `omp --help` / `omp ratchet --help` output (moot — no such subcommand per the two sources above); a live in-session read of `xd://eval/ratchet` (content verified instead via the exact file that serves it); the binary's exact build version (conflicting signals: transcripts say 18.20.0, stale global `@oh-my-pi/*` packages say 18.11.3); the upstream version that introduced ratchet.
