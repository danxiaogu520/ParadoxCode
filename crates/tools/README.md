# Repository tools

`tools` owns developer commands, local performance measurements, semantic audits, real-process
LSP contracts, extension validation, documentation and release/CI orchestration. Run it
from the repository root:

```sh
cargo run --locked -p tools -- --help
cargo run --locked -p tools -- gates core-fast
cargo run --locked -p tools -- gates vscode
cargo run --locked -p tools -- lsp test
```

Use a command's `--help` for inputs. `--root` selects a repository; defaults are derived from
the compiled workspace. An explicit `--server` pins the tested binary and fails if it is missing.
Without it, real-server tests build the current debug binary before running.

中文指南见[性能测量与历次结果](PERFORMANCE.md)和[语义审计](AUDIT.md)。
在仓库根目录运行 `cargo run --locked -p tools -- lsp test` 可检查真实服务器协议。

## Commands and ownership

| Command | Implementation | Purpose |
| --- | --- | --- |
| `rules check / fmt / schema / bake` | [editor.rs](src/editor.rs), rule compiler | Rule authoring through the compiler's existing Rust CLI |
| `audit diagnose / sweep / baseline` | [audit/client.rs](src/audit/client.rs) | Real LSP diagnostics, phase/resource measurements and frozen query probes |
| `audit errors / diff` | [audit/resources.rs](src/audit/resources.rs), [audit/compare.rs](src/audit/compare.rs) | Per-error resource evidence and complete diagnostic/SQLite comparisons |
| `audit completions` | [audit/completions.rs](src/audit/completions.rs) | Complete IDE candidates before LSP truncation, with a bounded-LSP equality check |
| `audit templates` | [audit/templates](src/audit/templates/mod.rs) | Owned text/call/finite-domain references and frozen real-LSP editing observations |
| `perf bench / baseline / ab / profile` | [perf/workflow.rs](src/perf/workflow.rs) | Warmup, repetitions, frozen binaries, comparisons and external profilers |
| `perf probe / compare` | [perf/client.rs](src/perf/client.rs) | Actual LSP initialization, readiness, open/edit publication and interactive queries |
| `perf suite / pair` | [perf/suite](src/perf/suite/mod.rs) | Repeatable stdio workloads, closed-overlay cycles, alternating same-host comparisons and regression thresholds |
| `perf summary` | [perf/summary.rs](src/perf/summary.rs) | Render saved reports as Markdown for local review and CI |
| `perf vscode` | [perf/vscode.rs](src/perf/vscode.rs), [editor probes](../../editors/vscode/test/perf) | Measure editor completion and transcoding, compare complete responses and sampled resources |
| `perf memory` | [perf/memory.rs](src/perf/memory.rs) | Sequential measured-child peak RSS, phase RSS and diagnostic signatures |
| `perf init / status / import-corpus / control` | [perf/workflow.rs](src/perf/workflow.rs) | Environment checks, owned local inputs and native comparison workflows |
| `editor check / compile / test / package` | [editor.rs](src/editor.rs) | Static contracts, translations, TypeScript compilation, behavior tests and VSIX packaging |
| `lsp test` | [e2e.rs](src/e2e.rs) | Real-binary startup, semantic tokens, mission payloads, document changes, and queries |
| `fuzz smoke` | [ci.rs](src/ci.rs) | Bounded nightly runs over every registered target |
| `gates / check / documentation / release / ci` | Adjacent Rust modules | Local test groups, policy, generated views and CI/release workflows |

The LSP transport client lives in [pdc](../pdc/src/client.rs) and is shared by developer audits,
measurements, and transport tests. MCP has its own build and contract suite in the independent
`ParadoxCodeMCP` project. Tools invoke installed `node`, TypeScript, VSCE, VS Code, Cargo,
profilers and GitHub CLI with argument vectors. These remain external runtimes/toolchains.

The extension's actual JavaScript behavior tests remain under
[editors/vscode/test](../../editors/vscode/test). `tools editor test unit` runs those tests and
the LSP contracts; `contract` adds package inventory checks; `ci` also produces a VSIX.
`host` explicitly launches the VS Code/Electron suite. Normal CI groups do not download Electron.

