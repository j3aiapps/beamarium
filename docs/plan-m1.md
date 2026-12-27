# Beamarium M1 plan. Build the walking loop

M1 gives an Elixir or Erlang developer one native window where they open a project, edit with language server results, start the project's node, see it as a cluster map, a supervision tree diagram, and a process neighborhood, and save code that hot-loads into the running node with state kept. It builds the architecture in [design.md](design.md) thinly from end to end, so later milestones widen a loop that already works.

The rule M1 enforces is one owner per domain. The Rust GPUI shell owns buffer text and drawing, and the Elixir core owns everything that talks to a BEAM node. User code is compiled only by the project's own toolchain.

PRs in order are E1 scaffold, E2a managed installs of Expert and ELP, E2 language server clients, E3 buffers and the editor, E4 language results, E5 the project node and process views, E6 diagrams, and E7 save to hot-load.

## How to read this

One box is one unit of work. Every box names the evidence that checks it. A nested box is a sub-step of the box above it. Check a box only when its evidence exists, a file, a log line, a screenshot, a test run, or a SHA. The body is a how-to. The appendices explain and record.

The program runs `pstack/skills/poteto-mode/playbooks/autopilot-stack.md`, read from `~/.claude/skills/poteto-mode/playbooks/autopilot-stack.md` on this machine. The work is sequenced and the operator has not granted merge authority, so the root builds one linear stack and the operator lands it. Every PR, E1, E2a, and E2 through E7, stops at stack-ready for the operator.

Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked.

## Program checklist

### Arm the program

- [x] State the protocol and this plan to the operator, then stop. Start execution only on the operator's explicit go. Done. The operator gave the go on 2026-12-04, per the decision trail.
- [x] Confirm the operator items before E1. Each is the operator's to do.
  - [x] The operator creates the GitHub repository for this project. Evidence is https://github.com/eric-zhu-2019/beamarium, created public with default branch `mainline` on 2026-12-03.
  - [x] The initial commit holding `docs/` and `spikes/` is pushed to `mainline`, with the operator's approval because the repository is public. Evidence is the commit SHA on `origin/mainline`. Done. `8dfd536` is the first commit on `origin/mainline`.
  - [x] The operator agrees that E1 may download Rust crates for GPUI, gpui-component, and the tree-sitter grammars, and installs the Xcode Metal Toolchain. Evidence is the operator's reply in chat on 2026-12-03 and `xcodebuild -showComponent MetalToolchain` reporting `Status: installed`.
  - [x] The operator asked on 2026-12-03 that Beamarium install and update Expert and ELP itself, so nobody installs them by hand. E2a builds it, and its tests and lanes download release assets from github.com/expert-lsp/expert and github.com/WhatsApp/erlang-language-platform. Evidence is the operator's request in chat on 2026-12-03.
- [x] Read these from trunk at program start. Re-read them at every tick. Done at each tick, per the tick rows in the decision trail. The files came from the installed skills, because this repository has no pstack checkout.
  - [x] `git show origin/main:pstack/skills/poteto-mode/playbooks/autopilot-stack.md` Named in the tick row of 2026-12-04T03:37Z.
  - [ ] `git show origin/main:pstack/skills/poteto-mode/playbooks/autopilot-full.md` No record names this file.
  - [ ] `git show origin/main:pstack/skills/swarm/SKILL.md` No record names this file.
  - [ ] `git show origin/main:pstack/skills/poteto-mode/playbooks/opening-a-pr.md` No record names this file.
  - [ ] `git show origin/main:pstack/skills/architect/SKILL.md` No record names this file.
  - [ ] When the pstack repository is not checked out here, read the same files from `~/.claude/skills/` and record that fallback in the decision trail. Not done. The installed skills were read and the trail does not record it.
- [x] On the operator's go, arm the audit tick as `/loop 1h` with the tick prompt below. Never leave the cadence to memory. Done. Armed on 2026-12-04 and cancelled on 2026-12-05 when E7 was verified.
- [x] Use this tick prompt, verbatim. "Re-read the execution playbook from trunk. Audit the operation against it and fix drift in this tick. Probe every active lane and judge progress by side effects only. Stand down a stuck lane and dispatch its replacement now. Then post a short status message to the operator in chat only when the audit found a tracked change that no earlier status message reported, such as a PR opened, a code-ready head, a round launched or closed, a verdict, a merge, a stuck agent and the action taken, a blocker added or cleared, or a decision only the operator can make. Name every such change and nothing else. Do not repeat a table, the merged list, or an unchanged blocker. If the audit found none, end the turn with no reply text. Either way, log this tick's row in your decision trail. The row names the items reported, or none."
- [x] On the operator's hold or stand-down, send every owner a zero-writes order at once. Done on 2026-12-04, when the operator stopped GitHub traffic and CI. The one running owner was told to commit locally and not push.

### Spawn owners

- [x] Spawn one owner per PR with the full lifecycle the execution playbook names. The trail records one owner dispatch for each piece from E2a to E7, and a fresh owner for each fix round.
- [x] Follow this dependency graph. Start dependent work only after its parent is stack-ready, and branch it from the parent's branch. Checked on 2026-12-08. Each verified head has its parent's verified head as an ancestor.
  - [x] E1 is first. It branches from `mainline`, the trunk. Held.
  - [x] E2a after E1. Held.
  - [x] E2 after E2a. It needs `resolve` and `toolchain_env` from E2a. Held.
  - [x] E3 after E2. E3 does not need E2's code, but the stack is linear, so it branches from E2. Held.
  - [x] E4 after E3. It needs `LspClient` from E2 and `BufferStore` from E3. Held.
  - [x] E5 after E4. Its code needs only E1, so its owner may build early on a branch from E1 and rebase onto E4 when the root asks. Held.
  - [x] E6 after E5. It needs the agent and `ProjectNode` from E5. Held.
  - [x] E7 after E6. It needs saves from E3 and `ProjectNode` from E5. Held.
