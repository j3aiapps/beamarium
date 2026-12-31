# Beamarium design

Beamarium is an IDE for Elixir and Erlang projects that makes the running system part of the editor. It is a native desktop app with a Rust GPUI shell and an Elixir core. This document explains what Beamarium is for, how it is built, and why. The executable plan for the first milestone is in [plan-m1.md](plan-m1.md).

## Who Beamarium is for and what it changes for them

The user is a working Elixir or Erlang developer. VS Code or Zed plus a language server already gives them completion and diagnostics. What no editor gives them is the BEAM itself. Today the loop is to edit in one window, recompile in an IEx shell in another, and inspect state with `:sys.get_state`, `:observer`, or `dbg` typed by hand.

Beamarium tightens that loop into one native window.

1. Edit a module.
2. Save. The project compiles in a subprocess, and only the changed modules load into the project's running node. GenServer state survives.
3. See the effect next to the code. A live diagram of the cluster and the supervision tree, a process's state and its links, live calls to the function under the cursor, and test failures inline.

The maintainer is one person at the start. The design keeps each language on the work it is best at. Rust draws and edits text. Elixir talks to the BEAM.

## Scope

v1 is seven features, in this order. Each one serves the loop above, and anything that does not is out.

1. Open a folder. Detect Mix, Mix umbrella, and rebar3 projects. File tree, tabs, and a code editor with Elixir, Erlang, and HEEx highlighting.
2. Language intelligence from existing servers. Expert for Elixir and ELP for Erlang. Beamarium writes no analyzer.
3. A managed project node started with the project's own toolchain, or an attached external node.
4. Runtime views. Process list and process detail.
5. Diagrams. A cluster map of connected nodes, a supervision tree diagram, and a process neighborhood graph of links and monitors.
6. Save, compile, and hot-load.
7. Test runs with structured results. ExUnit first, then EUnit and Common Test.

Out of v1, with room left in the design. A message sequence diagram drawn from traces. A step debugger (EDB speaks DAP and needs the `+D` emulator flag, so the node launcher takes emulator flags from day one). Remote nodes over the network. Windows.

## Measured facts the design rests on

Measured on Apple silicon with Elixir 1.20.5 and OTP 29. [experiments.md](experiments.md) has the full results.

| Fact | Number |
|---|---|
| Attach to a local node over distribution | 18 to 22 ms |
| Hot-load a changed module, GenServer state kept | 0.7 ms |
| OTP trace session set up, events stream to the IDE node | 2.0 ms |
| `erpc` round trip | 0.067 ms |
| Compile the Erlang-source agent on the target with the target's compiler | 6.8 ms |
| Subprocess `mix compile` on a small project | 0.34 to 0.38 s |
| Cluster snapshot with peer process counts | 0.9 ms |
| Supervision tree with all 10,000 dynamic children | 16.9 ms, 570 KB |
| Same tree capped at 50 children per supervisor | 1.8 ms, 3.5 KB |
| Links and monitors of one process | 0.08 ms |
| gpui-component editor, keystroke handling at line 100,000 of a 200,000-line file | p50 3.5 ms, p95 10.2 ms |
| GPUI tree diagram, layout of 507 vertices | 0.10 to 0.35 ms |
| GPUI tree diagram, panning 507 vertices | frame CPU p95 7.6 ms, frames held at 60 Hz |
| Clean release build of the shell's GPUI dependencies | 1 min 48 s |

These facts constrain the shape.

- A closure built on the IDE node fails on the target with `badfun`. Runtime features need an agent module on the target, called by module, function, and arguments.
- The IDE's Elixir and OTP versions will often differ from the project's. So the agent ships as Erlang source and compiles on the target, and user code is only ever compiled by the project's own toolchain.
- In-node compile is fast but unsafe. A compile error unloads the module and deletes its beam, and the next call to a live GenServer exits with `undef` and loses its state. Beamarium compiles in a subprocess and loads modules only after a successful build.
- A diagram must never ask for every child. The full 10,000-child tree is 160 times the size of the capped one. Large supervisors arrive as a count plus one page of children.
- The IDE's own hidden node appears in the target's `nodes(connected)`. The cluster map must filter it out.
- DynamicSupervisor children all have the id `undefined` and come back in no fixed order. They need their pid as identity and a stable sort for paging.
- gpui-component's editor has no version number, moves the user's cursor when it applies an LSP edit, and clears all diagnostics on every keystroke. The shell must own versions and diagnostics itself.
- A top-down tree with 50 children is 9,922 px wide and unreadable when fitted. Left to right it is 3,874 px tall and scrolls like a list.