## CI evidence and release promotion

`cargo run --locked -p tools --no-default-features -- ci ...` builds control and packaging
commands without the analyzer, game rules or SQLite. The default `analysis` feature preserves
the complete developer CLI; unsupported analysis commands fail explicitly in lightweight mode.

The [delivery module](src/delivery.rs) owns strict CI receipts, source/tree/check-policy and
resolved Rust-toolchain matching, safe GitHub artifact decoding and candidate manifests.
`ci plan` selects complete Full CI. `ci receipt` requires every quality job to succeed;
skipped, failed or partial results cannot manufacture full evidence. Candidate preparation accepts
only manual Full CI from main for the exact source commit and run attempt. Quick checks and
validation-branch pushes cannot authorize release. Missing evidence requires another manual run.

`ci production-audit` audits the npm lockfile without install/lifecycle scripts, fails on high
advisories or an unavailable endpoint, and uses bounded network retries. Routine CI also audits production dependencies directly with npm. This command runs in Full CI,
before candidate builds and immediately before promotion; database refreshes do not rerun the
unit suite or rebuild packages.

`ci candidate-plan` resolves reviewed main source and prior CI. `ci candidate-smoke --binary PATH`
checks native release startup, version, embedded rules and owned diagnostics with bounded LSP I/O.
`ci candidate-vsix` verifies and
reuses the original CI VSIX. `ci seal-candidate` validates all five server archives, checksums,
VSIX identity and dated release notes, then records exact source and digest evidence without a
formal tag. `ci promote --candidate-run RUN_ID` verifies that complete envelope before tag creation.
It uploads to a resumable staging draft and verifies all remote bytes before its final mutations:
formal tag reservation and immutable public publication.
Matching existing assets are retained; mismatched or published assets are never overwritten.

The [release runbook](../../RELEASING.md) owns dispatch, recovery and public installation acceptance.
Generated candidates and downloaded evidence remain under `target/`; only repository-owned inputs
and fixtures participate in CI.

## Diagnostics and semantic evidence

```sh
cargo run --locked -p tools -- audit diagnose \
  --server target/debug/paradoxcode --mod /path/to/mod \
  --vanilla-cache /path/to/vanilla.pdcindex --output target/diagnostic-reports/current
cargo run --locked -p tools -- audit baseline \
  --server target/debug/paradoxcode --vanilla-source /path/to/corpus \
  --vanilla-cache /path/to/vanilla.pdcindex --output target/performance-results/current
cargo run --locked -p tools -- audit errors \
  --report target/performance-results/current/project-report.json \
  --installation /path/to/game --output target/performance-results/error-review
cargo run --locked -p tools -- audit diff \
  --before target/performance-results/before --before-cache /path/to/before.pdcindex \
  --after target/performance-results/after --after-cache /path/to/after.pdcindex \
  --output target/performance-results/comparison.json
cargo run --locked -p tools -- audit completions \
  --baseline target/performance-results/current/baseline-latest.json \
  --cache /path/to/vanilla.pdcindex --output target/performance-results/completions
```

The server supplies its active rule hash, version and arena counts through `pdc/analyzerInfo`.
Reports freeze that identity with the binary digest. Rule baking and audit commands use no
sidecar manifest. Readers still accept historical report field names and validate their identities
against the selected server, cache and report.

Persistent caches use the workspace LSP release version. Updating the version rebuilds semantic
indexes and misses older parse entries. Same-version development rebuilds require explicit index
regeneration and clearing the parse cache before behavioral validation.

Error IDs preserve the previous Python serializer, including occurrence numbers for identical
diagnostics, so saved decisions stay valid. Decisions require an explanation and evidence;
unmatched decisions, incomplete reports and inconsistent totals fail. Frozen resource reuse
requires `--prior-review`, `--prior-cache` and `--cache`, identical source roots/fingerprints and
an untampered prior report. It inherits evidence only for exact diagnostic identities.