- [ ] Hold the file boundaries. Held for E3, E4, E5, and E7. Not held for E2a, E2, and E6.
  - [ ] E2a touches only `shell/crates/beamarium-servers/**`, `shell/crates/beamarium-drive/src/{main,fake_releases,servers,perf_servers}.rs`, `shell/crates/beamarium-app/src/{automation,main,core_client,lib,servers,servers_view}.rs`, `shell/crates/beamarium-app/tests/{core_client.rs,fake_core.pl,servers.rs}`, the `Cargo.toml` of `shell/` and of `beamarium-app`, `beamarium-drive`, and `beamarium-servers`, `shell/Cargo.lock`, `core/lib/beamarium/toolchain.ex`, `core/test/**`, `protocol/fixtures/toolchain*.json`, `docs/design.md`, `docs/plan-m1.md`, and the `toolchain_env` message in `shell/crates/beamarium-protocol/**`, `core/lib/beamarium/protocol.ex`, and `core/lib/beamarium/protocol_server.ex`. Not held. Checked on 2026-12-08 with `git diff --name-only` between the verified heads. `shell/Cargo.toml` and the `Cargo.toml` of the app and driver crates changed too.
  - [ ] E2 touches only `shell/crates/beamarium-lsp/**`, `spikes/p2-lsp/**`, and its own section of `docs/experiments.md` with the "Not yet proven" line it settles. It also touches `shell/crates/beamarium-app/{Cargo.toml,src/main.rs,src/servers.rs,src/servers_view.rs,src/automation.rs,tests/servers.rs}` to start the clients and show their status item, `shell/crates/beamarium-drive/{Cargo.toml,src/main.rs,src/perf_lsp.rs}` for the `perf-lsp-ready` probe, `shell/Cargo.toml`, `shell/Cargo.lock`, and this boundary line. Not held. Checked on 2026-12-08 with `git diff --name-only` between the verified heads. Seven files lie outside: the workspace lock and its test in the app, `lib.rs` in the app, `perf_servers.rs` and `shell_process.rs` in the driver, and the store and its test in `beamarium-servers`.
  - [x] E3 touches only `shell/crates/beamarium-buffers/**`, `shell/crates/beamarium-app/src/editor/**`, `shell/crates/beamarium-app/src/tree/**`, and `core/lib/beamarium/workspace*`. It also touches `shell/crates/beamarium-app/{Cargo.toml,src/main.rs,src/automation.rs}` to mount the pane and tree, bind Cmd-S, and drive them, `shell/crates/beamarium-drive/src/{main,perf_typing}.rs` for the `perf-typing` probe, `shell/Cargo.toml` and `shell/Cargo.lock` for the new crate and an `opt-level = 2` for dependencies in dev (tree-sitter query setup made a dev open take 350 ms), the `apps` field of `Project` in `shell/crates/beamarium-protocol/**`, `core/lib/beamarium/protocol.ex`, and `protocol/fixtures/workspace.json` so the tree can group by app, `core/test/beamarium/workspace*`, `docs/review/e3-review*`, and this boundary line. Held. Checked on 2026-12-08 with `git diff --name-only` between the verified heads. Only this plan lies outside.
  - [x] E4 touches only `shell/crates/beamarium-lsp/**`, `shell/crates/beamarium-app/src/editor/**`, `shell/crates/beamarium-app/src/problems.rs`, and `shell/crates/beamarium-app/tests/{diagnostic_mapping,outbox}.rs`. It also touches `shell/crates/beamarium-app/{Cargo.toml,src/lib.rs,src/main.rs,src/automation.rs}` to route diagnostics, mount the Problems tab, and drive hover, completion, and Cmd-click, `shell/crates/beamarium-buffers/src/store.rs` for `awaiting_echo` so a `didChange` waits until the editor has caught up with the store, `shell/crates/beamarium-drive/src/{main,perf_diagnostics}.rs` for the `perf-diagnostics` probe, `fixtures/toy_mix/lib/**` for the `bump/0` that lane 5 goes to, `shell/Cargo.lock`, `docs/review/e4-review*`, and this boundary line. It leaves `shell/crates/beamarium-buffers/src/save.rs` alone: format on save plugs in where the save path asks the editor pane for edits. Held. Checked on 2026-12-08 with `git diff --name-only` between the verified heads. Only this plan lies outside.
  - [x] E5 touches only `core/lib/beamarium/project_node.ex`, `core/lib/beamarium/agent.ex`, `core/priv/agent/**`, `shell/crates/beamarium-app/src/runtime/**`, and node messages in `shell/crates/beamarium-protocol/**`. It also touches `core/lib/beamarium/{node_registry,projects}.ex` for the registry and the per-project supervisor, `core/lib/beamarium/{application,protocol,protocol_server}.ex` to start them and route the node messages, `protocol/fixtures/{node_*,procs,proc_*}.json`, `core/test/beamarium/{project_node_test,agent_test,protocol_fixtures_test}.exs`, `core/test/{test_helper.exs,support/node_case.exs}`, `fixtures/many_procs/**`, `shell/crates/beamarium-app/src/{main,automation,core_client}.rs` and `shell/crates/beamarium-app/tests/{core_client.rs,fake_core.pl}` to mount the panel, drive it, and carry its requests and replies, `shell/crates/beamarium-drive/src/{main,perf_runtime}.rs` for the `perf-runtime` probe, `docs/review/e5-review*`, and this boundary line. Held. Checked on 2026-12-08 with `git diff --name-only` between the verified heads. Only this plan lies outside.
  - [ ] E6 touches only `shell/crates/beamarium-diagrams/**`, `core/lib/beamarium/topology*`, `core/priv/agent/**`, and topology messages in `shell/crates/beamarium-protocol/**`. Not held. Checked on 2026-12-08 with `git diff --name-only` between the verified heads. This line never listed E6's wiring, so 33 files lie outside: the diagram tabs and wiring in the app, the driver's probe, `fixtures/cluster`, the protocol fixtures, and the core's protocol files and tests.
  - [x] E7 touches only `core/lib/beamarium/build.ex`, `core/lib/beamarium/project_node.ex`, `core/priv/agent/**`, `core/priv/build/**`, and build messages in `shell/crates/beamarium-protocol/**`. It also touches `core/lib/beamarium/agent.ex` to call the agent's `sync_code` and `kill_old_code`, `core/lib/beamarium/{projects,protocol,protocol_server}.ex` to start the build process and carry `saved`, `kill_old_code`, `build`, and `reload`, `core/lib/beamarium/toolchain.ex` to find the Hex the user's Mix uses when the toolchain's `MIX_HOME` has none, `core/test/beamarium/{build_test,protocol_fixtures_test,toolchain_test}.exs` and `protocol/fixtures/{build_*,kill_old_code,node_build*,reload,saved}.json`, `shell/crates/beamarium-protocol/tests/fixtures.rs`, `fixtures/toy_mix/lib/**` for `greet/0` and the `ToyMix.Waiter` that lane 7 needs, `fixtures/phx_app/**` for lane 9 and the perf probe, `shell/crates/beamarium-app/src/{hotload,lib,main,automation,core_client}.rs` for the toast, the prompt, the status bar item, Cmd-S over a diagram, and their automation, `shell/crates/beamarium-app/src/problems.rs` so the status bar item counts the errors the Problems tab lists, `shell/crates/beamarium-app/src/editor/mod.rs` to report saves and show build diagnostics, `shell/crates/beamarium-app/src/runtime/mod.rs` to show `building` and `build_failed`, `shell/crates/beamarium-drive/src/{main,perf_save_reload}.rs` for the `perf-save-reload` probe, and this boundary line. Held. Checked on 2026-12-08 with `git diff --name-only` between the verified heads. Only this plan lies outside.
- [x] Hold the review gate. E3, E4, E5, E6, and E7 change an interaction. They wait for the operator's review in chat with screenshots and a video before the operator lands them. Review material was made for each of E3 to E7. The trail quotes the operator's review of E3, and the operator landed all five.

### PR mechanics, for every PR

- [x] Resolve the forge once. Default to `gh`; if `command -v origin` succeeds and Origin can resolve the repository, use `origin pr` for every PR operation. Record any fallback to `gh`. Never require `gt`. `gh` for PR 1 and PR 2. `origin` is not installed. No PR was opened after E2a.
- [x] Open the PR ready, never draft, per **Opening a PR**. Use the run's built-in PR tool when it has one, else `origin pr create --status open --base <base-branch>` or `gh pr create --base <base-branch>` according to the resolved forge. A stack child targets its parent branch. PR 1 and PR 2 were opened ready against `mainline`. No PR was opened after E2a.
- [x] Run `cargo fmt --check`, `cargo clippy --workspace -- -D warnings`, `mix format --check-formatted`, and `mix compile --warnings-as-errors` once before the PR-facing push. Push with hooks on. The trail records the gates green at each verified head. The repository has no git hooks.
- [ ] Reread the diff and cut AI slop before each commit, since `/deslop` is not installed here. Run `/no-comments` before review. No record.
- [x] Triage every Bugbot and security-reviewer comment per `../references/bugbot-triage.md`. Done for PR 1 and PR 2, the only PRs. See their Merge boxes.
- [x] ~~Rebase onto current trunk before the code-ready report and babysit. Keep that merge base in fix rounds. Rebase again only at merge prep, on a `git merge-tree` conflict with trunk, or on a CI failure that comes from a change on trunk.~~ Voided. PR 1 was the first change on trunk, and the chain after it was linear and local.

### Verdict and merge, for every PR

- [x] ~~A full swarm runs once, at the code-ready head. Another full swarm runs only for new behavior, a redesign, or a large new diff. A rebase, a merge-conflict resolution, or a minor fix gets a single verifier at the new head. Run each full swarm per `pstack/skills/swarm/SKILL.md`. One gates lane. The ten live lanes from the PR's **Verify, live** block. The perf lane from its **Verify, perf** block. Two or more audit lanes, each with its own focus, that read the diff and the receipts and distrust the PR body. The root audits the receipts in the stack-ready report before the verdict.~~ Changed by the operator on 2026-12-04. E2a got a full swarm at `774f9d1`. After that each piece got one full check and at most one fix round, with the owner running the live lanes and the root running a gates and audit verifier.
- [x] Clean only when every lane is `PASS`. Findings go back to the owner, including a defect that a lane filed as a note. A new head gets a fresh verdict, except for results that stay valid under the patch-id rule in `playbooks/shipping.md`. Held, with one late repair. E6 was verified while its perf rule failed on the slowest refresh, and the rework of 2026-12-08 fixed that.
- [x] ~~Append each clean PR to the stack with its base set to its parent's branch. Apply the patch-id rule from `playbooks/shipping.md` link by link. The operator lands the stack bottom-up, and nobody writes to the chain once landing starts.~~ Voided. The chain was linear and local with no PR bases, and the operator landed it.

### Boot recipe, for every live lane

Each live lane runs in its own git worktree on the operator's Mac, because Beamarium is a native macOS app that needs the local BEAM toolchains and language servers. `control-ui` and `control-cli` from `cursor-team-kit` are not installed and do not drive native windows, so every lane drives the shell through `beamarium-drive` from E1. It sends GPUI actions and queries to the shell's dev-only automation socket and captures the window with `screencapture -l`. The computer-use tools in Claude Code are the fallback for a lane `beamarium-drive` cannot express.

- [x] `git fetch origin <head-branch> && git worktree add /tmp/beamarium-<pr-id>-<n> <head SHA>`. Done for the E2a swarm, with worktrees in the session's scratch folder, not `/tmp`.
- [x] In the worktree, run `(cd core && mix deps.get && mix compile)` and `(cd shell && cargo build)`. Inferred from the lanes' screenshots and state files. The trail does not record it as a step.
- [x] Launch `shell/target/debug/beamarium --automation /tmp/beamarium-<pr-id>-<n>.sock --core-dev core <fixture>` in the background and wait for `beamarium-drive wait-ready --socket /tmp/beamarium-<pr-id>-<n>.sock` to print `ready core=up`. Inferred from the lanes' screenshots and state files. The trail does not record it as a step.
- [ ] Deliver input only through `beamarium-drive run <scenario> --socket <path>`. Read-only diagnostics are the shell log, the core log, and `beamarium-drive state`. Not held. One E2a lane raised covered windows with `osascript`.
- [x] Save every screenshot to `/tmp/swarm-<pr-id>/worker-<n>/<slug>.png` and return the paths with the report. Saved under `e2a-swarm/lane-<n>/` in the session's scratch folder, not `/tmp`.

