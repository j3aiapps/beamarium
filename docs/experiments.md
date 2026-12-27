# Experiments

Results of the experiments that shaped Beamarium's design. Each section gives what was found and what the design does about it. All numbers were measured on Apple silicon with Elixir 1.20.5, OTP 29, and Rust 1.100.1. The throwaway experiment code is not kept.

## Driving a live project node

An IDE node attached to a local project node over distribution.

| Measure | Result |
|---|---|
| Attach | 18 to 22 ms |
| Full supervision tree walk | 0.5 ms |
| Hot-load a changed module | 0.7 ms, GenServer state kept |
| Trace session setup | 2 ms |
| `erpc` round trip | 0.067 ms |
| Compile and load an Erlang-source agent with the target's own compiler | 6.8 ms |

A closure built on the IDE node fails on the target with `badfun`.

**Decision.** Runtime features go through an agent module that the core sends as Erlang source and compiles on the target. The core calls it by module, function, and arguments.

## Compiling user code

Compiling inside the running node is fast, but a compile error unloads the module and deletes its beam. The next call to a live GenServer exits with `undef` and loses its state. `Mix.Task.rerun("compile")` returns `:noop` after the first call. Two independent experiments found the same thing.

Compiling in a subprocess takes 0.34 to 0.38 s on a small project and leaves the node untouched.

**Decision.** Beamarium compiles in a subprocess with the project's own toolchain, then loads only the changed modules into the node. A managed node starts only from a green build.

## Sizing diagram data

A node with 10,087 processes, a DynamicSupervisor of 10,000 children, and two peers.

| Measure | Result |
|---|---|
| Cluster snapshot | 0.9 ms |
| Full tree with all 10,000 children | 16.9 ms, 570 KB |
| Tree capped at 50 children per supervisor | 1.8 ms, 3.5 KB |
| Capped refresh | 1.1 ms |
| Links and monitors of one process | 0.08 ms |

The IDE's hidden node appears in the target's `nodes(connected)`. DynamicSupervisor children all have the id `undefined` and come back in no fixed order.

**Decision.** Large supervisors arrive as a count plus one page of children. The cluster map filters out the IDE node. Dynamic children are keyed and sorted by pid. The core polls once per second and sends diffs.

## The GPUI shell

gpui-pre 0.3.15, gpui-pre-platform 0.3.15, and gpui-component 0.12.0 build on stable Rust 1.100.1 with Xcode's Metal Toolchain. A clean release build takes 1 min 48 s.

The editor:

- Highlights Elixir out of the box. Erlang and HEEx work once `tree-sitter-erlang` 0.22 and `tree-sitter-heex` 0.8 are registered, and HTML inside `~H` is highlighted.
- Opens a 200,000-line file with first paint in about 0.5 s and full highlighting by about 2.2 s. Keystroke handling at line 100,000 is p50 3.5 ms and p95 10.2 ms.
- Has no version number.
- Moves the user's cursor when it applies an LSP edit. Saving and restoring the selection around the edit fixes it.
- Clears all diagnostics on every keystroke.

The supervision tree diagram, drawn with GPUI's `canvas` and one stroked path for the connectors:

- Lays out 507 vertices in 0.10 to 0.35 ms.
- Pans 507 vertices at the display's 60 Hz with frame CPU p95 7.6 ms. Connectors that are off screen cost 2.9 to 3.9 ms of that.
- Reads well left to right. Top-down, 50 children make a tree 9,922 px wide that is unreadable when fitted. Left to right it is 3,874 px tall and scrolls like a list.
- Shows a restarted process by its new pid under a stable child id, with no false restarts across about 15 refreshes.

**Decision.** The shell pins those crates and Rust 1.100.1. `BufferStore` counts its own versions. A wrapper applies LSP edits last to first and restores the selection. The shell keeps diagnostics in its own store and pushes them back after each edit. Trees lay out left to right by default, and views draw only what is on screen.

## Language server releases

Read from the GitHub API.

