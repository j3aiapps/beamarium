---
name: debug-live
description: Find out why a running node misbehaves. Use for a crash, a stuck or slow process, a growing mailbox or memory, a restart loop, or a timeout seen on the live system.
---

# Debug the running node

Look before you change anything. The node holds the evidence, and a restart destroys it.

1. Call `node_status`. If the node is not up, ask the user to start it, or work from logs and code.
2. Pick the tool that fits the symptom.

| Symptom | Look at |
|---|---|
| `GenServer.call` timeout | `process_detail` of the server called. Its current function shows what it waits for. Follow the chain: it may be calling another server |
| Growing mailbox | `list_processes` by `mailbox`, then `process_detail`. Either it does slow work in a callback, or messages arrive that no clause takes |
| Growing memory | `list_processes` by `memory`. A large state is a leak in the code. A small state with large memory is often garbage or held sub-binaries |
| High CPU | `list_processes` by `reductions`, twice, a few seconds apart. The difference matters, not the total |
| Restart loop | `supervision_tree`. A pid that differs between two looks was restarted. Then read `init` and the crash report |
| Wrong result | `trace_function` on the function in question, let the user repeat the action, then `recent_calls` |

3. Say what you saw, then the cause it points to, and keep the two apart. If the evidence fits two causes, name the look that would tell them apart and do it.
4. Read the code at that place and fix the cause there.

## Care on a live node

- `evaluate` runs in the user's system. Prefer reads. Do not kill processes, change state with `:sys.replace_state`, or delete ETS tables unless the user asked for that.
- Never call `:sys.get_state` on a process that is stuck: it waits behind the same mailbox. `process_detail` has a time limit.
- `Process.list/0`, `:ets.tab2list/1` and tracing on a hot function can hurt a busy node. Take a few items, and end each trace with a second `trace_function` call.
- After an edit loads, a process keeps its old state. If the state's shape changed, the process needs `code_change` or a restart.

## Typical causes

- Two servers that call each other deadlock until one times out.
- A server that calls itself by its registered name always times out.
- Once a GenServer defines any `handle_info` clause, a message that matches none crashes it. With no clause at all, it is only logged.
- A late reply after a caught `call` timeout can arrive as a message, on OTP releases before 24.
- `init` that does slow work blocks its supervisor and all later children. Use `handle_continue`.
- A linked process brings down its caller. `Task.async` links. `Task.Supervisor.async_nolink` does not.