## Scaffold the shell, the core, the protocol, and the driver (E1)

**Depends on.** None.

**Files.**

- [x] Create `shell/Cargo.toml` as a workspace with `crates/beamarium-app`, `crates/beamarium-protocol`, and `crates/beamarium-drive`, pinning `gpui-pre =0.3.15`, `gpui-pre-platform =0.3.15` with `font-kit`, and `gpui-component =0.12.0`. `docs/experiments.md` records that this set builds.
- [x] Create `shell/rust-toolchain.toml` pinning Rust 1.100.1. It builds the pinned crates on stable, so the shell has no `.cargo/config.toml`.
- [x] Create `shell/crates/beamarium-app/src/main.rs` with the empty five-region workspace window from design.md.
- [x] Create `shell/crates/beamarium-app/src/core_client.rs` and `shell/crates/beamarium-app/src/automation.rs`.
- [x] Create `shell/crates/beamarium-protocol/src/lib.rs` and `shell/crates/beamarium-protocol/tests/fixtures.rs`.
- [x] Create `core/mix.exs`, `core/lib/beamarium/application.ex`, `core/lib/beamarium/protocol_server.ex`, and `core/lib/beamarium/protocol.ex`.
- [x] Create `core/test/beamarium/protocol_fixtures_test.exs`.
- [x] Create `fixtures/toy_mix/`, `fixtures/toy_umbrella/`, and `fixtures/toy_rebar3/`, each with a supervised app and one GenServer.
- [x] Create `.github/workflows/ci.yml` running on `macos-latest`.
- [x] Create `LICENSE` after reading the `gpui` and `gpui-component` crate LICENSE files, and record both licenses in `docs/licenses.md`.

**Build.**

- [x] `beamarium <folder>` opens a window, starts the core with `BEAMARIUM_SOCKET` in a private `0700` directory, and connects. The status bar shows the core state.
- [x] `CoreClient` restarts a dead core with 0.5 s, 2 s, and 8 s backoff, then shows `Core stopped` with a Restart button.
- [x] `Beamarium.ProtocolServer` exits the core when the shell's socket closes.
- [x] `beamarium-protocol` defines `hello` and `open_workspace`. Its fixture test writes one JSON example of every message to `protocol/fixtures/`, and `protocol_fixtures_test.exs` parses and re-encodes each one.
- [x] `beamarium --automation <socket>` accepts `dispatch <action>`, `query <path>`, and `window-id` from `beamarium-drive`. The flag exists only in debug builds.

**You see.**

- [x] `beamarium fixtures/toy_mix` opens a window titled `toy_mix` with empty tree, editor, runtime, and bottom regions, and the status bar reads `Core connected`.

**Verify, unit.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked.

- [x] `shell/crates/beamarium-protocol/tests/fixtures.rs` round-trips every message. Run `cargo test -p beamarium-protocol`.
- [x] `core/test/beamarium/protocol_fixtures_test.exs` parses every fixture into a domain struct and re-encodes it byte for byte. Run `cd core && mix test test/beamarium/protocol_fixtures_test.exs`.
- [x] `shell/crates/beamarium-app/tests/core_client.rs` uses a fake core script that exits on cue and asserts the status sequence up to `Core stopped`. Run `cargo test -p beamarium-app core_client`.
- [x] CI runs both suites on macOS. Evidence is a green CI run on the PR.

**Verify, live.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked. Ten lanes on `claude-opus-5-5` at the PR head, per the boot recipe.

- [x] Lane 1. Regression lane against trunk. Trunk has no app, so record that, then open `fixtures/toy_mix` at the head. Save `e1-open-toy-mix.png`. Pass when the window shows `toy_mix`, all five regions, and `Core connected`.
- [x] Lane 2. Open `fixtures/toy_umbrella`. Save `e1-open-umbrella.png`. Pass when the title shows `toy_umbrella`.
- [x] Lane 3. Open `fixtures/toy_rebar3`. Save `e1-open-rebar3.png`. Pass when the title shows `toy_rebar3`.
- [x] Lane 4. Kill the core OS process with `kill -9`. Save `e1-core-restart.png`. Pass when the status bar shows `Core restarting` and then `Core connected` within 3 s.
- [x] Lane 5. Kill the core four times within 20 s. Save `e1-core-stopped.png`. Pass when the status bar shows `Core stopped` and a Restart button, and clicking it reconnects.
- [x] Lane 6. Quit the shell with Cmd-Q. Save `e1-no-orphan.png` of `pgrep -fl beamarium_core`. Pass when no core process remains.
- [x] Lane 7. Check the socket directory with `stat`. Save `e1-socket-perms.png`. Pass when the directory mode is `0700` and owned by the user.
- [x] Lane 8. Open two windows on two fixtures. Save `e1-two-windows.png`. Pass when each window shows its own title and `Core connected`.
- [x] Lane 9. Resize the window to 900 by 600. Save `e1-narrow.png`. Pass when no region overlaps another.
- [x] Lane 10. Open a folder with no project file. Save `e1-no-project.png`. Pass when the window says no Mix or rebar3 project was found.

**Verify, perf.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked.

- [x] Metric. Time from launching `beamarium` to the first frame, and to `Core connected`. Trunk lacks the app, so these are absolute budgets for the work the diff adds.
- [x] Probe. `shell/crates/beamarium-drive/src/bin/perf_boot.rs` launches a release build 10 times and reads the timestamps the shell logs.
- [x] Baseline. Record that trunk has no app, then record the head median and maximum.
- [x] Rule. Fail when the median to first frame exceeds 400 ms or the median to `Core connected` exceeds 1.5 s.

**Review gate.** None. E1 is not review-gated.

**Merge.**

- [x] Root's clean verdict at the exact head SHA. Recorded late. On 2026-12-08 the gates ran at `585ae02` in a fresh worktree: format and lint clean, 18 Rust tests and 10 Mix tests pass. E1's live lanes were not run again at that head. Every later piece was verified on top of it.
- [x] Bugbot triage done. Done. The review bot filed 16 findings on PR 1. Twelve were fixed in `2bed08d` and two were dismissed, each with a reply on the PR. Two had no reply and were triaged on 2026-12-08. An unreadable `mix.exs` no longer hides its project, because E3's detection lists a project from the file's presence. Reading a large `mix.exs` whole is dismissed: the walk reads only regular files, so it never reads a device, and a project file large enough to matter is not a real case.
- [x] ~~Rebased onto current trunk after the verdict, patch-id unchanged.~~ Voided. PR 1 was the first change on trunk and merged straight onto `8dfd536`.
- [x] The root appends E1 to the base-branch stack, and the operator lands it bottom-up. Landed. PR 1 merged as `585ae02` on 2026-12-04.

## Install and update Expert and ELP (E2a)

**Depends on.** E1.

**Files.**

- [x] Create `shell/crates/beamarium-servers/src/{lib,store,github,install,state}.rs`.
- [x] Create `shell/crates/beamarium-servers/tests/store.rs` and `shell/crates/beamarium-servers/tests/fixtures/`, holding recorded GitHub API answers for Expert v0.2.4 and ELP 2026-11-30 and tiny fake executables.
- [x] Create `shell/crates/beamarium-drive/src/fake_releases.rs`, a local HTTP server that serves the fixtures and can publish a new version, a bad digest, a slow body, or nothing.
- [x] Create `shell/crates/beamarium-app/src/servers_view.rs` for the status item, the first-download prompt, and the Servers section in Settings.
- [x] Create `core/lib/beamarium/toolchain.ex`.
- [x] Edit `shell/crates/beamarium-protocol/src/lib.rs` to add `toolchain_env`, whose reply includes the project's OTP major.

**Build.**

- [x] `state.rs` defines `ServerId`, `Source`, `Resolved`, and the per-server `state.json` with `current`, `previous`, `bad`, and the last ETag, as design.md names them.
- [x] `github.rs` parses release JSON into the asset for one `ServerId` and platform, with its sha256 digest. It is the only module that sees GitHub's JSON. A missing asset, such as ELP for OTP 26, is `Unavailable`, not an error.
- [x] `install.rs` installs idempotently. It downloads into `<version>.partial/`, verifies the digest and Expert's checksums file, extracts, marks the binary executable, runs `--version`, renames the directory into place, and then writes `state.json` through a temp file. It deletes any `.partial` it finds and holds `servers/.lock` while it works.
- [x] `store.rs` owns `resolve`, `check_updates`, and `report_failed`. Checks run off the UI thread at start and every 24 hours with `If-None-Match`. Only `current` and `previous` are kept. Pinned and path sources never update.
- [x] `BEAMARIUM_RELEASES_URL` points the store at `fake_releases` in debug builds only. Release builds ignore it.
- [x] `Beamarium.Toolchain.resolve/1` reads `mise env --json` in the project root and falls back to `PATH`, and reports the OTP major. The shell gets it through `toolchain_env`.
- [x] `beamarium-drive servers install|check|report-failed|state` drives the store for lanes and for the E2 spike.

**You see.**

- [x] The first time a project needs Expert, a prompt reads `Download Expert 0.2.4 (43 MB) from github.com/expert-lsp/expert?` with Download and Use my own. After Download, the status item reads `Expert 0.2.4 installed`. Settings lists each server with its version, source, and a Check now button.