## Architecture

Beamarium is two OS processes with one job each.

- **The shell** is a Rust app built on GPUI and gpui-component. It owns everything about editing. Windows, buffers, the code editor, syntax highlighting, the language server clients, and drawing every panel and diagram.
- **The core** is an Elixir OTP release that the shell starts and supervises. It owns everything about the BEAM. Project detection, toolchains, project nodes, the agent, builds, tests, traces, and the topology data behind the diagrams.

The split follows domain knowledge. Text editing needs one text engine next to the screen, and Rust with GPUI has it. Talking to a BEAM node needs Erlang distribution, and only the BEAM speaks it natively. Neither side duplicates the other's model. The core never holds buffer text, and the shell never speaks distribution.

```mermaid
flowchart LR
  subgraph Shell["Shell (Rust, GPUI, gpui-component)"]
    ED["Editor views"]
    BUF["BufferStore"]
    LSPC["LSP clients"]
    DIA["Diagram views"]
    CC["CoreClient"]
    ED --> BUF
    BUF --> LSPC
    DIA --> CC
    BUF -->|saved| CC
  end
  subgraph Core["Core (Elixir OTP release)"]
    PS["ProtocolServer"]
    PRJ["Projects and Toolchains"]
    BLD["Build"]
    PN["ProjectNode"]
    TOPO["Topology"]
    PS --> PRJ
    PS --> BLD
    PS --> PN
    PS --> TOPO
    BLD --> PN
  end
  subgraph Proj["Project toolchain (mise or asdf)"]
    EX["expert --stdio"]
    ELP["elp server"]
    MIX["mix compile subprocess"]
    NODE["Project node with beamarium_agent"]
  end
  CC <-->|Unix socket, framed JSON| PS
  LSPC <-->|stdio| EX
  LSPC <-->|stdio| ELP
  BLD -->|port| MIX
  PN <-->|loopback distribution| NODE
  TOPO <-->|erpc| NODE
```

### Process ownership and failure

| Process | Started by | If it dies |
|---|---|---|
| Shell | The user | The core sees its socket close and exits. Managed project nodes keep running and are found again on next launch. |
| Core | The shell, with `BEAMARIUM_SOCKET` set to a path in a private `0700` directory | The shell shows "Core restarting", restarts it with backoff (0.5 s, 2 s, 8 s, then stop), and resubscribes. Editing and language servers keep working. |
| Expert or ELP | The shell's `LspClient`, with the project toolchain environment from the core | `LspClient` restarts it and reopens every open document at its current text. |
| Project node | The core's `ProjectNode`, under the project toolchain | The core shows the exit status and log tail. It does not restart automatically. |
| Compile subprocess | The core's `Build` | Its diagnostics go to the shell. The node is untouched. |
| Terminal shell | The shell app, one per terminal | Its terminal closes. A shell that fails within 2 s keeps its terminal open, with what it printed. |

Managed nodes outlive a core restart on purpose. Losing the user's running state because Beamarium restarted would break the product promise. The core records each managed node's name and cookie in `.beamarium/nodes.json` in the workspace and reattaches to live ones on start. Reattaching twice is harmless.

### The shell

The shell is a Cargo workspace in `shell/`.

| Crate | Owns |
|---|---|
| `beamarium-app` | `main`, windows, the workspace view, panels, menus, and actions |
| `beamarium-buffers` | `BufferStore` and the save state machine |
| `beamarium-lsp` | `LspClient` per server, JSON-RPC framing, and the server table |
| `beamarium-servers` | Installing, updating, and rolling back Expert and ELP |
| `beamarium-diagrams` | Pure layout functions and the GPUI canvas views that draw them |
| `beamarium-protocol` | Every message type between shell and core, with serde |
| `beamarium-drive` | A dev-only command-line driver for live checks (see plan-m1.md) |

The editor is gpui-component 0.12's `Editor` and `EditorState`. Beamarium uses these parts of it.

- Elixir highlighting is a built-in feature. Erlang and HEEx come from `tree-sitter-erlang` 0.22 and `tree-sitter-heex` 0.8, registered with `LanguageRegistry::singleton().register`.
- Completion, hover, definition, and code actions plug in as providers on `state.lsp_mut()`.
- `InputEditsEvent` reports each user edit as a delta. `BufferStore` counts versions from these events, because the editor exposes none.
- `apply_lsp_edits` applies one edit at a time and moves the user's cursor. Beamarium wraps it so edits are sorted last to first and the user's selection is restored.
- Diagnostics have no provider, and the editor clears them on every keystroke. The shell keeps diagnostics in its own store, maps them forward through edit deltas, and pushes them back after each edit.

