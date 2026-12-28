---
name: erlang-elixir-interop
description: Use Erlang from Elixir and Elixir from Erlang, or translate between them. Use in projects that mix both, when calling an OTP library, or when reading the other language's errors.
---

# Erlang and Elixir together

## Terms that differ

| Elixir | Erlang |
|---|---|
| `"text"` is a binary | `<<"text"/utf8>>` |
| `~c"text"` is a charlist | `"text"` |
| `nil` | the atom `nil`, not `undefined` |
| `MyApp.User` | `'Elixir.MyApp.User'` |
| `%User{}` | a map with the key `'__struct__'` |
| `x = 2` binds again | a bound `X` matches. Pin with `^x` in Elixir for that |

Most mistakes are here: an OTP function that wants a charlist gets a binary, or returns `undefined` where the code checks for `nil`. Convert at the boundary, with `String.to_charlist/1` and `to_string/1`.

## Calls

- From Elixir: `:lists.reverse(list)`. Records need `Record.extract/2` with the `.hrl` file.
- From Erlang: `'Elixir.Enum':map(F, L)`. A macro cannot be called from Erlang. Default arguments make one function for each arity. A name such as `get!` needs quotes: `'get!'`.

## One Mix project with both

- Erlang sources go in `src/`, headers in `include/`. They compile before the Elixir code, so an Erlang module can call Elixir only at run time.
- List OTP applications in `extra_applications`, or a release leaves them out. Common ones: `:crypto`, `:ssl`, `:inets`, `:mnesia`.
- A rebar3 project needs a plugin such as `rebar_mix` to use Elixir packages.

## Errors

| Erlang term | Elixir exception |
|---|---|
| `badarg` | `ArgumentError` |
| `undef` | `UndefinedFunctionError` |
| `function_clause` | `FunctionClauseError` |
| `{badmatch, V}` | `MatchError` |
| `{badkey, K}` | `KeyError` |

In Elixir, `rescue` catches errors, including Erlang's. `catch :exit, reason` is needed for a failed `call`, and `catch value` for a throw.

When translating, write what the other language's programmers would write. Do not go line by line.