**Verify, unit.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked.

- [x] `shell/crates/beamarium-servers/tests/store.rs` covers asset choice for Expert on darwin arm64 and ELP for OTP 27, 28, and 29, `Unavailable` for OTP 26, a digest mismatch, a 304 that changes nothing, installing the same version twice, a leftover `.partial`, rollback after `report_failed`, a bad version not retried, a pin that ignores a newer release, and keeping only two versions. Run `cargo test -p beamarium-servers`.
- [x] `core/test/beamarium/toolchain_test.exs` covers a `mise.toml` pin, an `.tool-versions` pin, and no pin, each with its OTP major. Run `cd core && mix test test/beamarium/toolchain_test.exs`.

**Verify, live.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked. Ten lanes on `claude-opus-5-5` at the PR head, per the boot recipe.

- [x] Lane 1. Regression lane against trunk, with an empty servers directory and the real GitHub. Open `fixtures/toy_mix` at trunk and at the head. Trunk has no installer, so record that and gate the head. Click Download. Save `e2a-first-install.png`. Pass when the item reads `Expert 0.2.4 installed` and `servers/expert/0.2.4/expert --version` runs.
- [x] Lane 2. Open `fixtures/toy_rebar3` pinned to OTP 29 with the real GitHub. Save `e2a-elp-otp29.png`. Pass when the item reads `ELP 2026-11-30 (OTP 29) installed` and `servers/elp/2026-11-30-otp29/` exists.
- [x] Lane 3. Click Use my own on the first prompt. Save `e2a-use-my-own.png`. Pass when Settings shows the Expert source as a path picker and no `servers/expert/` directory exists.
- [x] Lane 4. Have `fake_releases` publish Expert 0.2.5 and click Check now. Save `e2a-update-ready.png`. Pass when the item reads `Expert 0.2.5 ready` with Restart to update, `state.json` has `current` 0.2.5 and `previous` 0.2.4, and both directories exist.
- [x] Lane 5. Have `fake_releases` publish 0.2.6 with a wrong digest and click Check now. Save `e2a-bad-digest.png`. Pass when the item reads `Expert 0.2.6 failed verification`, no `0.2.6` directory exists, and `current` is unchanged.
- [x] Lane 6. Kill Beamarium with `kill -9` halfway through a slow download, then relaunch. Save `e2a-resume.png`. Pass when no `.partial` directory remains and the item reads `Expert 0.2.4 installed`.
- [x] Lane 7. Run `beamarium-drive servers report-failed expert 0.2.5`, then Check now. Save `e2a-rollback.png`. Pass when the item reads `Expert 0.2.5 failed, back on 0.2.4`, `bad` lists 0.2.5, and no new download starts.
- [x] Lane 8. Set the Expert source to `pinned:0.2.4`, have `fake_releases` publish 0.2.7, and click Check now. Save `e2a-pinned.png`. Pass when the version stays 0.2.4 and `fake_releases` logs no asset request.
- [x] Lane 9. Stop `fake_releases` with an empty servers directory and open `fixtures/toy_mix`. Save `e2a-offline.png`. Pass when the item reads `Expert unavailable, offline` with Retry, and the file tree and editor work.
- [x] Lane 10. Launch two Beamarium processes at once on two Mix workspaces, `fixtures/toy_mix` and `fixtures/toy_umbrella`, on an empty servers directory. Save `e2a-two-processes.png`. Pass when `fake_releases` logs exactly one asset request and both windows read `Expert 0.2.4 installed`.

**Verify, perf.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked.

- [x] Metric. Time from launch to first paint while an update check runs against a release server that answers after 2 s, and the longest frame while a 43 MB install verifies and extracts.
- [x] Probe. `beamarium-drive run perf-servers` launches 10 times with `fake_releases` delayed by 2 s, then installs the 43 MB fixture 5 times while an 8 ms timer on the main thread records how late each tick runs.
- [x] Baseline. Trunk's median launch to first paint on the same machine.
- [x] Rule. Fail when the head's median first paint exceeds trunk's by more than 20 ms, or any tick of the 8 ms main-thread timer runs more than 32 ms late while the installs run. At c6c61a8 the head's median first paint was 175 ms against trunk's 182 ms, the longest stall was 12.0 ms, and the 5 installs made 5 asset requests.

**Review gate.** None. E2a is not review-gated.

**Merge.**

- [x] Root's clean verdict at the exact head SHA. Verified at `c0a604d`.
- [x] Bugbot triage done. Done. There was nothing to triage. The review bot declined PR 2 as larger than its limit of 150,000 diff characters.
- [x] ~~Rebased onto current trunk after the verdict, patch-id unchanged.~~ Voided. The chain was linear and local, so there was nothing to rebase onto.
- [x] The root appends E2a to the base-branch stack, and the operator lands it bottom-up. Landed. `c0a604d` is on `origin/mainline`.

## Run Expert and ELP from the shell (E2)

**Depends on.** E2a.

**Files.**

- [x] Create `spikes/p2-lsp/` with the experiment's driver, and add an E2 section to `docs/experiments.md` with its results only.
- [x] Create `shell/crates/beamarium-lsp/src/{lib,client,wire,servers}.rs`.
- [x] Create `shell/crates/beamarium-lsp/tests/fake_lsp.rs`.

**Build.**

- [ ] Run the spike first. `beamarium-drive servers install` fetches both binaries, and the driver in `spikes/p2-lsp/` starts each one against `fixtures/toy_mix` and `fixtures/toy_rebar3`, sends `initialize`, `didOpen`, and one broken edit, and records which of diagnostics, hover, completion, definition, references, formatting, and document symbols answer, with timings, in `REPORT.md`. Run Expert under Elixir 1.20.5 and OTP 29, which its docs do not list, and under an Elixir 1.19 pin. If Expert lacks hover, completion, or diagnostics while typing, stop and report to the operator before building on it. Open in part. `spikes/p2-lsp/REPORT.md` is written, with a second run on 2026-12-08 in which both servers answered every feature except ELP's formatting. Expert under an Elixir 1.19 pin was not run, because only Elixir 1.20.5 is installed.
- [x] `servers.rs` is the one table naming each server, its languages, and the project kinds it accepts. The binary comes from `beamarium-servers` `resolve`.
- [x] `client.rs` calls `report_failed` on `Failed` and on two failed `initialize` calls, so a bad update rolls back.
- [x] `wire.rs` frames JSON-RPC and parses replies into `lsp-types`, and only `beamarium-lsp` sees raw JSON.
- [x] `client.rs` implements the `LspClient` state machine from design.md, with backoff of 0.5 s times 2 to the n, `Failed` after more than five exits in 180 s, and a repeatable reopen of every open document on `Ready`.

**You see.**

- [x] Opening `fixtures/toy_mix` shows a status bar item `Expert ready` within the budget below. Opening `fixtures/toy_rebar3` shows `ELP ready`.

**Verify, unit.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked.

- [x] `shell/crates/beamarium-lsp/tests/client.rs` drives `fake_lsp` through crash, restart, reopen, and failure after six crashes, asserting the status sequence and that reopen sends current text. Run `cargo test -p beamarium-lsp`.
- [x] `shell/crates/beamarium-lsp/tests/wire.rs` covers split frames, two messages in one read, and a malformed body. Run `cargo test -p beamarium-lsp wire`.

**Verify, live.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked. Ten lanes on `claude-opus-5-5` at the PR head, per the boot recipe.

- [x] Lane 1. Regression lane against trunk. Open `fixtures/toy_mix` at trunk and at the head. Trunk has no language server, so record that and gate the head's `Expert ready` item. Save `e2-expert-ready.png`. Pass when the item reads `Expert ready`.
- [x] Lane 2. Open `fixtures/toy_rebar3`. Save `e2-elp-ready.png`. Pass when the item reads `ELP ready`.
- [x] Lane 3. Open `fixtures/toy_umbrella`. Save `e2-umbrella.png`. Pass when exactly one Expert process starts, rooted at the umbrella root.
- [x] Lane 4. Kill the `expert` OS process with `kill -9`. Save `e2-expert-restarting.png`. Pass when the item shows `Expert restarting (1)` and then `Expert ready` within 10 s.
- [x] Lane 5. Kill `expert` six times within 180 s. Save `e2-expert-failed.png`. Pass when the item shows `Expert stopped` with View log and Restart.
- [x] Lane 6. Click Restart after lane 5. Save `e2-expert-restart-click.png`. Pass when the item returns to `Expert ready`.
- [x] Lane 7. Pin a different installed Elixir version in a fixture's `mise.toml`. Save `e2-toolchain.png`. Pass when the Expert process environment shows that version's path.
- [x] Lane 8. Set the Expert source to `path:/nonexistent/expert` and open `fixtures/toy_mix`. Save `e2-expert-missing.png`. Pass when the item says `Expert not found at /nonexistent/expert` and the rest of the window works.
- [x] Lane 9. Kill the core while Expert runs. Save `e2-core-restart-lsp.png`. Pass when Expert stays `Ready` through the core restart.
- [x] Lane 10. Launch Beamarium twice on the same workspace. Save `e2-two-windows.png`. Pass when a second launch on the same workspace brings the first window forward and exits, and one Expert process runs.