The shell pins `gpui-pre =0.3.15`, `gpui-pre-platform =0.3.15`, and `gpui-component =0.12.0`, and `rust-toolchain.toml` pins Rust 1.100.1. They build on stable Rust. Building needs Xcode's Metal Toolchain (`xcodebuild -downloadComponent MetalToolchain`).

GPUI is Apache-2.0. Zed's `editor`, `workspace`, and `ui` crates are GPL v3. Beamarium depends only on `gpui` and gpui-component, so it can choose its own license. Using any Zed editor crate would make Beamarium GPL, and that is a decision for the operator, not a convenience.

### Buffers and the conflict rule

`BufferStore` is a GPUI entity in the shell and the only writer of buffer text. One file has one buffer. Opening a file that is already open focuses its tab. Every writer goes through one method.

```rust
buffers.edit(path, base_version, edits, origin) // -> Ok(new_version) | Err(Stale { current })
```

| Origin | On `Stale` |
|---|---|
| Typing | Cannot be stale. Keystrokes apply on the UI thread at the current version. |
| Format on save | Save without formatting. Format runs again on the next save. |
| Code action | Request the action again at the new version. |
| Agent (M5) | Return the conflict to the agent through the core, which proposes again. |
| Disk | A clean buffer takes the disk text. A dirty buffer shows a banner with Keep mine and Take disk. |

The shell recognizes its own writes to disk by content hash, not by a "skip the next event" flag, so a repeated watcher event is harmless.

Diagnostics from language servers and from the core's build carry the buffer version they describe. The shell's diagnostic store maps them forward to the current version through the edit deltas `BufferStore` recorded, then pushes them into the editor. So position mapping exists in one place, in the shell.

### Language servers

`beamarium-lsp` has one table that names each server, its languages, its binary lookup, and the project kinds it accepts. Each `LspClient` is a state machine.

```
Starting → Initializing → Ready → Restarting(n) → Ready
                                ↘ Failed { reason, log_tail }
```

On `Ready`, the client clears its own diagnostics and sends `didOpen` with the current text of every open buffer it serves. That step is safe to repeat, so a restart converges no matter how many edits it missed. More than five exits in 180 s moves the client to `Failed`, and the status bar shows the log tail and a Restart button.

The shell asks the core for the project's toolchain environment before it starts a server, so toolchain resolution has one owner.

### The terminal

The Terminal tab runs the user's login shell. It lives in the Rust shell alone and does not go through the core, so it keeps working while the core restarts. Three files in `beamarium-app/src/terminal/` hold it:

| File | Owns |
|---|---|
| `pty.rs` | The pseudo-terminal, the shell process, and the environment it starts with |
| `engine.rs` | What the output means. The only file that uses Ghostty's library, so another engine can replace it |
| `mod.rs` | The tabs, the drawing, the keyboard, and the mouse |

- **Engine.** Ghostty's `libghostty-vt`, through the `ghostty-vt` crate. The crate names library 1.0.1. `shell/.cargo/config.toml` names Ghostty's own 1.1.0 build for macOS and its SHA-256 instead, and a test fails if another version is linked. The headers of 1.1.0 only add to those of 1.0.1. Other systems need a build of Ghostty from source, with Zig.
- **The project's tools.** Terminals get the same environment as the language servers. The user's own startup files can put other versions first on `PATH`, so the project's folders go first again after those files ran. This works in zsh, bash, and fish. Another shell keeps the order that its files set.
- **Keys.** Tab and F9 go to the program. Cmd-C, Cmd-V, Cmd-A, Cmd-K, Cmd-T, and Cmd-W act on the terminal while it has the keyboard. Option acts as Alt on US layouts, and types characters on others.
- **Closing.** Closing a terminal, opening another folder, updating, and quitting ask first while a command is in the foreground. Quitting from the Dock does not ask. Closing sends the hang-up signal to the shell and to that command.
- **The assistant.** It cannot see the terminals or type in them.

### Installing and updating the servers

Beamarium installs and updates Expert and ELP itself. A user never installs either one by hand, and the first Elixir or Erlang file they open gets a working server. A user who wants their own build points Beamarium at it.