Comparisons retain duplicate counts, exact messages, moved-position guards, truncation and
unpaired prefix samples. Equal counts do not approve semantics. Full completion exports verify
the golden input digest and equality of the first 512 IDE candidates with the recorded LSP set.
Current exports call IDE directly. An explicitly selected historical `--repo`/`--mode legacy`
uses an isolated Rust compatibility harness without modifying that checkout's source.

## Template references and editing baselines

```sh
cargo run --locked -p tools -- audit templates --check-only \
  --output target/performance-results/template-reference
cargo run --locked --release -p tools -- audit templates \
  --server /path/to/frozen/paradoxcode --samples 20 \
  --output target/performance-results/template-owned
cargo run --locked --release -p tools -- audit templates \
  --server /path/to/frozen/paradoxcode --samples 20 \
  --vanilla-cache /path/to/frozen/vanilla.pdcindex \
  --output target/performance-results/template-with-vanilla
```

The owned [text matrix](src/audit/templates/cases.json) records expected text, Missing/Empty/Hole,
guards, source ranges, resource limits and evidence status. The reference substitutes lossless text
independently of HIR replay. Its one-pass project profile does not rescan inserted markers, and
all unobserved EU4 engine behavior stays explicitly unverified. Concrete named-call cases use an
explicit stack and the ordinary parser after substitution; they retain frame/caller provenance,
test finite same-name calls and limits, and check the expanded invalid terminal against ordinary
first-party diagnostics. Scalar argument blocks are supported; general block-argument and engine
termination semantics remain pending. The [finite relation matrix](src/audit/templates/finite.json)
exhaustively joins assignments before projecting a parameter, including incompatible witnesses.

These references define the declared project support profile. A runnable EU4 installation is not
required for this engineering workflow. Engine evidence status is separate from analysis validity:
unverified engine behavior does not invalidate ordinary queries under adopted project conventions.
Interpretations outside that support profile retain local conditions or unknown results rather
than silently choosing the reference's provisional behavior as an engine guarantee.

The [editing trace](src/audit/templates/queries.json) freezes source and UTF-16 cursor anchors.
Each state queries completion, hover, definition, references, rename, code actions, symbols,
semantic tokens, text diagnostics and completion resolve when a candidate exists.
Rename rejection is retained as an observed RPC result. Every other request failure fails the run;
missing/deduplicated diagnostic publication is recorded without inventing a zero latency.
The first request is separated from warmed samples. Repeated-response stability, fixture and
binary hashes, rule/version identity, optional cache identity and sampled process RSS are recorded.
RSS sampling may require local process-statistics permission; missing samples stay explicit.

`reference.json`, `call-reference.json` and `finite-reference.json` verify owned expectations.
`baseline.json` records current LSP behavior, including known omissions and deliberate future
behavior changes; it is not a correctness oracle or a claim that the redesign is complete.
Re-run with identical frozen binaries, cache and fixtures. Preserve the previous output directory
when comparing revisions. Failed runs cannot leave the prior baseline marked successful.

## Performance measurements

Start with `cargo run --release --locked -p tools -- perf suite`. It builds an optimized server or
accepts a frozen executable with `--server`. Each independent session creates a private profile,
project, live editor overlays and an indexed dependency. One process builds the missing dependency
index, then a new process restarts with the same cache. Fixture generation and compilation precede
timing. `--files` controls dependency files and `--document-entries` controls events in the open
document. `--cache` adds a private copy of an optional Vanilla index. The OS filesystem cache is shared.

| Workload | Observations |
| --- | --- |
| Lifecycle and resources | Initialize, indexed readiness, first dependency lookup, shutdown, idle CPU, sampled peak working set and phase snapshots |
| Editor requests | First and repeated completion, quoted parameters, completion resolve, hover, definition, references, prepare/execute rename, quick fixes, formatting, document/workspace symbols and semantic tokens |
| Edit propagation | Versioned open and incremental/full-change diagnostics, changed-token delta reconstruction, configuration changes, save/close and disk symbol visibility |
| Scheduling | Parallel hover/completion/tokens/symbols, rapid replacement with cancellation, latest result checked against a settled query, editing during reindex |
| Cross-file edit trials | Reopen large callers at three positions, change a template parameter in another overlay, request diagnostics while typing, verify the new candidate and close both files |
| Workspace work | Watched create/change/delete through observable symbol changes, explicit reindex, validate and format in the temporary project |
| Game-specific requests | Rules, script symbols and uses, localisation, full-text and editor searches, result detail, previews, textures and protocol transcoding |

