---
name: otp-design
description: Design processes, supervisors and message flows. Use when adding a GenServer, gen_statem, supervisor, Task, Registry or ETS table, or deciding whether code needs a process at all.
---

# Design with OTP

## Does it need a process?

Use a process for something that lives over time: state shared by others, a resource to own, work that runs beside other work, or a failure to contain. Code organisation is not a reason. If it only computes, write functions in a module.

## Which one

| Need | Elixir | Erlang |
|---|---|---|
| Shared state, a resource | `GenServer` | `gen_server` |
| Clear states with their own timeouts and events | `:gen_statem` | `gen_statem` |
| One piece of work with a result | `Task` under a `Task.Supervisor` | `proc_lib`, or a `temporary` child |
| Many processes found by a key | `Registry` with `:via` | `pg`, or `global` across nodes |
| Children started on demand | `DynamicSupervisor` | `supervisor` with `simple_one_for_one` |
| Many readers, few writers | An ETS table owned by a small process | the same |
| Values that almost never change | `:persistent_term` | `persistent_term` |

## Rules that hold

- Put the pure logic in its own module and let callbacks only call it. Then most tests need no process.
- Keep callbacks short. A server is one queue, so each slow callback delays every caller. Hand slow work to a task and reply later with `GenServer.reply/2`.
- `call` when the caller needs the answer or needs to be slowed down. `cast` only when losing the message is fine.
- Return from `init` fast. Finish in `handle_continue`.
- Let it crash for what should not happen. Return `{:error, reason}` for what will: bad input, a missing file, a refused connection.
- Never make atoms from outside input. Atoms are not collected.

## Supervision

- Order children by dependency. Later ones may use earlier ones.
- `one_for_one` when children are independent, `rest_for_one` when later ones hold on to earlier ones, `one_for_all` when none makes sense without the others.
- `permanent` for services, `transient` for work that may finish, `temporary` for work nobody should repeat.
- State that must outlive a crash needs another owner: a database, or an ETS table held by a process that does nothing else. Reloading the state that caused the crash repeats it.
- `max_restarts` is what turns a lasting fault into a visible failure. Raising it hides the fault.

When a node is up, look at its `supervision_tree` first and place the new part in what exists.