These release facts come from the GitHub API.

| | Expert | ELP |
|---|---|---|
| macOS arm64 asset | One binary, `expert_darwin_arm64`, 42.7 MB | One tarball per OTP major, 27, 28, and 29, about 18 MB each |
| Integrity data | A sha256 digest per asset from the API, plus `expert_checksums.txt` | A sha256 digest per asset from the API |
| Signatures or build attestations | None (the attestations API returns 404) | None |
| Releases | Every 1 to 3 weeks, plus a `nightly` prerelease | About weekly, tagged by date |
| License | Apache-2.0 | Apache-2.0 |

Beamarium downloads the servers instead of bundling them in the app. Bundling would tie server fixes to Beamarium releases, and ELP needs a separate build for each OTP major.

The `beamarium-servers` crate in the shell owns installs. `LspClient` asks it for a binary before `Starting`, so the shell still owns everything about running servers.

```rust
enum ServerId { Expert, Elp { otp_major: u8 } }
enum Source { Managed { channel: Channel }, Pinned(Version), Path(PathBuf) } // per server, from settings
enum Resolved {
    Ready { version: Version, exe: PathBuf },
    Installing { version: Version, progress: f32 },
    Unavailable { reason: Unavailable },         // offline with nothing installed, no build for this OTP
}
servers.resolve(id) -> Resolved
servers.check_updates()                           // at start and every 24 h
servers.report_failed(id, version)                // from LspClient on Failed
```

Installs live in `~/Library/Application Support/Beamarium/servers/`, and in `$XDG_DATA_HOME/beamarium/servers/` on Linux. Each version has its own directory, such as `expert/0.2.4/` or `elp/2026-11-30-otp29/`. A `state.json` per server records `current`, `previous`, `bad`, and the last check's ETag.

The install follows these rules.

- **Install is idempotent.** The store downloads into `<version>.partial/`. It checks the sha256 against the API digest, and for Expert against the checksums file too, extracts, marks the binary executable, and runs it once with `--version`. For a release whose tag is its version, the `--version` output must name that version, or the install fails verification. Then it renames the directory into place and writes `state.json` through a temp file and a rename. A crash at any step leaves a `.partial` directory that the next run deletes, and a temp file that the next write deletes once its process is gone. A lock file serializes Beamarium windows, in one process or several, and a window that waits on it reads `Expert waiting for another Beamarium window`. A `state.json` that does not parse is rebuilt from the version directories on disk, so no valid install is lost.
- **Updates are checked quietly.** At start and every 24 hours, the store makes a conditional request for the latest release, at most one per server per launch plus explicit Check now and Retry. A 304 is free only for authenticated requests, so even an unchanged answer counts against GitHub's unauthenticated limit of 60 requests an hour. New versions download in the background. A failed check is logged and never shown. With nothing installed, a release server that cannot be reached reads `Expert unavailable, offline` with Retry, and a download that stops sending bytes for 30 s reads `Expert 0.2.4 download stalled` with Retry. When GitHub answers with its rate limit, the item reads `Expert check limited by GitHub, retrying at 14:05`, and no Beamarium process asks again before the reset.
- **A running server is never replaced.** A new version becomes `current` and is used the next time that server starts, when a workspace opens or after a crash. The status item shows `Expert 0.2.5 ready` with a Restart to update button.
- **A bad update rolls back.** If a new version reaches `Failed`, or fails `initialize` twice, the store marks it bad, switches back to `previous`, restarts the server, and shows `Expert 0.2.5 failed, back on 0.2.4`. A bad version is never tried again. The next release is. With no previous version there is nothing to roll back to, so the only install stays, is not marked bad, and shows `Expert stopped` with View log and Restart. A pinned or path source is the user's choice, so a failure there is shown and its files stay. A download that fails verification is remembered with its digest and not downloaded again until the release changes or the user presses Check now.
- **Old versions are deleted.** Only `current`, `previous`, and the version a `pinned:` source names are kept. A new pin deletes the old pin's version.
- **ELP matches the project's OTP.** The core's toolchain already reports the project's OTP major, and the store fetches that ELP build. A project on OTP 26 or older has no ELP build, so the status item says `ELP needs OTP 27 or newer` with a Choose binary button.
- **The user decides once.** The first time a server is needed, Beamarium asks "Download Expert 0.2.4 (43 MB) from github.com/expert-lsp/expert? Beamarium keeps it updated." with Download and Use my own. The answer is saved, and later updates do not ask. A managed install already on disk counts as the Download answer, so it is used and saved without asking.
- **Settings override per server.** The `source` setting is `managed` (the default), `pinned:<version>`, or `path:<file>`. The `channel` setting is `stable` or `nightly`, and only Expert has a nightly. Pinned and path sources are never updated.