```sh
cargo run --release --locked -p tools -- perf suite --server /path/to/before --sessions 3 --samples 10 --output target/performance-results/before.json
cargo run --release --locked -p tools -- perf suite --server /path/to/after --sessions 3 --samples 10 --baseline target/performance-results/before.json --fail-over 15 --min-delta-ms 2 --output target/performance-results/after.json
cargo run --release --locked -p tools -- perf compare --compare target/performance-results/before.json target/performance-results/after.json
```

Suite reports carry the binary hash, fixture and cache hashes, workload settings, per-request
samples in milliseconds, validated result counts, cancellation outcomes and process observations.
Each method's first invocation runs in a fixed editor sequence and can benefit from earlier
methods. `repeat` measures the same position at one revision. Nearest-rank P95 appears at 20
samples and P99 at 100. One hundred requests in one process still represent one session.
Comparison requires matching workloads and scenario counts. It uses P95 when available and
the median otherwise. The optional gate requires both a relative regression and an absolute
increase above the noise floor (1 ms by default). Run baseline and candidate on the same host
and alternate order across pairs. Exceptions and timeouts produce a failed report with the
completed measurements. A cancelled completion that finished before cancellation retains a
missing post-cancel interval. Keep UI paint, full-response equivalence and real-mod replay
as separate measurements using the editor harness and `perf completion` below.

The report also computes mixed-burst requests per second and workspace validation/formatting
throughput. Resource comparisons show the observed session count and only compute a difference
when both sides have complete samples. With an external index, a workspace rename can be
refused when template references are incomplete. That specific refusal has its own series.
The local-parameter rename case must produce edits in both configurations.

### Compare two server builds

```sh
cargo run --release --locked -p tools -- perf pair --before /path/to/baseline-server --after /path/to/candidate-server --pairs 4 --edit-rounds 20 --document-entries 256
```

`pair` uses the current measurement client for both executables. Each pair runs on the same
host with fresh private fixtures for each arm. Pairs alternate A/B and B/A. The default
`target/performance-results/pair.json` identifies the binaries, execution order and the
sibling directory containing every raw suite report and per-pair comparison. A failed
request or an incompatible workload fails the command and identifies the affected run.
Earlier suite reports remain comparable with reports from the same workload version.

The paired verdict covers five latency series spanning fresh and cached startup to ready,
open to first completion, last edit to a verified completion, and a watched change until
the new symbol is visible and the old symbol disappears. Each pair contributes one
observation per binary per series. Open/last-edit use the within-session P95 at 20 or
more edit rounds and the median below 20. Startup and the watched change each contribute
one timing per process scenario. The report includes all paired deltas, their median,
range and median absolute deviation. Reopening an overlay resets its edits and can reuse
process caches. Each pair starts independent server processes.

By default a slowdown is reported when **at least three quarters of the pairs** exceed
both 20% and 5 ms on the same series. Set `--fail-over` and `--min-delta-ms` to change
the limits. `--enforce` requires at least four pairs and returns failure on that verdict.
Point both sides at the same server to measure the runner's variability.

Run `cargo run --release --locked -p tools -- perf summary target/performance-results`
to render the [Performance workflow](../../.github/workflows/performance.yml) job summary
without rerunning the benchmarks. Supply a directory containing `pair.json`. The command
includes `soak.json` and `large-files.json` when present. Keep all three reports from the
same run. CI provides `baseline-commit.txt` and `candidate-commit.txt`. Local reports
without these files use the executable hashes from `pair.json`.

### Measure VS Code completion and transcoding

