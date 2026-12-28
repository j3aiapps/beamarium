---
name: write-tests
description: Write and fix tests with ExUnit, EUnit and Common Test. Use when adding tests, when a test fails or passes only sometimes, or when code is hard to test.
---

# Test Elixir and Erlang code

Follow what the project already uses. Read a neighbouring test file before you write one.

## Run

| Project | All | One file | One test |
|---|---|---|---|
| Mix | `mix test` | `mix test test/a_test.exs` | `mix test test/a_test.exs:42` |
| rebar3, EUnit | `rebar3 eunit` | `rebar3 eunit --module=a` | `rebar3 eunit --test=a:name_test` |
| rebar3, Common Test | `rebar3 ct` | `rebar3 ct --suite=test/a_SUITE` | add `--case=name` |

`mix test --failed` repeats the last failures. The user can also run tests from Beamarium's Tests tab.

## Write

- Test what a caller can see: results, messages, stored rows. Do not assert on a server's private state.
- One behaviour for each test, with a name that states it.
- Prove a new test can fail. For a bug, write the failing test first and show it fail.
- Use `async: true` unless the test touches something global: a registered name, the application environment, a shared table, a file.
- `start_supervised!/1` starts a process and ends it before the next test. `start_link` in a test does not wait for the end.
- For doubles, define a behaviour and pass the module in. Use Mox if the project has it.

## Tests that fail sometimes

Do not add `Process.sleep`. Wait for the event:

- `assert_receive pattern, timeout` for a message.
- A monitor and `assert_receive {:DOWN, ^ref, ...}` for the end of a process.
- `:sys.get_state(pid)` after a `cast`, to be sure that the server handled it.

Run `mix test --seed N` with the seed of the failing run to get the same order. If it passes alone and fails in the suite, another test leaves something behind.

## Common Test

`init_per_suite` runs in a process that ends before the cases run, so a process it links to dies with it. Start applications with `application:ensure_all_started/1`, or unlink. Pass values on in `Config`.