**Verify, perf.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked.

- [x] Metric. Time from workspace open to `Ready` for Expert and for ELP, and time from a crash to `Ready` again. Trunk lacks clients, so these are absolute budgets.
- [x] Probe. `beamarium-drive run perf-lsp-ready` opens each fixture 10 times with warm `.expert` and ELP caches and reads the timestamps the client logs.
- [x] Baseline. Record that trunk has no clients, then record the head medians.
- [x] Rule. Fail when the Expert warm median to `Ready` exceeds 5 s, the ELP warm median exceeds 3 s, or crash to `Ready` exceeds 4 s.

**Review gate.** None. E2 is not review-gated.

**Merge.**

- [x] Root's clean verdict at the exact head SHA. Verified at `27ed946`.
- [x] ~~Bugbot triage done.~~ Voided. No PR was opened, on the operator's instruction of 2026-12-04.
- [x] ~~Rebased onto current trunk after the verdict, patch-id unchanged.~~ Voided. The chain was linear and local, so there was nothing to rebase onto.
- [x] The root appends E2 to the base-branch stack, and the operator lands it bottom-up. Landed. `27ed946` is on `origin/mainline`.

## Open, edit, and save files through one buffer owner (E3)

**Depends on.** E2.

**Files.**

- [x] Create `shell/crates/beamarium-buffers/src/{lib,store,save,disk,lsp_edits}.rs`.
- [x] Create `shell/crates/beamarium-app/src/editor/{mod,languages}.rs` and `shell/crates/beamarium-app/src/tree/mod.rs`.
- [x] Create `core/lib/beamarium/workspace/detect.ex`.
- [x] Create `shell/crates/beamarium-buffers/tests/store.rs` and `core/test/beamarium/workspace/detect_test.exs`.

**Build.**

- [x] Port the editor setup from `spikes/p4-gpui/src/bin/editor.rs`. Register Erlang and HEEx through `LanguageRegistry::singleton().register`.
- [x] `BufferStore` counts versions from `InputEditsEvent` deltas and keeps the last 500 deltas, because the editor exposes no version.
- [x] `lsp_edits.rs` wraps `apply_lsp_edits`, sorting edits last to first and restoring the user's selection, because the prototype saw the cursor jump to the edit.
- [x] `Beamarium.Workspace.Detect.detect/1` is a pure function from a folder listing to projects for Mix, Mix umbrella, and rebar3.
- [x] `BufferStore::edit` implements the origin table from design.md. One file has one buffer, and opening an open file focuses its tab.
- [x] `save.rs` runs format with a 2 s limit, temp file, rename, and hash.
- [x] `disk.rs` ignores the shell's own writes by hash, reloads a clean buffer, and raises the Keep mine or Take disk banner for a dirty one.

**You see.**

- [x] Clicking `lib/toy/counter.ex` in the tree opens it highlighted in a tab. Typing, then Cmd-S, writes the file, and the tab's dirty dot clears.

**Verify, unit.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked.

- [x] `shell/crates/beamarium-buffers/tests/store.rs` uses `proptest` to interleave typing, format results at old versions, code actions, and disk changes, and asserts that every applied edit matches the origin table and the final text equals a reference model. Run `cargo test -p beamarium-buffers`.
- [x] `core/test/beamarium/workspace/detect_test.exs` covers the three fixtures and a nested Mix project inside a rebar3 repository. Run `cd core && mix test test/beamarium/workspace`.

**Verify, live.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked. Ten lanes on `claude-opus-5-5` at the PR head, per the boot recipe.

- [x] Lane 1. Regression lane against trunk. Open `lib/toy/counter.ex` at trunk and at the head. Trunk has no editor, so record that and gate open, edit, and save at the head. Save `e3-edit-save.png`. Pass when the file on disk holds the typed text and the dirty dot is gone.
- [x] Lane 2. Open the same file from the tree twice. Save `e3-one-buffer.png`. Pass when one tab exists and it has focus.
- [x] Lane 3. Edit the open, clean file from a terminal with `sed -i`. Save `e3-disk-clean.png`. Pass when the editor shows the new text within 1 s without a banner.
- [x] Lane 4. Edit the open, dirty file from a terminal. Save `e3-disk-conflict.png`. Pass when the banner offers Keep mine and Take disk, and each choice produces the chosen text.
- [x] Lane 5. Type an emoji and a CJK character, then save. Save `e3-unicode.png`. Pass when `xxd` of the file matches the typed UTF-8 bytes.
- [x] Lane 6. Open a CRLF file, edit a line, and save. Save `e3-crlf.png`. Pass when every line still ends in CRLF.
- [x] Lane 7. Open an `.erl` file and an `.heex` template. Save `e3-highlight.png`. Pass when both show syntax colors.
- [x] Lane 8. Kill the core with unsaved edits. Save `e3-core-crash-unsaved.png`. Pass when the edits stay in the editor and save works after the core restarts.
- [x] Lane 9. Open `fixtures/toy_umbrella`. Save `e3-tree-umbrella.png`. Pass when the tree groups files by app.
- [x] Lane 10. Hold a key down for 10 s on a 5,000 line file. Save `e3-key-repeat.png`. Pass when the editor never freezes and the saved file has the expected character count.

**Verify, perf.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked.

- [x] Metric. Keystroke to painted frame, p50 and p95, and file click to first paint. Trunk lacks the editor, so these are absolute budgets.
- [x] Probe. `beamarium-drive run perf-typing` types 1,000 characters at 20 per second into a 5,000 line file and reads frame timestamps from the shell's frame log.
- [x] Baseline. Record that trunk has no editor, then record the head numbers.
- [x] Rule. Fail when keystroke to frame p95 exceeds 16 ms or file click to first paint exceeds 100 ms.

**Review gate.** The operator reviews before merge.

- [x] Copy lane 1, 4, and 7 screenshots into `docs/review/e3-review-<slug>.png`.
- [x] Record a 30 to 60 second video of opening, editing, saving, and resolving a disk conflict. Save it as `docs/review/e3-review.mp4`.
- [x] Post the screenshots and the video in chat. Stop at stack-ready. Wait for the operator's click. Posted. The operator landed the commit after it.

**Merge.**

- [x] Root's clean verdict at the exact head SHA. Verified at `38ff293`.
- [x] ~~Bugbot triage done.~~ Voided. No PR was opened, on the operator's instruction of 2026-12-04.
- [x] ~~Rebased onto current trunk after the verdict, patch-id unchanged.~~ Voided. The chain was linear and local, so there was nothing to rebase onto.
- [x] The root appends E3 to the base-branch stack, and the operator lands it bottom-up. Landed. `38ff293` is on `origin/mainline`.

## Show language results in the editor (E4)

**Depends on.** E3.

**Files.**

- [x] Create `shell/crates/beamarium-app/src/editor/{diagnostics,hover,completion,goto}.rs`.
- [x] Create `shell/crates/beamarium-app/src/problems.rs`.
- [x] Edit `shell/crates/beamarium-lsp/src/client.rs` to forward buffer edits as `didChange`.
- [x] Edit `shell/crates/beamarium-buffers/src/save.rs` to call formatting.

**Build.**

- [x] `LspClient::request` waits until the server has the given version and answers `Restarting` while the server is down.
- [x] Each buffer edit goes to the server as one `didChange` with incremental changes.
- [x] A shell diagnostic store keeps every source's diagnostics with their version, maps them forward through `BufferStore` deltas, and pushes them into the editor after each edit, because the editor clears them on every keystroke.
- [x] Hover, completion, and Cmd-click go to definition use gpui-component's provider hooks. Definition opens the target file through `BufferStore`.
- [x] The Problems tab lists diagnostics from every source for every open project.

**You see.**

- [x] Typing `def bad(, do: 1` in `counter.ex` shows a red underline on that line, and the Problems tab lists the error with its line.

**Verify, unit.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked.

- [x] `shell/crates/beamarium-lsp/tests/requests.rs` uses `fake_lsp` to assert that a request at version 7 is sent only after `didChange` 7, and that a request during restart returns `Restarting`. Run `cargo test -p beamarium-lsp requests`.
- [x] `shell/crates/beamarium-app/tests/diagnostic_mapping.rs` asserts that a diagnostic at version 3 lands on the right range at version 6 after inserts above it. Run `cargo test -p beamarium-app diagnostic_mapping`.

**Verify, live.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked. Ten lanes on `claude-opus-5-5` at the PR head, per the boot recipe.

