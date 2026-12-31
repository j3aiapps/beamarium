# Changelog

## Unreleased

### New

- **A terminal.** The Terminal tab at the bottom, or Ctrl-Shift-`, opens your own shell in the project's folder, with the Erlang and Elixir that the project uses. Open several, and run full-screen programs in them. Closing a terminal or quitting asks first while a command runs. It is built on Ghostty's terminal library.

### Fixed

- The assistant asked again for a `mix` or `rebar3` task that was always allowed when a harmless setting stood before it, as in `HEX_OFFLINE=1 mix deps.get`.

## 0.1.2

### New

- About Beamarium, in the Beamarium and Help menus, shows the version.

### Fixed

- Local AI with Ollama could lose the question and the instructions of a long chat, and answer nonsense. It now gets enough context, and the oldest parts of a chat go first.
- Local AI described files without reading them, most often with Qwen3 on Ollama.

## 0.1.1

### New

- **An assistant for the project.** An Assistant tab chats about the open project, with skills for Elixir and Erlang and tools that see the running node. It reads the project freely, and asks before each edit, command, or evaluation. Always allow lets a kind of call through for one project, and can be taken back.
- **A choice of what runs it.** Settings > Assistant picks your own Claude Code, Codex with your ChatGPT plan, or a model on your Mac through Ollama, LM Studio, llama.cpp or another server with OpenAI's chat API. The menu under the message box chooses the model. Local AI was tested with Qwen3 8B on llama.cpp.
- **Names complete in the Console.** The suggestions come from the running node, in Elixir and Erlang, and need no language server.

### Better

- Cards in the diagrams are as wide as their names. A name that is still cut, or too small to read, shows in full on hover.
- Keyboard shortcuts are drawn as keycaps that can be read.

### Fixed

- The buttons of the find bar, and the check marks in the theme and font menus, were blank.

## 0.1.0

The first release.