Run `tools perf vscode --help` for the probes. On Windows, copy the
[example](../../editors/vscode/test/perf/config.example.json) to
`editors/vscode/test/perf/config.local.json` and fill in the installed VS Code executable,
compiled extension, local workspace, expected indexed file count and frozen servers.
Omit `vanillaCache` for a project without a base index. The host probes use Node and the
extension's installed test dependencies. Each label uses an isolated editor profile.

```sh
tools perf vscode run editors/vscode/test/perf/config.local.json baseline base-1
tools perf vscode run editors/vscode/test/perf/config.local.json candidate new-1
tools perf vscode compare target/performance-results/vscode-completion --baseline base-1 --candidate new-1
tools perf vscode stdio sample.yml /path/to/baseline /path/to/candidate
tools perf vscode transcode sample.yml 1 4 19
```

The Rust comparator checks source fingerprints, indexed file counts, readiness protocol,
all response fields and request counts across matched labels. Differences return a failure
and remain in `vscode-comparison.json`. The timing targets are reported separately.
`stdio` checks each encoder and decoder result byte for byte. For `transcode`, set
`PDC_VSCODE_EXECUTABLE` and `PDC_COMPLETION_SERVER` to the editor and server paths.
It edits only temporary copies. Reports, profiles and sample copies stay under
`target/performance-results/`. Keep local source material and full responses private.

### Repeated open/edit/close workload

```sh
cargo run --release --locked -p tools -- perf suite --sessions 1 --samples 1 --document-entries 2000 --soak-cycles 100
```

`--edit-rounds` defaults to five. Every trial checks the disk parameter on open, the
renamed parameter after the last keystroke, and removal of an overlay-only definition on
close. `--soak-cycles` defaults to zero. When enabled it continues this workload in the
same process. At the initial checkpoint and up to eight later checkpoints, the harness
waits the configured idle interval after close and samples server CPU and working set.
The trace includes completed cycles, cancellations, last-edit latencies by window and
end-to-start working-set change. The running report is saved atomically at each checkpoint,
outside the request timers. Retained allocator pages can contribute to working-set growth.

The Performance workflow builds both binaries on each Windows and Linux runner. A PR
with the `perf-validation` label compares its head with its base SHA and enables enforcement for
the five selected series. A push to
`ci/perf-validation/**` compares with its merge base against the default branch.
Manual runs use the nearest reachable release tag unless given a baseline ref and allow
optional enforcement. Validation-branch runs report timing
regressions as advisory findings. CI publishes a summary and raw evidence. The 100-cycle
test uses 400 extra event entries. A separate six-round run uses 2,000 entries to measure
large-file costs. Both dimensions are configurable for local stress runs. The Rust
microbenchmarks run on Linux.

```sh
cargo run --locked -p tools -- perf bench --repeat 3 -- -p engine --bench index_cache --locked
cargo run --locked -p tools -- perf probe --no-cache
cargo run --locked -p tools -- perf compare --workspace /path/to/mod --cache /path/to/cache.pdcindex
cargo run --locked --release -p tools -- perf completion \
  --workspace /path/to/mod --trace /path/to/completion-trace.json \
  --server /path/to/paradoxcode --cache /path/to/vanilla.pdcindex \
  --samples 100 --reindex --output target/performance-results/completion.json
cargo run --locked -p tools -- perf baseline before --skip-sweep --repeat 3
cargo run --locked -p tools -- perf ab before --bench-only --repeat 3 --fail-over 10
cargo run --locked -p tools -- perf profile bench:index_cache --flavor samply
cargo run --locked -p tools -- perf memory \
  --before /path/to/before/mem_probe --after /path/to/after/mem_probe \
  --source /path/to/corpus --output target/performance-results/memory \
  --require-identical-diagnostics
```

Benchmark logs, individual runs and medians are retained. A/B rejects mismatched benchmark
inventories and records diagnostic work differences separately. Timings still need repeated
runs and semantic review. Failed or missing samples remain explicit; unobserved/deduplicated
publications never become zero-latency measurements.

