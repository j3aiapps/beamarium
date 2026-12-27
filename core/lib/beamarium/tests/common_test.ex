defmodule Beamarium.Tests.CommonTest do
  @moduledoc """
  What `rebar3 ct` ran, read from the `suite.log` files Common Test writes for each run under
  `_build/test/logs/ct_run.*`, and the cases its last run failed, from `retry.spec`.

  A result has the same shape as the ExUnit formatter's. A test case's line is where its
  function starts in the suite, and a failure's line is the suite line it failed on. A
  `init_per_*` or `end_per_*` function shows only when it fails, as an invalid result.
  """

  @logs "_build/test/logs"
  @max_message 4000
  @fixtures ~w(init_per_suite end_per_suite init_per_group end_per_group
               init_per_testcase end_per_testcase)

  @doc "The run folders Common Test has written for `project` so far."
  @spec runs(Path.t()) :: MapSet.t(Path.t())
  def runs(project), do: MapSet.new(Path.wildcard(Path.join([project, @logs, "ct_run.*"])))

  @doc "The results in the run folders `runs`, with each suite's file found in `project`."
  @spec results(Path.t(), Enumerable.t()) :: [map()]
  def results(project, runs) do
    runs
    |> Enum.sort()
    |> Enum.flat_map(&Path.wildcard(Path.join(&1, "**/suite.log")))
    |> Enum.flat_map(&(&1 |> File.read!() |> parse()))
    |> place(project)
  end

  @doc """
  The commands that run the cases the last `rebar3 ct` run failed, one per suite, from the
  `retry.spec` it wrote. An error says why there are none.
  """
  @spec failed_commands(Path.t()) :: {:ok, [[String.t()]]} | {:error, String.t()}
  def failed_commands(project) do
    with {:ok, terms} <-
           :file.consult(String.to_charlist(Path.join([project, @logs, "retry.spec"]))),
         [_ | _] = commands <- Enum.flat_map(terms, &retry(&1, project)) do
      {:ok, commands}
    else
      _ -> {:error, "No Common Test case failed in the last run."}
    end
  end

  defp retry({:cases, dir, suite, cases}, project) when is_list(cases) do
    # Common Test names the folder with links resolved, as /private/var for /var.
    real = File.cd!(project, &File.cwd!/0)
    suite = dir |> to_string() |> Path.join(to_string(suite)) |> Path.relative_to(real)
    suite = Path.relative_to(suite, project)
    cases = Enum.map_join(cases, ",", &to_string/1)
    [["rebar3", "ct", "--suite=#{suite}", "--case=#{cases}"]]
  end

  defp retry(_, _project), do: []

  @doc false
  # Each test case of one suite.log, in the order it ran. Files are not set yet.
  def parse(text) do
    text
    |> String.split("\n")
    |> Enum.reduce([], &entry_line/2)
    |> Enum.reverse()
    |> Enum.flat_map(&result/1)
  end

  # A line such as `=result        ok` starts a field; an indented line goes on the last one.
  # `===` lines are Common Test's notes.
  defp entry_line("===" <> _, entries), do: entries

  defp entry_line("=" <> rest, entries) do
    {key, value} =
      case String.split(rest, ~r/\s+/, parts: 2) do
        [key, value] -> {key, value}
        [key] -> {key, ""}
      end

    case {key, entries} do
      {"case", _} -> [%{"case" => value} | entries]
      {_, [entry | rest]} -> [Map.put(entry, key, value) | rest]
      {_, []} -> entries
    end
  end

  defp entry_line(line, [entry | rest] = entries) do
    case entry do
      %{"result" => _} -> [Map.update!(entry, "result", &(&1 <> "\n" <> line)) | rest]
      _ -> entries
    end
  end

  defp entry_line(_line, []), do: []

  defp result(%{"case" => name, "result" => result} = entry) do
    with [module, fun] <- String.split(String.trim(name), ":", parts: 2) do
      module = if module == "ct_framework", do: suite(entry) || module, else: module
      outcome = outcome(result)
      fixture? = fun in @fixtures

      cond do
        fixture? and outcome != :failed ->
          []

        true ->
          {message, failed_at} =
            if outcome == :failed, do: failure(result, module, fun), else: {nil, nil}

          [
            %{
              module: module,
              name: fun,
              file: nil,
              line: nil,
              outcome: if(fixture?, do: :invalid, else: outcome),
              us: us(entry["elapsed"]),
              message: message,
              failed_at: failed_at
            }
          ]
      end
    else
      _ -> []
    end
  end

  defp result(_entry), do: []

  defp suite(%{"group_props" => props}) do
    case Regex.run(~r/\{suite,\s*([^,}\s]+)\}/, props) do
      [_, suite] -> suite
      nil -> nil
    end
  end

  defp suite(_entry), do: nil

  defp outcome("ok" <> _), do: :passed
  defp outcome("failed" <> _), do: :failed
  defp outcome(result), do: if(result =~ "skipped", do: :skipped, else: :failed)

  defp us(nil), do: 0

  defp us(elapsed) do
    case Float.parse(elapsed) do
      {seconds, _} -> round(seconds * 1_000_000)
      :error -> 0
    end
  end

  # The reason, without its stacktrace when it reads as a term, and the line of the suite's
  # own function the case failed on, from Common Test's location list.
  defp failure(result, module, fun) do
    text = result |> String.replace_prefix("failed:", "") |> String.trim()

    failed_at =
      case Regex.run(~r/\{#{Regex.escape(module)},\s*#{Regex.escape(fun)},\s*(\d+)\}/, text) do
        [_, line] -> String.to_integer(line)
        nil -> nil
      end

    message =
      case term("[" <> text <> "].") do
        {:ok, [reason, location]} when is_list(location) ->
          reason |> without_stacktrace() |> inspect_term() |> String.slice(0, @max_message)

        _ ->
          String.slice(text, 0, @max_message)
      end

    {message, failed_at}
  end

  defp without_stacktrace({reason, [{_, _, _, _} | _] = stack}) do
    if Enum.all?(stack, &match?({_, _, _, _}, &1)), do: reason, else: {reason, stack}
  end

  defp without_stacktrace(reason), do: reason

  defp term(text) do
    with {:ok, tokens, _} <- :erl_scan.string(String.to_charlist(text)),
         {:ok, term} <- :erl_parse.parse_term(tokens) do
      {:ok, term}
    else
      _ -> :error
    end
  end

  defp inspect_term(term), do: :io_lib.format(~c"~tp", [term]) |> to_string()

  # Each suite's file in `project`, and the line its case's function starts on.
  defp place(results, project) do
    {placed, _} =
      Enum.map_reduce(results, %{}, fn r, files ->
        {file, files} =
          case Map.fetch(files, r.module) do
            {:ok, file} ->
              {file, files}

            :error ->
              file = source(project, r.module)
              {file, Map.put(files, r.module, file)}
          end

        {%{r | file: file, line: file && definition(file, r.name)}, files}
      end)

    placed
  end

  defp source(project, module) do
    project
    |> Path.join("**/#{module}.erl")
    |> Path.wildcard()
    |> Enum.reject(&(&1 |> Path.relative_to(project) |> String.starts_with?("_build/")))
    |> List.first()
  end

  defp definition(file, fun) do
    pattern = ~r/^#{Regex.escape(fun)}\s*\(/

    file
    |> File.read!()
    |> String.split("\n")
    |> Enum.find_index(&Regex.match?(pattern, &1))
    |> case do
      nil -> nil
      index -> index + 1
    end
  end
end