| | Expert | ELP |
|---|---|---|
| macOS arm64 asset | One 42.7 MB binary | One tarball per OTP major, 27, 28, and 29, about 18 MB each |
| Integrity | sha256 digest per asset, plus a checksums file | sha256 digest per asset |
| Signatures or build attestations | None | None |
| Release cadence | Every 1 to 3 weeks | About weekly |

**Decision.** Beamarium downloads and updates both servers itself, picks the ELP build that matches the project's OTP, and verifies each download against its digest.

## Language servers at work

Expert 0.2.4 on `fixtures/toy_mix` and ELP 1.1.0 for OTP 29 on `fixtures/toy_rebar3`, driven over stdio. Medians of 3 to 5 runs, in ms.

| Measure | Expert cold | Expert warm | ELP |
|---|---|---|---|
| Spawn to `initialize` reply | 575 | 474 | 4.4 |
| Spawn to first diagnostics | 29,607 | 6,682 | 962 |
| Hover | 6.2 | 6.6 | 2.6 |
| Completion | 33.7 | 33.5 | 0.8 |
| Definition | 1.0 | 1.0 | 0.2 |
| References | 1.1 | 1.0 | 8.9 |
| Document symbols | 0.9 | 0.9 | 0.1 |
| Formatting | 1.2 | 1.2 | Not supported |
| Edit to error diagnostic | 102 | 102 | 1.1 |

Expert works on Elixir 1.20.5 with OTP 29, which its docs do not list. Every feature above returned a useful result in every run. Cold means no engine cache. Expert spends 25 s compiling its engine for each Elixir and ERTS pair, then caches it. Warm, 3.7 s still goes to preparing the cached engine.

ELP has no formatter and answers formatting with `unknown request`. It keeps no cache, so cold and warm are the same. It runs rebar3 to load the project and still works on this project without it.

Neither server needs initialization options. Expert writes `.expert/` into the project. Its first engine build connected to a Fastly address, most likely to install Hex and rebar3. No server contacted github.com.

**Decision.** Beamarium builds on both servers. A server is `Ready` when `initialize` replies, because both servers take documents and requests from then on. Expert's first diagnostics arrive about 6 s later. Erlang files get no formatting from ELP. The client answers every server request, including `workspace/configuration`.

## A project on an older OTP release

A core on OTP 29.1.3 attached to plain `erl` nodes on OTP 26.2.5.21 and 25.3.2.21 and used every part of the agent that needs no Elixir. `core/test/beamarium/skew_test.exs` repeats it when `BEAMARIUM_OLD_ERL` names the `erl` files to run.

| | OTP 26.2.5.21 | OTP 25.3.2.21 |
|---|---|---|
| Distribution connects, hidden node, cookie per node | Yes | Yes |
| Agent compiles on the node | Yes | Yes |
| Process list, detail, actions, topology, Erlang REPL, code reload | Yes | Yes, after one fix |
| Tracing with messages | Yes, through the older trace calls | Yes, through the older trace calls |
| Beamarium starts a rebar3 project's node | Yes | Not with rebar3 3.28.0, which does not load on OTP 25 |

Two differences needed code. Reading one key of a process's dictionary raises `badarg` on OTP 25, so the agent reads the whole dictionary there. An idle supervisor hibernates on OTP 25, which hides the loop it waits in, so the agent asks a hibernating OTP process whether it is suspended. OTP 29 needs that too.

**Decision.** The core keeps Erlang distribution for every release from OTP 25 on. It needs no connect-back socket. A build tool made for a newer OTP release than the project's is named in the build error.

## Not yet proven

- An Elixir project on OTP 25 or 26. Only the Elixir 1.20.5 build for OTP 29 was installed, and it does not load there.

- Expert under an Elixir 1.19 pin. Only Elixir 1.20.5 was installed.
- Whether Gatekeeper blocks binaries Beamarium downloads. E2a checks this.
- Zoom, pan, and click with a real pointer. The diagram was driven with synthetic input. E6 checks this.
- Subprocess compile time on a real Phoenix project. E7 checks this.
