# Beamarium

Beamarium is a native macOS IDE for Elixir and Erlang that makes the running system part of the editor. Save a file and the changed modules load into your project's running node, with GenServer state kept. The effect shows next to the code: processes, supervision trees, traced calls, and test failures.

It is early software. The [changelog](CHANGELOG.md) lists what each version brings.

## What it does

- **Edit.** Elixir, Erlang, and HEEx highlighting, a file tree, a command palette, themes, and an optional vim mode.
- **Understand code.** Completion, diagnostics, hover, and go to definition come from [Expert](https://github.com/expert-lsp/expert) for Elixir and [ELP](https://github.com/WhatsApp/erlang-language-platform) for Erlang. Beamarium downloads and updates both, after asking you first.
- **Hot-load on save.** The project compiles in a separate process, and only a successful build loads into the running node. A compile error leaves the node as it was.
- **See the runtime.** A process list with details, a cluster map, a supervision tree, and a graph of one process's links and monitors.
- **Trace.** Trace a function from the editor gutter, and see its calls as a list or a sequence diagram.
- **Ask.** An assistant that runs your own [Claude Code](https://code.claude.com/docs) or [Codex](https://developers.openai.com/codex/cli) on the project, as you choose in Settings, with skills for Elixir and Erlang and tools that see the running node. Codex works with your ChatGPT plan. It also runs on a local model, with nothing else to install, through the server of Ollama, LM Studio, llama.cpp or another that has OpenAI's chat API. The menu under the message box chooses the model. It reads freely, and asks before each edit, command, or evaluation, unless you always allow that kind in the project.
- **Evaluate.** A console for Elixir and Erlang on the project's node, which completes names from what is loaded there, macro expansion, and evaluation from the editor.
- **Terminal.** Your own shell in the project's folder, with the Erlang and Elixir that the project uses. Open as many as you need.
- **Test.** Run ExUnit, EUnit, and Common Test. Failures are marked on the line where they happened.

Beamarium opens Mix projects, Mix umbrellas, and rebar3 projects. It starts a node for the project, or attaches to one already running on your computer.

## Install

You need a Mac with Apple silicon and macOS 13 or later.

1. Download the DMG from [Releases](https://github.com/j3aiapps/beamarium/releases).
2. Open it and drag Beamarium to Applications.

The app is signed and notarized. It checks GitHub for new versions of itself.

Beamarium carries its own Erlang for its own use. Your project still builds, tests, and runs with the Erlang and Elixir it uses, so those must be installed. Beamarium finds them through [mise](https://mise.jdx.dev) when you have it, and through your `PATH` otherwise. Projects can run on OTP 25 or later. ELP needs OTP 27 or later.

## Shortcuts

| Action | Keys |
|---|---|
| Go to file | `Cmd-P` |
| Command palette | `Shift-Cmd-P` |
| Evaluate the selection or line | `Cmd-Return` |
| Build the project | `Shift-Cmd-B` |
| Run tests | `Cmd-U` |
| Run the test at the cursor | `Ctrl-Cmd-U` |
| Run failed tests | `Option-Cmd-U` |
| Trace the function at the cursor | `F9` |
| Show documentation | `Shift-Cmd-D` |
| Ask the assistant | `Shift-Cmd-A` |
| Show the console | `` Ctrl-` `` |
| Show the terminal | `` Ctrl-Shift-` `` |

Help > Keyboard Shortcuts lists them all.

## Build from source

You need:

- Xcode with the Metal Toolchain, installed with `xcodebuild -downloadComponent MetalToolchain`
- Rust through [rustup](https://rustup.rs), which picks up the version in `shell/rust-toolchain.toml`
- Erlang/OTP 29 and Elixir 1.20
- A network connection for the first build, which downloads Ghostty's terminal library
- rebar3, for the core's tests

Build the app into `shell/target/release/bundle/Beamarium.app`:

```sh
sh shell/scripts/bundle-macos.sh
```

Run the tests:

```sh
(cd shell && cargo test --workspace)
(cd core && mix test)
```

## How it is built

Beamarium is two processes. The shell, in Rust on GPUI, owns the windows, the text, and the language server clients. The core, in Elixir, owns everything about the BEAM: project nodes, builds, tests, and traces. They exchange JSON over a local socket.

| Folder | Holds |
|---|---|
| `shell/` | The Rust app, and the scripts that build, sign, and package it |
| `core/` | The Elixir core |
| `protocol/` | Messages that both sides are tested against |
| `fixtures/` | Small projects that the tests use |
| `docs/` | The design, the experiments behind it, and licenses |

Start with [the design](docs/design.md). [The experiments](docs/experiments.md) hold the measurements it rests on.

## License

Beamarium is licensed under the [Apache License 2.0](LICENSE). [Licenses](docs/licenses.md) covers what it is built with.