The checks prove that the file is the one GitHub serves for that release. They do not prove who built it, because neither project signs releases. That is the same trust as downloading from the release page by hand. If either project starts publishing attestations, the store verifies them.

Two assumptions are unverified. Files that Beamarium downloads itself should carry no quarantine attribute, so Gatekeeper should not block them. Expert's docs list support only up to Elixir 1.19 and OTP 27, while this machine runs Elixir 1.20.5 and OTP 29. E2a and the E2 experiment check both.

Updating Beamarium itself is separate and belongs to M4.

### The protocol between shell and core

The shell and core exchange length-prefixed JSON frames over a Unix domain socket. Each frame is a request with an id, a reply to an id, or an event on a subscription. JSON keeps both sides on standard libraries (`serde_json` and Elixir's built-in `JSON`), and the measured payloads are small, 3.5 KB for a capped tree.

`beamarium-protocol` defines every message type once, in Rust. A test writes one example of every message to `protocol/fixtures/*.json`. The core's test suite parses every fixture into its domain structs and encodes it back, and the build fails when either side disagrees. So the two languages cannot drift without a red build.

| Request or subscription | Reply or events |
|---|---|
| `open_workspace(root)` | Projects with kind, apps, and toolchain |
| `toolchain_env(project)` | Environment for starting Expert or ELP |
| `saved(project, path, version)` | Build events with diagnostics stamped with `version` |
| `node_start(project, flags)`, `node_attach(name, cookie)`, `node_stop(project)` | Node status events |
| `subscribe(cluster)` | Cluster snapshots and diffs |
| `subscribe(tree, node, root, page_size)` | Supervision tree snapshots and diffs |
| `expand(tree, vertex, page)` | One more page of a collapsed supervisor's children |
| `neighborhood(node, pid, depth)` | Links, monitors, and monitored-by around one process |
| `procs(node, sort, limit)`, `proc_detail(node, pid)` | Process rows and detail, rendered as strings |

### The core

```
Beamarium.Supervisor
├── Beamarium.ProtocolServer  socket owner, frame codec, request routing
├── Beamarium.Projects        → Project per root, one_for_one
│     ├── Build            compile subprocess, then ProjectNode.sync_code
│     ├── ProjectNode      gen_statem, owns node lifecycle and status
│     ├── Topology         polls the agent, diffs snapshots, serves subscriptions
│     └── Tests            test subprocess and the last results
└── Beamarium.NodeRegistry    reads and writes .beamarium/nodes.json
```

`ProjectNode` is a gen_statem.

```
:stopped → :building → :booting → {:up, info} → {:lost, since} → {:up, info}
                    ↘ {:build_failed, diagnostics}          ↘ {:exited, status, log_tail}
```

A managed node starts with the project's own toolchain, resolved with `mise env --json` (or asdf). The command is `iex --sname beamarium_<slug>_<rand> --cookie <rand> <emulator_flags> -S mix` for Mix, or `rebar3 shell` with the same name and cookie flags for rebar3. Distribution listens on loopback only. A managed node starts only from a green build, because a failed compile deletes beams on disk. An attached node gets views, diagrams, and tracing, never hot-load.

On every `{:up, info}`, the core sends `priv/agent/beamarium_agent.erl` as source and compiles it on the target. A source-hash attribute skips the compile when the right version is already loaded. The agent renders user terms to strings on the target with a size limit.

| Agent function | Returns |
|---|---|
| `cluster(Exclude)` | This node's stats and each connected peer's stats, without the IDE node |
| `tree(Root, PageSize)` | Supervision tree with each supervisor's strategy, child count, and first page |
| `tree_page(Sup, Page, PageSize)` | One more page of children |
| `neighborhood(Pid, Depth)` | Links, monitors, and monitored-by, to the given depth |
| `procs(Opts)`, `proc_detail(Pid)` | Process rows and detail |
| `sync_code(EbinDirs)` | `loaded`, `unchanged`, or `{blocked, Pids}` per changed module |
| `resolve_mfa(File, Line)` | Exact `{M, F, A}` from the loaded module's debug info |
| `trace_start(Owner, Id, MFA, Limits)`, `trace_stop(Id)` | A rate-limited OTP trace session |

### Save to running code

1. The shell saves. It asks the language server to format at version `v` with a 2 s limit, applies the result only if the buffer is still at `v`, writes a temp file, renames it, and records the hash.
2. The shell sends `saved(project, path, v)`.
3. `Build` runs the project's compile in a subprocess under the project toolchain. A save during a build marks it dirty, and it runs once more afterwards. It reports diagnostics stamped with `v` whether or not a node is up.
4. On success, `ProjectNode.sync_code` calls the agent, which soft-purges and loads each beam whose MD5 differs from the loaded module.
5. The shell shows "Reloaded Toy.Counter". A `{blocked, Pids}` result asks before killing processes that still run old code.

## Diagrams of nodes and processes

Diagrams answer three questions a BEAM developer asks all day. What is connected to what? What supervises what, and did something just restart? What is this one process tied to?

### Data model

The core sends graph data. The shell lays it out and draws it. Layout lives in the shell because it needs text measurement and animation state, and it is a pure function there that unit tests can check without a window.

| Type | Shape |
|---|---|
| `Vertex` | `id`, `kind` (`node`, `supervisor`, `worker`, `group`, or `process`), `label`, `pid`, `stats` (memory, mailbox length, reductions, restarts) |
| `Edge` | `from`, `to`, `kind` (`distribution`, `supervises`, `link`, `monitor`) |
| `Snapshot` | `graph` (`cluster`, `tree`, or `neighborhood`), `seq`, `vertices`, `edges` |
| `Diff` | `seq`, `added`, `removed`, `changed`, `restarted` |

A static child's vertex id is its node name plus the path of child ids from the root, not its pid, so it stays stable across restarts. When the pid under a stable id changes, the diff reports `restarted`, and the shell flashes that vertex. A DynamicSupervisor child has no usable id, so its vertex id is its pid, a restart shows as one vertex leaving and another arriving, and it never flashes. Pages of dynamic children are sorted by pid so they stay stable between refreshes. A supervisor with more children than the page size gets a `group` vertex that reads "+9,950 more" and expands a page at a time.

A supervisor's strategy is shown only when the agent can read it, because OTP exposes it only through `sys:get_state` internals.

`Topology` polls the agent once per second for each active subscription. Measured, the capped tree costs 1.1 ms on the target per refresh. It sends a full snapshot on subscribe and diffs after that, and the shell pauses a subscription while its view is hidden.

### The three views

**Cluster map.** Each node is a card with its name, OTP release, process count, memory, and whether Beamarium manages it, attached to it, or only sees it as a peer. Edges are distribution connections. Up to 20 nodes are placed on a circle. Clicking a node opens its supervision tree.

**Supervision tree.** A left-to-right tidy tree with right-angle connectors, so a supervisor's children read down the page like a list. A top-down layout stays behind a toggle. Supervisors show their strategy and restart count. Workers show their name and a mailbox length that turns amber at 100 and red at 1,000. Restarted vertices flash. Scroll zooms and dragging pans. Clicking a process opens its detail and its neighborhood. The tree starts from an application's top supervisor, picked from a list of the node's applications.

**Process neighborhood.** The selected process sits in the center. Links are solid lines, monitors are dashed arrows from monitor to monitored, and depth defaults to 1, with 2 as an option. Clicking a neighbor recenters on it.

A card is as wide as its name, up to 360 pixels at full size, or 240 in a neighborhood, where one wide card pushes the whole ring out. A name that is still cut, or too small to read at the current zoom, shows in full on hover.

GPUI's `canvas` element with `PathBuilder::stroke` and `paint_path` draws the lines and arrows. Cards are ordinary GPUI elements placed at the positions the layout computed, so text, hover, and clicks work as they do everywhere else. Panning 507 vertices measured a frame CPU p95 of 7.6 ms, and 2.9 to 3.9 ms of that went to connectors that were off screen. So the views draw only cards and edges that intersect the visible area.

## Screen layout

One window per workspace.

- **Left.** File tree, grouped by project and app.
- **Center.** Editor tabs, plus diagram tabs that open beside files. The gutter shows diagnostics, test markers, and a trace toggle on each function head.
- **Right.** The runtime panel for the selected project. Node status and a Start or Attach button, then the cluster map in miniature, then the process list. Clicking the miniature opens the full cluster map as a tab.
- **Bottom.** Tabs for Console, Terminal, Problems, Tests, and Trace.
- **Status bar.** Core status, language server status per server, node status, and the last build result with its duration.

## Milestones

M1 builds the whole loop thinly and proves it on the real surface. Only M1 has a detailed plan, because what M1 finds will change M2 onward.

| Milestone | Delivers | Planned in |
|---|---|---|
| M1. Walking loop | Shell and core skeleton with the protocol, language server clients with managed installs and updates, buffers and the editor, language results, the project node with process views, the three diagrams, and save to hot-load | [plan-m1.md](plan-m1.md) |
| M2. Runtime depth | Gutter tracing, the in-IDE console, a message sequence diagram from traces, process actions, OTP version skew handling | After M1 |
| M3. Tests | ExUnit formatter in the test subprocess, EUnit and Common Test, inline failures, rerun failed | After M2 |
| M4. Distribution | Signed macOS app bundle with the core release inside, Beamarium's own auto-update, Linux build | After M3 |
| M5. Agents | An Assistant tab that runs the user's Claude Code or Codex, or a local model, an MCP endpoint in the core for the running node, and skills for Elixir and Erlang | After M4 |

## The assistant

The shell runs the `claude` or the `codex` on the user's Mac, unmodified, and exchanges JSON lines with it. For a local model it runs itself, as `beamarium --local-agent`. Settings says which one. Claude Code works under its own sign-in, which Beamarium never reads. An API key that the user put in the `env` block of their Claude Code settings is passed on to Claude Code, and not stored.

- **Permission.** Reads inside the project run at once. Claude Code sends every other call to the shell as a question, and the shell shows all of what would run before the user allows it. The settings of the user and of the project are not loaded, because a project's own settings could allow tools or run hooks without a question. Only the ways to sign in are taken from the user's settings: the key helper commands and the `env` block, without a `PATH`.
- **Codex.** `codex app-server` asks only as far as its settings say, and has no switch to ignore the user's own. So it gets a folder of its own in the app's data, and `~/.codex` is not touched. Its commands run in a sandbox that reads the project and the system's tools, writes nothing, and has no network. A command that needs more, and every change to a file, is a question. Codex reports these limits when a chat starts, and the shell does not use one that reports others.
- **Always allow.** The user can allow a kind of call from then on, for one project: ordinary files of the project, a `mix` or `rebar3` task, one exact command, one site, or evaluation. The shell answers those questions itself. A setting before a task that changes only how it waits or prints, such as `HEX_OFFLINE=1`, makes no difference. Any other, such as `MIX_ENV=prod`, is part of the choice. The choices are in `assistant.json` in the app's data folder, so a repository cannot bring its own. Hidden files, files outside the project, and files with unsaved text still ask.
- **Node tools.** The core serves `Beamarium.AssistantTools` over MCP on `tools.sock`, beside the shell's socket in a folder only the user can open. `beamarium --tools <socket>` bridges it to standard input and output. `evaluate` and `trace_function` ask first. The others only look.
- **Edits.** An allowed edit is written to disk by the assistant's program. The editor reloads the file, and the shell reports it to the core as a save, so it builds and hot-loads. A file with unsaved edits gets a warning in the question, and the usual conflict prompt after it.
- **ChatGPT plan.** Codex works under the user's ChatGPT plan by OpenAI's [Sign in with ChatGPT](https://developers.openai.com/siwc/token-sharing-open-source) for open-source apps. The user signs in in their browser, and Beamarium keeps the tokens in `chatgpt/account.json` in the app's data, which only the user can read. OpenAI's flow gives a paid or hosted app no such right. Codex gets the access token by running `beamarium --chatgpt-token <file>`, which renews it under a lock when it is about to end, so a chat goes on past the hour a token lasts. The token is in no command line and no environment, and the sandbox denies the folder to the commands of a chat. Signing out ends the sign-in at OpenAI too. A debug build takes a stand-in for OpenAI's servers from `BEAMARIUM_TEST_OPENAI`.
- **Local AI.** `assistant/local/` is an agent of Beamarium's own that works with any server that has OpenAI's `/v1/chat/completions` with tools. It looks for one at the usual ports of Ollama, LM Studio, llama.cpp, vLLM and Jan on this Mac, or uses `assistant.local_address`. Codex could use such a server too, but it needs the newer Responses API, sends about 47 KB before the first word, and hands over the node tools in a form that llama.cpp skips. The agent sends about 9 KB. It reads, lists and searches inside the project without a question, after links are followed. A file outside the project, each edit and each command ask. Commands have no sandbox, so the question is the limit. When a chat outgrows the model's context, the oldest tool results go first, and then the oldest turns. A model gets its own thinking back within a turn, so it does not plan anew at each step. A call that a small model writes inside its thinking, where the server misses it, is found and asked about like any other. Ollama is asked by its own `/api/chat` instead. By the OpenAI one it cuts a long chat without a word, the instructions and the question included, and it takes no context size. Its own refuses a chat that is too long, and the agent asks it for at least 16,384 tokens, since its default on a Mac with little memory is 4,096 and the instructions with the tools take half of that. Ollama also garbles the tool list for Qwen3 ([ollama#14601](https://github.com/ollama/ollama/issues/14601)), so the model overlooked the tools and guessed what a file holds. A line in each message now says that files are not shown and that Read shows them. That raised reading first from 1 in 7 tries to 9 in 9. A server that needs a key is not supported yet.
- **Models.** The menu under the message box lists what the engine offers: Claude Code tells its models as it starts, OpenAI lists those of the ChatGPT account, and a local server lists its own. For the last two the first one is the default. A choice is kept per engine in `assistant.claude_model`, `assistant.codex_model` and `assistant.local_model`, and applies from the next message on, in the same chat.
- **Skills.** `assistant/` is a Claude Code plugin that ships in the app's resources. Codex and the local agent read the same skills.

## Alternatives rejected

**Buffers owned by the core, with the shell as a thin view.** It needs two text engines that agree on every character, a protocol message per keystroke, and a rebase algorithm. Buffers in the shell remove all three.

**A web UI (Phoenix LiveView in Tauri, or Electron).** A native GPUI shell renders text faster and draws diagrams on a native canvas instead of a DOM.

**The Elixir `gpui` package, rendering through Rustler.** Its drawing element takes at most 256 shapes, it has no code editor, and its native code runs inside the BEAM, so a native crash would take down the core.

**Erlang distribution spoken directly from Rust.** It means writing the handshake, atom cache, monitors, and term encoding by hand. The BEAM already does all of that.

**ETF instead of JSON on the socket.** It needs a Rust term codec, and the payloads are a few kilobytes, so JSON costs nothing that matters.

**In-node compile.** It is ten times faster on a small project, but a compile error loses running state. It may return as an opt-in that compiles into a shadow build directory first.

## Risks

| Risk | Where it is settled | Fallback |
|---|---|---|
| The GPUI build depends on pinned prerelease crates. A Rust or crate update can break it | E1 pins the crates and the toolchain, and CI builds on macOS | Pin the last Rust release that built |
| gpui-component's editor clears diagnostics on each keystroke, has no version, and moves the cursor on LSP edits | E3 and E4 build the wrappers | Patch or fork gpui-component (Apache-2.0) |
| gpui-component's editor is documented for about 50,000 lines, although 200,000 measured smooth | E3 perf block | Open very large files read-only |
| Expert is alpha. Hover, completion, and diagnostics while typing are not confirmed in its docs | M1 E2 experiment | ElixirLS 0.31 as a second row in the server table |
| ELP does not discover Mix projects that contain `.erl` files | M1 E2 experiment | Generate `build_info.json` for ELP |
| A server update breaks language features | E2a rolls back to the previous version on `Failed` | Pin the version in settings |
| Expert or ELP stops publishing a release asset Beamarium expects, or renames it | E2a unit tests against recorded API answers | Fall back to `Path` and show the release page |
| Native windows have no ready-made driver for live checks | M1 E1 builds `beamarium-drive` | The computer-use tools in Claude Code |
| Subprocess compile is slow on large projects (0.35 s is a toy) | M1 E7 perf block on a Phoenix fixture | Shadow build directory, then in-node load |
| Diagram drawing on wide trees | E6 adds culling and keeps the perf block | Lower the page size |
| Zoom, pan, and click were tested only with synthetic events | E6 live lanes with a real pointer | Fix in E6 |

## Decisions

- **Name.** Beamarium, in the public repository github.com/j3aiapps/beamarium with trunk `mainline`. A trademark search is due before M4.
- **License.** Apache-2.0, the same as GPUI and gpui-component. Zed's GPL editor crates are never used.
- **Language servers.** Expert for Elixir and ELP for Erlang, downloaded and updated by Beamarium. It asks once before the first download. ElixirLS is added only if the E2 experiment finds a gap that blocks M1.
- **Build requirements.** Rust 1.100.1 and Xcode's Metal Toolchain.