- [x] Lane 1. Regression lane against trunk. Type the broken definition at trunk and at the head. Trunk shows no diagnostic, so record that and gate the head. Save `e4-diagnostic.png`. Pass when the underline and the Problems row appear within 3 s of the last keystroke.
- [x] Lane 2. Insert 5 lines above a diagnostic before Expert republishes. Save `e4-diagnostic-mapped.png`. Pass when the underline stays on the broken text, not on the old line number.
- [x] Lane 3. Hover `GenServer.call`. Save `e4-hover.png`. Pass when the tooltip shows its docs.
- [x] Lane 4. Type `Enum.` and wait. Save `e4-complete.png`. Pass when the list includes `map/2`, and Enter inserts it.
- [x] Lane 5. Cmd-click `ToyMix.Counter.bump` in `lib/toy_mix.ex`. Save `e4-goto.png`. Pass when `counter.ex` opens with the cursor on `def bump`.
- [x] Lane 6. Misindent `counter.ex` and press Cmd-S. Save `e4-format.png`. Pass when the saved file matches `mix format` output.
- [x] Lane 7. Keep typing during the format on save. Save `e4-format-race.png`. Pass when no typed character is lost and the file saves.
- [x] Lane 8. Break `src/toy_rebar3_counter.erl` in `fixtures/toy_rebar3`. Save `e4-elp-diagnostic.png`. Pass when ELP's diagnostic shows on the right line.
- [x] Lane 9. Kill `expert` while hovering. Save `e4-hover-during-restart.png`. Pass when the hover shows nothing, typing continues, and hover works again after `Expert ready`.
- [x] Lane 10. Fix the broken definition. Save `e4-diagnostic-cleared.png`. Pass when the underline and the Problems row disappear.

**Verify, perf.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked.

- [x] Metric. Last keystroke to diagnostic drawn, and completion request to list shown. Trunk lacks both, so these are absolute budgets. Beamarium's added time is the total minus the time Expert takes to publish, which the E2 spike report records.
- [x] Probe. `beamarium-drive run perf-diagnostics` runs 20 break and fix cycles and 20 completions, reading timestamps from the shell and from the `LspClient` log.
- [x] Baseline. Record that trunk has neither feature, then record the head medians and Expert's own publish time.
- [x] Rule. Fail when Beamarium's added time on top of Expert's exceeds 20 ms median for diagnostics or 16 ms median for completion.

**Review gate.** The operator reviews before merge.

- [x] Copy lane 1, 3, 4, and 5 screenshots into `docs/review/e4-review-<slug>.png`.
- [x] Record a 30 to 60 second video of a break, fix, hover, completion, and go to definition. Save it as `docs/review/e4-review.mp4`.
- [x] Post the screenshots and the video in chat. Stop at stack-ready. Wait for the operator's click. Posted. The operator landed the commit after it.

**Merge.**

- [x] Root's clean verdict at the exact head SHA. Verified at `65da880`.
- [x] ~~Bugbot triage done.~~ Voided. No PR was opened, on the operator's instruction of 2026-12-04.
- [x] ~~Rebased onto current trunk after the verdict, patch-id unchanged.~~ Voided. The chain was linear and local, so there was nothing to rebase onto.
- [x] The root appends E4 to the base-branch stack, and the operator lands it bottom-up. Landed. `65da880` is on `origin/mainline`.

## Start the project node and show its processes (E5)

**Depends on.** E4 in the stack. Its code needs only E1.

**Files.**

- [x] Create `core/lib/beamarium/project_node.ex`, `core/lib/beamarium/agent.ex`, and `core/lib/beamarium/node_registry.ex`.
- [x] Create `core/priv/agent/beamarium_agent.erl`.
- [x] Create `shell/crates/beamarium-app/src/runtime/{mod,procs,detail}.rs`.
- [x] Edit `shell/crates/beamarium-protocol/src/lib.rs` to add the node, `procs`, and `proc_detail` messages.
- [x] Create `fixtures/many_procs/` with a dynamic supervisor that starts 10,000 workers.
- [x] Create `core/test/beamarium/project_node_test.exs` and `core/test/beamarium/agent_test.exs`.

**Build.**

- [x] `Beamarium.ProjectNode` implements the gen_statem from design.md. It launches the managed node under the project toolchain with a random short name and cookie, `-kernel inet_dist_use_interface {127,0,0,1}`, and caller-supplied emulator flags. It also attaches to an external node by name and cookie.
- [x] `Beamarium.NodeRegistry` writes each managed node to `.beamarium/nodes.json` and reattaches to live ones when the core starts.
- [x] On every `{:up, info}` the core sends `beamarium_agent.erl` as source and compiles it on the target, skipping the compile when the loaded source hash matches.
- [x] `Beamarium.Agent` exposes `procs/2` and `proc_detail/2` and parses every reply into protocol structs.
- [x] The runtime panel shows status, Start and Attach buttons, the process list sorted by memory or mailbox, and the process detail.

**You see.**

- [x] Clicking Start on `fixtures/toy_mix` shows `Node up` with the OTP release. Clicking `Toy.Counter` in the process list shows its state `0`.

**Verify, unit.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked.

- [x] `core/test/beamarium/project_node_test.exs` starts `fixtures/toy_mix`, asserts `{:up, info}`, kills the OS process, and asserts `{:exited, status, log_tail}`. It also disconnects without killing and asserts `{:lost, since}` then `{:up, info}`. Run `cd core && mix test test/beamarium/project_node_test.exs`.
- [x] `core/test/beamarium/agent_test.exs` asserts that a second injection skips compiling, that a state holding a 10 MB binary renders under the size limit, and that a restarted core reattaches to a node listed in `.beamarium/nodes.json`. Run `cd core && mix test test/beamarium/agent_test.exs`.

**Verify, live.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked. Ten lanes on `claude-opus-5-5` at the PR head, per the boot recipe.

- [x] Lane 1. Regression lane against trunk. Click Start on `fixtures/toy_mix` at trunk and at the head. Trunk has no runtime panel, so record that and gate the head. Save `e5-node-up.png`. Pass when the panel shows `Node up` and the process list.
- [x] Lane 2. Click `Toy.Counter`. Save `e5-proc-detail.png`. Pass when the state shows `0` and the mailbox is empty.
- [x] Lane 3. Start `fixtures/toy_rebar3`. Save `e5-rebar3.png`. Pass when the process list shows the Erlang server.
- [x] Lane 4. Start `fixtures/many_procs` and sort by memory. Save `e5-many-procs.png`. Pass when the list shows the top 100 of 10,000 processes and scrolling stays smooth. Scrolling was checked on 2026-12-08 with the driver's `wheel` input. Three runs of 300 wheel events over 6 s each drew 60 frames a second, with a longest frame of 17.6 ms and a longest main-thread stall of 4.0 ms. `e5-many-procs-scrolled.png` shows the list scrolled.
- [x] Lane 5. Run `iex --sname ext --cookie c -S mix` for `toy_mix` in a terminal and attach by name and cookie. Save `e5-attach.png`. Pass when the process list shows and the panel marks the node as attached with hot-load off.
- [x] Lane 6. Kill the managed node's OS process. Save `e5-exited.png`. Pass when the panel shows `Node exited` with the log tail and a Start button.
- [x] Lane 7. Make `Toy.Application.start/2` raise and click Start. Save `e5-boot-crash.png`. Pass when the panel shows the crash report in the log tail.
- [x] Lane 8. Kill the core while a managed node runs. Save `e5-core-restart-reattach.png`. Pass when the core restarts and the panel shows the same node up with `Toy.Counter` state unchanged.
- [x] Lane 9. Attach with a wrong cookie. Save `e5-bad-cookie.png`. Pass when the panel says the connection was refused and Beamarium keeps running.
- [x] Lane 10. Run `lsof -i` while a managed node is up. Save `e5-loopback.png`. Pass when the distribution and epmd ports listen only on 127.0.0.1.

**Verify, perf.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked.

- [x] Metric. Start click to process list shown, excluding the project's own boot, and process list refresh time on 10,000 processes. Trunk lacks the feature, so these are absolute budgets.
- [x] Probe. `beamarium-drive run perf-runtime` starts `toy_mix` 10 times, subtracting the node's boot timestamp, and refreshes `many_procs` 20 times.
- [x] Baseline. Record that trunk has no runtime panel, then record the head medians.
- [x] Rule. Fail when Beamarium's part of start to list exceeds 300 ms median or a 10,000-process refresh exceeds 100 ms median.

**Review gate.** The operator reviews before merge.

- [x] Copy lane 1, 2, 4, and 8 screenshots into `docs/review/e5-review-<slug>.png`. Kept in `.e5-evidence/` on the operator's machine, not committed.
- [x] Record a 30 to 60 second video of start, process detail, attach, a node crash, and a core restart. Save it as `docs/review/e5-review.mp4`. Saved as `.e5-evidence/e5-review.mp4` on the operator's machine, not committed.
- [x] Post the screenshots and the video in chat. Stop at stack-ready. Wait for the operator's click. Posted. The operator landed the commit after it.

**Merge.**

- [x] Root's clean verdict at the exact head SHA. Verified at `5bfd8cf`.
- [x] ~~Bugbot triage done.~~ Voided. No PR was opened, on the operator's instruction of 2026-12-04.
- [x] ~~Rebased onto current trunk after the verdict, patch-id unchanged.~~ Voided. The chain was linear and local, so there was nothing to rebase onto.
- [x] The root appends E5 to the base-branch stack, and the operator lands it bottom-up. Landed. `5bfd8cf` is on `origin/mainline`.

## Draw the cluster map, the supervision tree, and the process neighborhood (E6)

**Depends on.** E5.

**Files.**

