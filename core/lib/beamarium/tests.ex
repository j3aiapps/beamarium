defmodule Beamarium.Tests do
  @moduledoc """
  Runs a project's unit tests in a subprocess under the project's own toolchain: `mix test`
  for a Mix project, and `rebar3 eunit` then `rebar3 ct`, when it has suites, for a rebar3
  one. A `*_SUITE.erl` file runs with `rebar3 ct` alone.

  A run covers the whole project, one file, the test at one line of a file, or the tests
  that failed when they last ran, as `mix test --failed` remembers them. Its output
  goes to `notify` as it comes, in whole lines, as `{:tests, %TestOutput{}}`. One
  `{:tests, %Tested{}}` ends it. A project has one run at a time, so a new run ends the one
  before it.

  `mix test` also runs `Beamarium.TestFormatter`, which records each test's result in a file.
  A `rebar3 ct` run's results come from the logs Common Test writes, through
  `Beamarium.Tests.CommonTest`. The results go with `Tested`. They are `nil` when the run has
  none, as for EUnit alone, or when the project's own setup replaced the formatter or moved
  Common Test's logs.
  """
  use GenServer

  alias Beamarium.Build
  alias Beamarium.Tests.CommonTest

  @formatter_path Path.expand("../../priv/tests/beamarium_test_formatter.exs", __DIR__)
  @external_resource @formatter_path
  @formatter File.read!(@formatter_path)
  @max_results 10_000
  @function ~r/^([a-z][A-Za-z0-9_@]*)\s*\(/
  @result_keys [:module, :name, :file, :line, :outcome, :us, :message, :failed_at]
  @outcomes [:passed, :failed, :skipped, :excluded, :invalid]
  alias Beamarium.Protocol.{Tested, TestOutput}

  defmodule Sink do
    @moduledoc false
    defstruct [:id, :notify]

    @ansi ~r/\e\[[0-9;]*[A-Za-z]/

    @doc "Sends `text` on, without colour codes and as valid UTF-8."
    def send_text(_sink, ""), do: :ok

    def send_text(%__MODULE__{id: id, notify: notify}, text) do
      text = text |> String.replace_invalid() |> String.replace(@ansi, "")
      send(notify, {:tests, %TestOutput{id: id, text: text}})
    end

    defimpl Collectable do
      # Only whole lines go on, so a character is never cut in two.
      def into(sink) do
        collect = fn
          rest, {:cont, chunk} ->
            case :binary.split(rest <> chunk, "\n", [:global]) do
              [rest] ->
                rest

              parts ->
                {lines, [rest]} = Enum.split(parts, -1)
                Beamarium.Tests.Sink.send_text(sink, Enum.join(lines, "\n") <> "\n")
                rest
            end

          rest, :done ->
            Beamarium.Tests.Sink.send_text(sink, rest)
            sink

          _rest, :halt ->
            :ok
        end

        {"", collect}
      end
    end
  end

  ## API

  def start_link(_), do: GenServer.start_link(__MODULE__, nil, name: __MODULE__)

  @doc "Starts the run that `request`, a `Beamarium.Protocol.Test`, asks for."
  def run(request, notify), do: GenServer.cast(__MODULE__, {:run, request, notify})

  @doc "Ends the run of `project`, if it has one."
  def stop(project), do: GenServer.cast(__MODULE__, {:stop, project})

  @doc """
  The command for a run of `project`: all its tests, those of `file`, or the one at `line`
  of `file`. An error says why `file` has no tests to run.
  """
  @spec command(atom(), Path.t(), Path.t() | nil, pos_integer() | nil) ::
          {:ok, [String.t()]} | {:error, String.t()}
  def command(kind, _project, nil, _line) when kind in [:mix, :umbrella], do: {:ok, ~w(mix test)}
  def command(:rebar3, _project, nil, _line), do: {:ok, ~w(rebar3 eunit)}

  def command(kind, project, file, line) when kind in [:mix, :umbrella] do
    relative = Path.relative_to(file, project)

    cond do
      String.ends_with?(file, "_test.exs") and is_integer(line) ->
        {:ok, ["mix", "test", "#{relative}:#{line}"]}

      String.ends_with?(file, "_test.exs") ->
        {:ok, ["mix", "test", relative]}

      true ->
        case test_file(relative) do
          nil ->
            {:error, "#{relative} is not a test file."}

          guess ->
            if File.exists?(Path.join(project, guess)),
              do: {:ok, ["mix", "test", guess]},
              else: {:error, "#{relative} has no test file. It would be #{guess}."}
        end
    end
  end

  def command(:rebar3, project, file, line) do
    if String.ends_with?(file, "_SUITE.erl") do
      suite = "--suite=" <> (file |> Path.rootname() |> Path.relative_to(project))
      cases = if name = ct_case(file, line), do: ["--case=" <> name], else: []
      {:ok, ["rebar3", "ct", suite | cases]}
    else
      eunit_command(project, file, line)
    end
  end

  defp eunit_command(project, file, line) do
    if Path.extname(file) == ".erl" do
      module = Path.basename(file, ".erl")
      {:ok, ["rebar3", "eunit", eunit_target(module, file, line)]}
    else
      {:error, "#{Path.relative_to(file, project)} is not an Erlang module."}
    end
  end

  @doc """
  The commands a run of `request` runs in turn. A rebar3 project's whole run is EUnit, then
  Common Test when it has suites. A run of the failed tests is `mix test --failed`, or for
  rebar3 the Common Test cases its last run failed; EUnit keeps no such list.
  """
  @spec steps(atom(), Path.t(), map()) :: {:ok, [[String.t()]]} | {:error, String.t()}
  def steps(kind, _project, %{failed: true}) when kind in [:mix, :umbrella],
    do: {:ok, [~w(mix test --failed)]}

  def steps(:rebar3, project, %{failed: true}), do: CommonTest.failed_commands(project)

  def steps(:rebar3, project, %{file: nil}),
    do: {:ok, [~w(rebar3 eunit) | if(suites?(project), do: [~w(rebar3 ct)], else: [])]}

  def steps(kind, project, %{file: file, line: line}) do
    with {:ok, argv} <- command(kind, project, file, line), do: {:ok, [argv]}
  end

  defp suites?(project) do
    project
    |> Path.join("**/*_SUITE.erl")
    |> Path.wildcard()
    |> Enum.any?(&(not (&1 |> Path.relative_to(project) |> String.starts_with?("_build/"))))
  end

  @ct_skipped ~w(all groups suite) ++
                ~w(init_per_suite end_per_suite init_per_group end_per_group) ++
                ~w(init_per_testcase end_per_testcase)

  # The Common Test case `line` is in, when it is in one.
  defp ct_case(file, line) do
    with true <- is_integer(line),
         {:ok, text} <- File.read(file),
         name when is_binary(name) <-
           text
           |> String.split("\n")
           |> Enum.take(line)
           |> Enum.reverse()
           |> Enum.find_value(&(Regex.run(@function, &1) |> List.wrap() |> Enum.at(1))),
         false <- name in @ct_skipped do
      name
    else
      _ -> nil
    end
  end

  # lib/a/b.ex is tested by test/a/b_test.exs, in an umbrella's app as at the top.
  defp test_file(relative) do
    parts = Path.split(relative)

    with ".ex" <- Path.extname(relative),
         index when is_integer(index) <- Enum.find_index(parts, &(&1 == "lib")) do
      parts
      |> List.replace_at(index, "test")
      |> Path.join()
      |> Path.rootname()
      |> Kernel.<>("_test.exs")
    else
      _ -> nil
    end
  end

  # The test function that `line` is in, when it is in one, and its module otherwise.
  defp eunit_target(module, file, line) do
    name =
      with true <- is_integer(line),
           {:ok, text} <- File.read(file) do
        text
        |> String.split("\n")
        |> Enum.take(line)
        |> Enum.reverse()
        |> Enum.find_value(&(Regex.run(@function, &1) |> List.wrap() |> Enum.at(1)))
      else
        _ -> nil
      end

    cond do
      is_nil(name) -> "--module=#{module}"
      String.ends_with?(name, "_test_") -> "--generator=#{module}:#{name}"
      String.ends_with?(name, "_test") -> "--test=#{module}:#{name}"
      true -> "--module=#{module}"
    end
  end

  ## GenServer

  # project => {pid, monitor, id, notify}
  @impl true
  def init(nil), do: {:ok, %{}}

  @impl true
  def handle_cast({:run, %{project: project} = request, notify}, runs) do
    runs = ended(runs, project, "Another run took its place.")
    {pid, monitor} = spawn_monitor(fn -> work(request, notify) end)
    {:noreply, Map.put(runs, project, {pid, monitor, request.id, notify})}
  end

  def handle_cast({:stop, project}, runs), do: {:noreply, ended(runs, project, "Stopped.")}

  @impl true
  def handle_info({:DOWN, monitor, :process, pid, reason}, runs) do
    case Enum.find(runs, &match?({_, {^pid, ^monitor, _, _}}, &1)) do
      {project, {_, _, id, notify}} ->
        if reason != :normal do
          message = "The test run crashed: #{inspect(reason, limit: 5)}"

          send(
            notify,
            {:tests,
             %Tested{id: id, project: project, status: nil, ms: 0, error: message, results: nil}}
          )
        end

        {:noreply, Map.delete(runs, project)}

      nil ->
        {:noreply, runs}
    end
  end

  # Killing the run closes the tool's stdin, which ends the tool.
  defp ended(runs, project, why) do
    case Map.pop(runs, project) do
      {nil, runs} ->
        runs

      {{pid, monitor, id, notify}, runs} ->
        Process.demonitor(monitor, [:flush])
        Process.exit(pid, :kill)

        send(
          notify,
          {:tests,
           %Tested{id: id, project: project, status: nil, ms: 0, error: why, results: nil}}
        )

        runs
    end
  end

  defp work(%{id: id, project: project} = request, notify) do
    started = System.monotonic_time(:millisecond)
    sink = %Sink{id: id, notify: notify}
    dir = Path.join(System.tmp_dir!(), "beamarium-tests-#{System.unique_integer([:positive])}")

    result =
      try do
        with {:ok, kind, env} <- Build.context(project),
             {:ok, steps} <- steps(kind, project, request) do
          before = CommonTest.runs(project)

          with {:ok, status, results} <- run_steps(steps, kind, env, dir, project, sink) do
            {:ok, status, results || ct_results(steps, project, before)}
          end
        else
          :error -> {:error, "This project is not open."}
          {:error, message} -> {:error, message}
        end
      after
        File.rm_rf(dir)
      end

    {status, error, results} =
      case result do
        {:ok, status, results} -> {status, nil, results}
        {:error, message} -> {nil, message, nil}
      end

    ms = System.monotonic_time(:millisecond) - started

    tested = %Tested{
      id: id,
      project: project,
      status: status,
      ms: ms,
      error: error,
      results: results
    }

    send(notify, {:tests, tested})
  end

  # Runs each step, even after one fails, so a failing EUnit test does not hide the Common
  # Test results. The status is the first one that is not 0.
  defp run_steps(steps, kind, env, dir, project, sink) do
    Enum.reduce_while(steps, {:ok, 0, nil}, fn argv, {:ok, status, results} ->
      Sink.send_text(sink, "$ " <> Enum.join(argv, " ") <> "\n")
      {argv, env, file} = instrument(kind, argv, env, dir, project)

      case Build.shell(argv, project, env, mix_env: "test", into: sink) do
        {%Sink{}, code} ->
          status = if status == 0, do: code, else: status
          {:cont, {:ok, status, results || (file && read_results(file, project))}}

        {message, _} when is_binary(message) ->
          {:halt, {:error, message}}
      end
    end)
  end

  defp ct_results(steps, project, before) do
    new = project |> CommonTest.runs() |> MapSet.difference(before)

    if Enum.any?(steps, &match?(["rebar3", "ct" | _], &1)) and MapSet.size(new) > 0,
      do: CommonTest.results(project, new),
      else: nil
  end

  # `mix test` runs under `elixir -r`, which loads the formatter before Mix starts, so the
  # project needs no change. ExUnit's own formatter still prints the output.
  defp instrument(kind, ["mix" | args], env, dir, project) when kind in [:mix, :umbrella] do
    File.mkdir_p!(dir)
    formatter = Path.join(dir, "beamarium_test_formatter.exs")
    results = Path.join(dir, "results")
    File.write!(formatter, @formatter)

    argv =
      ["elixir", "-r", formatter, "-S", "mix" | args] ++
        ~w(--formatter Beamarium.TestFormatter --formatter ExUnit.CLIFormatter)

    env = Map.merge(env, %{"BEAMARIUM_TEST_RESULTS" => results, "BEAMARIUM_TEST_ROOT" => project})
    {argv, env, results}
  end

  defp instrument(_kind, argv, env, _dir, _project), do: {argv, env, nil}

  @doc false
  # The results the formatter wrote, one per line, or nil when it never started. Their files
  # come relative to `project`.
  def read_results(path, project) do
    case File.read(path) do
      {:ok, text} ->
        text
        |> String.split("\n", trim: true)
        |> Enum.take(@max_results)
        |> Enum.flat_map(&List.wrap(result(&1)))
        |> Enum.map(fn r -> %{r | file: r.file && Path.expand(r.file, project)} end)

      {:error, _} ->
        nil
    end
  end

  defp result(line) do
    with {:ok, bytes} <- Base.decode64(line),
         %{} = map <- safe_term(bytes),
         true <- result?(map) do
      Map.take(map, @result_keys)
    else
      _ -> nil
    end
  end

  defp safe_term(bytes) do
    :erlang.binary_to_term(bytes, [:safe])
  rescue
    ArgumentError -> nil
  end

  defp result?(map) do
    is_binary(map[:module]) and is_binary(map[:name]) and map[:outcome] in @outcomes and
      is_integer(map[:us]) and map[:us] >= 0 and nil_or(map[:file], &is_binary/1) and
      nil_or(map[:line], &(is_integer(&1) and &1 > 0)) and
      nil_or(map[:message], &is_binary/1) and
      nil_or(map[:failed_at], &(is_integer(&1) and &1 > 0))
  end

  defp nil_or(nil, _check), do: true
  defp nil_or(value, check), do: check.(value)
end