`perf completion` replays existing files as editor overlays, leaving their disk text untouched.
The trace is `{"cases":[{"path":"events/example.txt","needle":"add_prestige","occurrence":0}]}`;
`occurrence` selects the zero-based occurrence of the ASCII token in decoded source. It records
the first open, repeated settled queries, incremental typing with cancellation, and optional
overlap with reindexing. `--full-text` instead stresses full-document change notifications.
Response timestamps are captured by the stdout reader before queued responses are drained.
P50/P95/P99 use nearest ranks; canceled responses and empty results have separate counts, and
small-sample P99 is the maximum. The final typing result must match the settled result, and
unchanged-document responses must agree after removing snapshot revision metadata.
Optional diagnostic publication waits are bounded by `--publication-timeout-ms` (2 seconds);
missing publications are recorded. A reindex made obsolete by an edit is recorded explicitly.
The report includes source/binary hashes, source-root inventory and initialization options.

For installed dependencies, pass `--dependency ID=/path/to/mod` to `probe`, `compare` or
`completion`. Add `--dependency-index ID=/path/to/mod.pdcindex` to replay its indexed startup
path. Both flags may be repeated. Source order is preserved and the server gets a private copy
of each dependency database because startup may refresh it. Reports record the original path
and input hash. Each typing phase also exposes its last edit and cancellation counts.

`tools lsp test` includes an owned Unicode/CRLF completion replay with overlapping edits and
reindexing. `tools editor test host --server /path/to/paradoxcode` exercises 30 actual VS Code
completion-provider requests after edits and writes `target/performance-results/editor-completion-host.json`.
It uses a temporary workspace and profile. This measures the editor command, middleware and
LSP round trip; suggest-widget painting and native Windows execution require separate measurements.

`perf sweep --cold` uses a new dedicated cache path. Native cache construction is recorded as
`cache_build_ms`; the report explicitly identifies fresh construction followed by server loading.
Existing user caches are retained. Compare runs with the same cache protocol, inputs, binary
build mode and filesystem state.

Memory pairs alternate execution order and use the Unix platform `time` utility's measured-child
`wait4` peak. Phase RSS comes from the child's `/proc` record on Linux and `ps` on macOS.
Periodic LSP RSS in probe/compare/sweep/suite is a separate sampled measurement. Windows reuses
one observer for periodic process sampling. Exact memory pairs require Unix. Profiling requires
`samply` or Linux `perf`.

Save machine settings in the ignored `crates/tools/config.local.toml` so they survive
`cargo clean`. The performance workflow uses an explicit `--config` first, then this file,
then the previous `target/perf/config.local.toml` location. Inspect the effective settings
with `tools perf status`.

```toml
source = "/path/to/local/corpus"
cache = "/path/to/local/cache.pdcindex"
vanilla_origin = "/path/to/installed/game"
edg_origin = "/path/to/local/mod"
control_repo = "/path/to/native/control/checkout"
control_rules = "/path/to/control/rules"
control_binary = "/path/to/control/binary"
```

CLI paths take precedence. Existing `PDC_VANILLA_SOURCE`, `PDC_VANILLA_ORIGIN`,
`EDG_WORKSHOP_SOURCE`, `CWTOOLS_REPO`, `CWTOOLS_RULES`, `CWTOOLS_NATIVE_BIN`, diagnostic-client
and performance-client environment inputs are supported. Shell configuration is not executed.
`init --install` explicitly opts into the Linux apt adapter; ordinary checks do not install tools.

## Local outputs and validation

Corpus inputs remain in `data/`. Generated reports, caches, profiles, baselines and release
staging remain under ignored `target/`. Output guards reject traversal and symlink escapes.
Licensed corpus text and machine paths stay local; remote CI runs only owned fixtures and
benchmarks. Findings needing a decision remain pending until reviewed.

```sh
cargo test --locked -p tools
cargo run --locked -p tools -- gates audit
cargo run --locked -p tools -- documentation check
```

CI calls the same native operations. Workflow YAML retains triggers, toolchain setup, runner
matrices, permissions and dependencies. Release publication still verifies tag provenance,
successful CI, complete checksummed assets and the draft upload before making it public.
The PR autosync job executes code from the trusted default branch when using its write token.
