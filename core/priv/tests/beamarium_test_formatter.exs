defmodule Beamarium.TestFormatter do
  @moduledoc false
  # Loaded into `mix test` by Beamarium. Appends one line of Erlang external term format,
  # base 64 encoded, for each test that ends, to the file BEAMARIUM_TEST_RESULTS names.
  # Files are relative to BEAMARIUM_TEST_ROOT, the project, so the core can name them the
  # way the user opened it, which may go through a link the paths here have resolved.
  use GenServer

  @message_chars 4_000

  def init(_opts) do
    {:ok, io} = File.open(System.fetch_env!("BEAMARIUM_TEST_RESULTS"), [:append, :binary])
    root = File.cd!(System.fetch_env!("BEAMARIUM_TEST_ROOT"), &File.cwd!/0)
    {:ok, {io, root}}
  end

  def handle_cast({:test_finished, %{} = test}, {io, root} = state) do
    IO.binwrite(io, Base.encode64(:erlang.term_to_binary(result(test, root))) <> "\n")
    {:noreply, state}
  end

  def handle_cast(_event, state), do: {:noreply, state}

  defp result(test, root) do
    file = test.tags[:file]
    {outcome, message, failed_at} = outcome(test, file)

    %{
      module: inspect(test.module),
      name: to_string(test.name),
      file: file && Path.relative_to(file, root),
      line: test.tags[:line],
      outcome: outcome,
      us: test.time,
      message: message,
      failed_at: failed_at
    }
  end

  defp outcome(%{state: nil}, _file), do: {:passed, nil, nil}
  defp outcome(%{state: {:skipped, _}}, _file), do: {:skipped, nil, nil}
  defp outcome(%{state: {:excluded, _}}, _file), do: {:excluded, nil, nil}
  defp outcome(%{state: {:invalid, _}}, _file), do: {:invalid, "The test's setup_all failed.", nil}

  defp outcome(%{state: {:failed, failures}} = test, file) do
    text = ExUnit.Formatter.format_test_failure(test, failures, 1, 100, fn _, msg -> msg end)
    # The first two lines name the test and its place, which the result has already.
    message =
      text
      |> String.split("\n")
      |> Enum.drop(2)
      |> Enum.map(&String.replace_prefix(&1, "     ", ""))
      |> Enum.join("\n")
      |> String.trim()
      |> String.slice(0, @message_chars)

    {:failed, message, failed_at(failures, file)}
  end

  defp failed_at(failures, file) when is_binary(file) do
    Enum.find_value(failures, fn {_kind, _reason, stack} ->
      Enum.find_value(stack, fn
        {_m, _f, _a, location} ->
          with at when is_list(at) <- Keyword.get(location, :file),
               true <- String.ends_with?(file, List.to_string(at)),
               line when is_integer(line) <- Keyword.get(location, :line),
               do: line,
               else: (_ -> nil)

        _ ->
          nil
      end)
    end)
  end

  defp failed_at(_failures, _file), do: nil
end