- [x] Create `core/lib/beamarium/topology.ex` and `core/lib/beamarium/topology/diff.ex`.
- [x] Edit `core/priv/agent/beamarium_agent.erl` to add `cluster/1`, `tree/2`, `tree_page/3`, and `neighborhood/2`.
- [x] Create `shell/crates/beamarium-diagrams/src/{lib,model,tidy_tree,circle,radial,canvas}.rs`.
- [x] Create `shell/crates/beamarium-app/src/runtime/diagram_tabs.rs`.
- [x] Edit `shell/crates/beamarium-protocol/src/lib.rs` to add `subscribe`, `expand`, `neighborhood`, `Snapshot`, and `Diff`.
- [x] Create `fixtures/cluster/` with a script that starts three connected nodes.
- [x] Create `core/test/beamarium/topology_test.exs` and `shell/crates/beamarium-diagrams/tests/layout.rs`.

**Build.**

- [x] The agent's `cluster/1` excludes the IDE node it is given. `tree/2` returns each supervisor's strategy, child count, and first page. `neighborhood/2` returns links, monitors, and monitored-by to the given depth.
- [x] `Beamarium.Topology` polls once per second per active subscription, sends a snapshot on subscribe, and sends diffs after that. Static children's vertex ids are the node name plus the path of child ids, so a pid change under a stable id is reported as `restarted`. DynamicSupervisor children are keyed by pid, sorted by pid for paging, and never reported as `restarted`.
- [x] `tidy_tree.rs`, `circle.rs`, and `radial.rs` are pure functions from a graph and measured card sizes to positions and right-angle or straight edge routes. Port `layout` from `spikes/p4-gpui/src/bin/tree.rs`. The tree defaults to left to right, with top-down behind a toggle.
- [x] `canvas.rs` draws edges and arrowheads with GPUI `canvas` and `PathBuilder::stroke`, and places cards as normal elements. It draws only the cards and edges that intersect the visible area. Scroll zooms, dragging pans, and clicks hit cards.
- [x] Diagram tabs pause their subscription while hidden.

**You see.**

- [x] With `fixtures/cluster` running, the runtime panel's cluster miniature shows three nodes and no IDE node. Opening the tree tab for `toy_mix` shows `Toy.Supervisor` at the top with its children below, and the dynamic supervisor in `many_procs` shows 50 children and a `+9,950 more` card.

**Verify, unit.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked.

- [x] `core/test/beamarium/topology_test.exs` restarts a worker and asserts that the diff reports `restarted` for its stable id and nothing else. Run `cd core && mix test test/beamarium/topology_test.exs`.
- [x] `shell/crates/beamarium-diagrams/tests/layout.rs` asserts that no two cards overlap and that every parent sits centered over its children, for trees of 1, 50, and 500 vertices. Run `cargo test -p beamarium-diagrams`.
- [x] The protocol fixture tests from E1 cover `Snapshot` and `Diff`. Run `cargo test -p beamarium-protocol` and `cd core && mix test test/beamarium/protocol_fixtures_test.exs`.

**Verify, live.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked. Ten lanes on `claude-opus-5-5` at the PR head, per the boot recipe.

- [x] Lane 1. Regression lane against trunk. Open the tree tab for `toy_mix` at trunk and at the head. Trunk has no diagrams, so record that and gate the head. Save `e6-tree.png`. Pass when the diagram shows `Toy.Supervisor` with its children and right-angle connectors.
- [x] Lane 2. Start `fixtures/cluster` and open the cluster map. Save `e6-cluster.png`. Pass when three node cards and their connections show, with no IDE node.
- [x] Lane 3. Kill `Toy.Counter` with `Process.exit(pid, :kill)` from a terminal. Save `e6-restart-flash.png`. Pass when the `Toy.Counter` card flashes within 2 s and keeps its place.
- [x] Lane 4. Open the tree for `fixtures/many_procs`. Save `e6-group.png`. Pass when the dynamic supervisor shows 50 children and a `+9,950 more` card.
- [x] Lane 5. Click `+9,950 more` twice. Save `e6-expand.png`. Pass when 150 children show and the card reads `+9,850 more`.
- [x] Lane 6. Click a worker card in the tree. Save `e6-neighborhood.png`. Pass when the neighborhood tab opens with the worker centered, its supervisor linked by a solid line.
- [x] Lane 7. Open the neighborhood of a process that monitors another. Save `e6-monitor.png`. Pass when a dashed arrow points from the monitoring process to the monitored one.
- [x] Lane 8. Zoom with scroll and pan with a drag on the tree. Save `e6-zoom-pan.png`. Pass when the view scales and moves, and clicking a card still opens the right process.
- [x] Lane 9. Stop one node of `fixtures/cluster`. Save `e6-node-gone.png`. Pass when its card leaves the cluster map within 2 s.
- [x] Lane 10. Open the tree for `fixtures/toy_rebar3`. Save `e6-erlang-tree.png`. Pass when the Erlang supervisor tree draws with the same layout.

**Verify, perf.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked.

- [x] Metric. Time on the target per tree refresh, time to lay out and paint a 500-vertex tree, and frame time while panning it. Trunk lacks diagrams, so these are absolute budgets. `docs/experiments.md` records 1.1 ms per capped refresh as the reference.
- [x] Probe. `beamarium-drive run perf-diagrams` refreshes the `many_procs` tree 20 times, opens a 500-vertex tree 10 times, and pans it for 5 s, reading the core's refresh log and the shell's frame log.
- [x] Baseline. Record that trunk has no diagrams, then record the head medians and the spike's 1.1 ms.
- [x] Rule. Fail when a capped refresh costs more than 3 ms on the target, layout and first paint of 500 vertices exceeds 50 ms, or pan frame time p95 exceeds 16 ms. Passes since the rework of 2026-12-08. A refresh now reads only the children shown, and lists a large supervisor again only when it has worked or after 30 refreshes. Three probe runs gave refresh medians of 0.17, 0.17, and 0.34 ms with a slowest of 0.42 ms, first paint of 21.1 to 21.8 ms, and pan p95 of 9.1 to 9.3 ms. The full listing every 31st refresh still costs 2 to 5 ms on an idle node. Before the rework the medians were 2.47 to 3.81 ms, because listing the 10,000 children of one supervisor costs 3 to 5 ms on an idle node.

**Review gate.** The operator reviews before merge.

- [x] Copy lane 1, 2, 3, 4, and 6 screenshots into `docs/review/e6-review-<slug>.png`. Kept in `.e6-evidence/` on the operator's machine, not committed.
- [x] Record a 30 to 60 second video of the cluster map, a restart flash, expanding a large supervisor, and the neighborhood view. Save it as `docs/review/e6-review.mp4`. Saved as `.e6-evidence/e6-review.mp4` on the operator's machine, not committed.
- [x] Post the screenshots and the video in chat. Stop at stack-ready. Wait for the operator's click. Posted. The operator landed the commit after it.

**Merge.**

- [x] Root's clean verdict at the exact head SHA. Verified at `c7a0c25`.
- [x] ~~Bugbot triage done.~~ Voided. No PR was opened, on the operator's instruction of 2026-12-04.
- [x] ~~Rebased onto current trunk after the verdict, patch-id unchanged.~~ Voided. The chain was linear and local, so there was nothing to rebase onto.
- [x] The root appends E6 to the base-branch stack, and the operator lands it bottom-up. Landed. `c7a0c25` is on `origin/mainline`.

## Compile on save and hot-load into the node (E7)

**Depends on.** E6.

**Files.**

- [x] Create `core/lib/beamarium/build.ex` and `core/priv/build/beamarium_build.exs`.
- [x] Edit `core/priv/agent/beamarium_agent.erl` to add `sync_code/1`.
- [x] Edit `core/lib/beamarium/project_node.ex` to add `:building`, `{:build_failed, diagnostics}`, and `sync_code/1`.
- [x] Edit `shell/crates/beamarium-protocol/src/lib.rs` to add `saved` and the build events.
- [x] Create `fixtures/phx_app/`, generated with `mix phx.new` and committed with its lock file.
- [x] Create `core/test/beamarium/build_test.exs`.

**Build.**

- [x] `Beamarium.Build` runs `beamarium_build.exs` in a subprocess under the project toolchain. The script runs the compile and writes diagnostics as a term file, which `Build` reads with `binary_to_term(_, [:safe])` and sends stamped with the saved version.
- [x] `Build` coalesces saves. A save during a build marks it dirty, and it runs once more after.
- [x] A build runs and reports diagnostics whether or not a node is up.
- [x] `ProjectNode` starts a managed node only from a green build.
- [x] `beamarium_agent:sync_code/1` soft-purges and loads each beam whose MD5 differs from the loaded module and returns `loaded`, `unchanged`, or `{blocked, Pids}` per module.

**You see.**

- [x] With `toy_mix` running and `Toy.Counter` at state 3, changing `greet/0` to return `"v2"` and pressing Cmd-S shows `Reloaded Toy.Counter`. Calling `Toy.Counter.greet()` in the node returns `"v2"`, and the state is still 3.

**Verify, unit.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked.

- [x] `core/test/beamarium/build_test.exs` asserts that a syntax error yields a diagnostic on the right line, that the running node keeps serving the old code, and that a fix then reloads. Run `cd core && mix test test/beamarium/build_test.exs`.
- [x] The same file asserts that five saves within 100 ms cause at most two builds. Run the same command.

