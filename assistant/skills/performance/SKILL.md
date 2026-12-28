---
name: performance
description: Measure and improve speed and memory on the BEAM. Use when code is slow, uses much memory, or needs a benchmark or a profile.
---

# Make BEAM code faster

Measure, change one thing, measure again. Report both numbers and how you got them.

## Find the limit first

- One process at the limit: `list_processes` by `mailbox` and `reductions`. If everything goes through one server, faster code inside it helps little. Split it, or move reads to ETS.
- Waiting, not working: a process with few reductions that is slow waits for a database, a call or a file.
- Working: profile it.

## Profile and benchmark

- `mix profile.tprof -e "code"` on OTP 27 and Elixir 1.17 or later, with `--type time` or `--type memory`. Older: `mix profile.eprof`, or `mix profile.fprof` for who calls whom.
- In Erlang, `tprof:profile/4` or `eprof`.
- For a benchmark use Benchee if the project has it. A single `:timer.tc` in a shell measures evaluated code, which is much slower than compiled code. Put the code in a module.
- Use input of realistic size. A list of ten says nothing about a list of a million.

## What usually matters

- `list ++ [x]` in a loop copies the list each time. Prepend, then reverse.
- `length(list) > 0` walks the list. Match on `[_ | _]`.
- Build output as iodata and write that. Do not join strings first.
- Sending a message or reading ETS copies the data. Send only what is needed. Binaries over 64 bytes are shared, not copied.
- A small slice keeps its whole big binary alive. `:binary.copy/1` frees it.
- `Enum` is faster than `Stream` for small data. `Stream` is for data that does not fit or work that stops early.
- `Task.async_stream` with a limit for parallel work. One process for each item, with no limit, moves the problem elsewhere.
- For counters, `:counters` or `:ets.update_counter/3`, not a server.