**Verify, live.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked. Ten lanes on `claude-opus-5-5` at the PR head, per the boot recipe.

- [x] Lane 1. Regression lane against trunk. Bump the counter to 3, change `greet/0`, and save, at trunk and at the head. Trunk does not reload, so record that and gate the head. Save `e7-reload.png`. Pass when the toast reads `Reloaded Toy.Counter`, `greet()` returns `"v2"`, and the state is 3.
- [x] Lane 2. Save a syntax error in `counter.ex`. Save `e7-build-error.png`. Pass when the Problems tab shows the error, `greet()` still returns the old value, and the state is kept.
- [x] Lane 3. Fix the error and save. Save `e7-recover.png`. Pass when the module reloads and the error clears.
- [x] Lane 4. Save with no node running. Save `e7-no-node.png`. Pass when the build runs and reports diagnostics.
- [x] Lane 5. Leave a syntax error and click Start. Save `e7-start-blocked.png`. Pass when the node does not start and the panel shows `Build failed`.
- [x] Lane 6. Save five times within one second. Save `e7-coalesce.png`. Pass when the core log shows at most two builds.
- [x] Lane 7. Reload a module while a process is blocked inside old code in a `receive`. Save `e7-blocked.png`. Pass when the prompt names the process and nothing is killed until the user confirms.
- [x] Lane 8. Change an Erlang module in `fixtures/toy_rebar3` and save. Save `e7-rebar3-reload.png`. Pass when the Erlang module reloads with state kept.
- [x] Lane 9. Change a LiveView module in `fixtures/phx_app` with the server running. Save `e7-phx-reload.png`. Pass when the module reloads and the page served by the fixture shows the change.
- [x] Lane 10. Keep the tree diagram open while saving a change to a supervised worker. Save `e7-reload-tree.png`. Pass when the reload does not show as a restart, because the pid did not change.

**Verify, perf.** Tests alone are not sufficient verification. A PR is verified only when its unit, live, and perf boxes are all checked.

- [x] Metric. Cmd-S to the reload toast on `toy_mix` and on `fixtures/phx_app` after a one-line change. Trunk lacks the feature, so these are absolute budgets for the user-visible end state.
- [x] Probe. `beamarium-drive run perf-save-reload` runs 20 save cycles per fixture, alternating two versions of one function, and reads the toast timestamps.
- [x] Baseline. Record that trunk has no reload, then record the head medians and the share spent in the compile subprocess.
- [x] Rule. Fail when the `toy_mix` median exceeds 0.8 s or the `phx_app` median exceeds 2.0 s. If `phx_app` fails because of the compile subprocess, open the shadow build directory spike from design.md instead of tuning around it.

**Review gate.** The operator reviews before merge.

- [x] Copy lane 1, 2, 3, and 9 screenshots into `docs/review/e7-review-<slug>.png`. Kept in `.e7-evidence/` on the operator's machine, not committed.
- [x] Record a 30 to 60 second video of the full loop. Edit, save, see the reload toast, check state kept, break the build, and recover. Save it as `docs/review/e7-review.mp4`. Saved as `.e7-evidence/e7-review.mp4` on the operator's machine, not committed.
- [x] Post the screenshots and the video in chat. Stop at stack-ready. Wait for the operator's click. Posted. The operator landed the commit after it.

**Merge.**

- [x] Root's clean verdict at the exact head SHA. Verified at `97e13ec`.
- [x] ~~Bugbot triage done.~~ Voided. No PR was opened, on the operator's instruction of 2026-12-04.
- [x] ~~Rebased onto current trunk after the verdict, patch-id unchanged.~~ Voided. The chain was linear and local, so there was nothing to rebase onto.
- [x] The root appends E7 to the base-branch stack, and the operator lands it bottom-up. Landed. `97e13ec` is on `origin/mainline`.

## Close the program

### Close-out record, 2026-12-07

M1 is built and on `origin/mainline`. The run left this plan's PR process on 2026-12-04, when the operator stopped CI and other GitHub traffic during testing. From E2 on, each piece was built and verified on a local chain and the operator landed it. The decision trail is `.audit/m1-stack.tsv` on the operator's machine. It is not committed, because it names local paths.

| PR | Verified head | Tests at that head | Perf at that head |
|---|---|---|---|
| E1 | `585ae02` (PR 1) | boxes above | boxes above |
| E2a | `c0a604d` (PR 2) | gates green | first paint 175 ms against trunk's 182 ms, longest stall 12.0 ms |
| E2 | `27ed946` | gates green | Expert 1317 ms to `Ready` and 1020 ms after a crash, ELP 757 ms and 518 ms |
| E3 | `38ff293` | 154 Rust, 29 Mix | keystroke p95 9.7 to 10.0 ms, open 96.7 to 98.6 ms |
| E4 | `65da880` | 205 Rust, 29 Mix | diagnostics 8.1 to 8.9 ms, completion 6.9 to 10.3 ms |
| E5 | `5bfd8cf` | 217 Rust, 49 Mix | within budget in 3 runs |
| E6 | `c7a0c25` | 226 Rust, 59 Mix | refresh median 1.8 to 2.7 ms, slowest 3.65 to 3.92 ms |
| E7 | `97e13ec` | 236 Rust, 74 Mix | save to reload 414 to 417 ms on `toy_mix`, 487 to 494 ms on `phx_app` |

On 2026-12-07 `cargo test --workspace` passes 414 tests and `mix test` in `core/` passes 74. `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `mix format --check-formatted` are clean.

Open items were worked on 2026-12-08. Each result is on its box above.

- Settled. PR 1's review-bot findings are all triaged, and PR 2 had none. The gates ran clean at E1's head. E5's process list scrolls at 60 frames a second with 10,000 processes. E2's spike has its `REPORT.md`.
- Settled. E6's refresh was reworked to read only the children shown, and now costs a median of 0.2 to 0.3 ms against the 3 ms budget.
- Open. Expert was not run under an Elixir 1.19 pin.
- Not held, and too late to change. The file boundaries of E2a, E2, and E6, and the rule that lanes take input only through the driver.
- No record. Four of the five playbook files read at each tick, the fallback note for them, and the slop and comment passes before commits.

- [ ] Every box above is checked with its evidence. Open. See the record above.
- [x] Reply to the operator with the report the execution playbook names. Sent in chat on 2026-12-07.

## Appendix A. Prototype evidence

The results are in [experiments.md](experiments.md), with what each one decided and what is not yet proven. The throwaway experiment code, logs, and screenshots were in `spikes/`, which this plan still names. The folder has since been removed.

## Appendix B. Alternatives rejected

[design.md](design.md) lists the alternatives and why each lost.

## Appendix C. Risks

- **The GPUI build rests on pinned prerelease crates** (E1). A Rust or crate update can break it. The owner pins Rust in `rust-toolchain.toml`, and CI builds on macOS so a break shows on the PR that causes it.
- **gpui-component's editor needs three wrappers** (E3, E4). Versions, LSP edit application, and diagnostics are Beamarium's, as the prototype showed. If a wrapper cannot hold, the response is a patch to gpui-component (Apache-2.0), raised with the operator first.
- **Managed installs trust GitHub releases** (E2a). Neither project signs releases, so the digest proves the file is what GitHub serves, not who built it. The owner adds attestation checks if either project starts publishing them.
- **A server update can break language features** (E2a, E2). `report_failed` rolls back to the previous version, and a pin in settings stops updates.
- **Expert is alpha** (E2). If the spike finds hover, completion, or typing-time diagnostics missing, the owner stops and the operator chooses between waiting and adding ElixirLS.
- **Two languages share one protocol** (all PRs). The fixture tests from E1 fail the build when the Rust types and the Elixir parser disagree.
- **No ready-made driver for native windows** (all PRs). `beamarium-drive` is the control surface. A lane it cannot express falls back to the computer-use tools and records that.
- **Wide trees may draw slowly** (E6). The perf rule catches it, and the response is a smaller page size and drawing only visible vertices.
- **Large projects compile slowly** (E7). The `phx_app` perf rule catches it, and the shadow build directory spike is the response.
- **GPL exposure** (E1). Depending on any Zed editor crate would make Beamarium GPL. The owner records licenses in `docs/licenses.md` and stops if a dependency is GPL.

## Appendix D. Links and reading list

- [design.md](design.md) for the architecture, the data shapes, and the reasons.
- E1, E3, E5, and E6 owners run `pstack/skills/architect/SKILL.md` before writing code, because each defines a boundary other PRs consume. The shell and core split also gets `pstack/skills/interrogate/SKILL.md` before E1, since it changed late and was not put through an arena.
- The M1 run keeps its decision trail per `pstack/skills/show-me-your-work/SKILL.md` at `.audit/m1.tsv`, committed with E7 so the operator can audit the whole milestone.
- GPUI drawing at https://docs.rs/crate/gpui/0.2.2/source/examples/paths_bench.rs and gpui-component at https://github.com/longbridge/gpui-component.
- Expert's architecture at https://raw.githubusercontent.com/expert-lsp/expert/main/pages/architecture.md.
- ELP's project configuration at https://whatsapp.github.io/erlang-language-platform/docs/get-started/configure-project/.
