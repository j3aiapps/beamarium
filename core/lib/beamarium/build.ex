defmodule Beamarium.Build do
  @moduledoc """
  Compiles one project in a subprocess under the project's own toolchain, and loads what
  changed into its managed node.

  A save asks for a build, which starts at once when none runs. A save during a build marks
  one more build owed, which starts once no save has come for 300 ms, so a burst of saves
  costs at most two builds. Each build reports its diagnostics, stamped with the latest save
  it covers, whether or not a node is up. After a green build, the modules that changed
  load into the project's node when it is a managed node that is up.

  `Beamarium.ProjectNode` asks for a build before it starts a node, and starts the node only
  from a green one, because a failed compile deletes beams on disk.

  The compile and the load run in a linked job. This process keeps only the reference of the
  job it waits for, so it never waits on a subprocess or the network itself.

  Events go to `notify` as `{:build, message}`, where `message` is a `Beamarium.Protocol.Build`
  or `Beamarium.Protocol.Reload`.
  """
  use GenServer

  require Logger

  alias Beamarium.{Agent, ProjectNode, Toolchain}
  alias Beamarium.Protocol.{Build, Reload}

  @message_chars 300
  @ansi ~r/\e\[[0-9;]*m/
  @quiet_ms 300

  defstruct [:project, :kind, :notify, :env, :job, :owed, :timer, :last_save]

  ## API

  def child_spec(opts) do
    %{id: {__MODULE__, opts[:project]}, start: {__MODULE__, :start_link, [opts]}}
  end

  @doc "Options as for `Beamarium.ProjectNode`: `:project`, `:kind`, and `:notify`."
  def start_link(opts), do: GenServer.start_link(__MODULE__, opts, name: via(opts[:project]))

  def via(project), do: {:via, Registry, {Beamarium.ProjectNodes, {:build, project}}}

  @doc "The shell saved `path` at `version`."
  def saved(project, path, version), do: GenServer.cast(via(project), {:saved, path, version})

  @doc "The user asked for a build of `project`. It runs like one a save asks for."
  def build(project), do: GenServer.cast(via(project), :build)

  @doc """
  The project's kind and its toolchain's environment, for running its other tools. `:error`
  when the project has no build process.
  """
  @spec context(Path.t()) :: {:ok, atom(), map()} | :error
  def context(project) do
    case GenServer.whereis(via(project)) do
      nil -> :error
      pid -> GenServer.call(pid, :context, 30_000)
    end
  catch
    :exit, _ -> :error
  end

  @doc """
  Asks for a fresh build of `project`. The answer arrives as `{:build, ref, :ok}` or
  `{:build, ref, {:failed, diagnostics}}`, or as `{:DOWN, ref, ...}` if the build process
  ends first.
  """
  @spec green(Path.t()) :: {:ok, reference()} | :error
  def green(project) do
    case GenServer.whereis(via(project)) do
      nil ->
        :error

      pid ->
        ref = Process.monitor(pid)
        GenServer.cast(pid, {:green, self(), ref})
        {:ok, ref}
    end
  end

  @doc """
  Kills those of `pids` that still run `module`'s old code on `node`, then builds and loads
  again. The user asked for it; nothing else ever kills a process for a reload.
  """
  def kill_old_code(project, node, module, pids),
    do: GenServer.cast(via(project), {:kill, node, module, pids})

  @doc "Sends later events to `notify`."
  def announce(project, notify), do: GenServer.cast(via(project), {:announce, notify})

  ## GenServer

  @impl true
  def init(opts) do
    Process.flag(:trap_exit, true)
    project = Keyword.fetch!(opts, :project)
    parent = self()
    spawn(fn -> send(parent, {:toolchain, Toolchain.resolve(project).env}) end)

    {:ok,
     %__MODULE__{
       project: project,
       kind: Keyword.fetch!(opts, :kind),
       notify: Keyword.fetch!(opts, :notify)
     }}
  end

  @impl true
  def handle_cast({:saved, path, version}, data),
    do: {:noreply, owe(data, saved: %{path: path, version: version})}

  def handle_cast({:green, pid, ref}, data), do: {:noreply, owe(data, waiter: {pid, ref})}

  def handle_cast(:build, data), do: {:noreply, owe(data, asked: true)}

  def handle_cast({:kill, node, module, pids}, data),
    do: {:noreply, owe(data, kill: {node, module, pids})}

  def handle_cast({:announce, notify}, data), do: {:noreply, %{data | notify: notify}}

  @impl true
  def handle_call(:context, _from, data) do
    env = data.env || Toolchain.resolve(data.project).env
    {:reply, {:ok, data.kind, env}, data}
  end

  @impl true
  def handle_info({:toolchain, env}, data), do: {:noreply, run_owed(%{data | env: env})}

  def handle_info({:compiled, ref, result}, %{job: %{ref: ref} = job} = data) do
    {state, diagnostics} =
      case result do
        {:ok, ms, diagnostics, _ebins} -> {%{state: :ok, ms: ms}, diagnostics}
        {:failed, ms, diagnostics} -> {%{state: :failed, ms: ms}, diagnostics}
      end

    event(data, %Build{
      project: data.project,
      saved: job.saved,
      build: Map.put(state, :diagnostics, diagnostics)
    })

    answer = if state.state == :ok, do: :ok, else: {:failed, diagnostics}
    for {pid, ref} <- job.waiters, do: send(pid, {:build, ref, answer})
    {:noreply, data}
  end

  def handle_info({:loaded, ref, reload}, %{job: %{ref: ref} = job} = data) do
    case reload do
      nil -> :ok
      {node, ms, result} -> event(data, reload_event(data.project, node, job.saved, ms, result))
    end

    {:noreply, quiet(%{data | job: nil})}
  end

  def handle_info(:quiet, data), do: {:noreply, quiet(%{data | timer: nil})}

  # A job that ended without reporting, for example on a crash, still lets the next build run
  # and answers whoever waited for it.
  def handle_info({:EXIT, pid, reason}, %{job: %{pid: pid} = job} = data)
      when reason != :normal do
    Logger.error("build of #{data.project} crashed: #{inspect(reason)}")
    failed = [problem(data.project, "The build crashed: #{inspect(reason, limit: 5)}")]
    for {pid, ref} <- job.waiters, do: send(pid, {:build, ref, {:failed, failed}})
    {:noreply, quiet(%{data | job: nil})}
  end

  def handle_info(_stale, data), do: {:noreply, data}

  ## Owed builds

  # What the next build covers: the saved files, the latest save, who waits for a green
  # build, and which old code to kill first. Saves that arrive during a build, or while the
  # build owed after it waits for quiet, all land here, so they cost one more build together.
  defp owe(data, [{key, value}]) do
    owed = data.owed || %{saved: nil, paths: MapSet.new(), waiters: [], kills: []}

    owed =
      case key do
        :saved -> %{owed | saved: value, paths: MapSet.put(owed.paths, value.path)}
        :waiter -> %{owed | waiters: [value | owed.waiters]}
        :kill -> %{owed | kills: owed.kills ++ [value]}
        :asked -> owed
      end

    data = %{data | owed: owed}
    data = if key == :saved, do: %{data | last_save: now()}, else: data
    run_owed(data)
  end

  # After a build, the one owed waits until no save has come for a while, so a burst of saves
  # typed faster than a build costs one more build, not one per build that ends inside it.
  defp quiet(%{owed: nil} = data), do: data

  defp quiet(data) do
    case data.last_save && data.last_save + @quiet_ms - now() do
      wait when is_integer(wait) and wait > 0 ->
        %{data | timer: Process.send_after(self(), :quiet, wait)}

      _ ->
        run_owed(data)
    end
  end

  defp now, do: System.monotonic_time(:millisecond)

  defp run_owed(%{job: nil, timer: nil, env: env, owed: owed} = data)
       when is_map(env) and is_map(owed) do
    ref = make_ref()
    owner = self()
    job = Map.merge(owed, %{ref: ref, waiters: Enum.reverse(owed.waiters)})

    plan = %{
      project: data.project,
      kind: data.kind,
      env: env,
      kills: owed.kills,
      paths: MapSet.to_list(owed.paths)
    }

    event(data, %Build{project: data.project, saved: owed.saved, build: %{state: :running}})
    Logger.info("build of #{data.project} started#{for_save(owed.saved)}")
    pid = spawn_link(fn -> run(plan, ref, owner) end)
    %{data | job: Map.put(job, :pid, pid), owed: nil}
  end

  defp run_owed(data), do: data

  defp for_save(nil), do: ""
  defp for_save(%{path: path, version: version}), do: " for #{Path.basename(path)} at #{version}"

  defp event(data, message), do: send(data.notify, {:build, message})

  ## The job

  defp run(plan, ref, owner) do
    Enum.each(plan.kills, &kill(plan.project, &1))
    result = compile(plan)
    send(owner, {:compiled, ref, result})

    reload =
      case result do
        {:ok, _, _, ebins} -> loaded(ProjectNode.sync_code(plan.project, ebins))
        {:failed, _, _} -> nil
      end

    send(owner, {:loaded, ref, reload})
  end

  # Every outcome but a node that does not run shows, so a reload is never lost unseen.
  defp loaded({:ok, node, ms, synced}), do: {node, ms, synced}
  defp loaded({:not_loaded, node, message}), do: {node, 0, {:error, message}}
  defp loaded({:skipped, :not_running}), do: nil

  defp loaded({:skipped, :attached, node}),
    do: {node, 0, {:error, "The node is attached, so Beamarium does not hot-load it."}}

  # Kills only on the node the user saw the prompt for, and only while it is still the
  # project's node.
  defp kill(project, {node, module, pids}) do
    with {:ok, target} <- ProjectNode.target(project),
         true <- Atom.to_string(target) == node do
      case Agent.kill_old_code(target, module, pids) do
        :ok -> :ok
        other -> Logger.warning("killing old code of #{module} on #{node}: #{inspect(other)}")
      end
    end
  end

  defp reload_event(project, node, saved, ms, result) do
    {modules, error} =
      case result do
        {:ok, changed} -> {Enum.map(changed, &module_reload/1), nil}
        {:error, message} when is_binary(message) -> {[], message}
        {:error, reason} -> {[], "The node did not load the code: #{inspect(reason, limit: 5)}"}
      end

    %Reload{project: project, node: node, saved: saved, ms: ms, modules: modules, error: error}
  end

  defp module_reload({module, :loaded}), do: %{result: :loaded, module: module}
  defp module_reload({module, %{} = result}), do: Map.put(result, :module, module)

  ## Compiling

  @script "priv/build/beamarium_build.exs"

  defp compile(%{project: project, kind: kind, env: env, paths: paths}) do
    out = Path.join(System.tmp_dir!(), "beamarium-build-#{System.unique_integer([:positive])}")
    started = System.monotonic_time(:millisecond)
    if kind == :rebar3, do: forget_beams(project, paths)
    relative = Enum.map(paths, &Path.relative_to(&1, project))
    {output, status} = shell(command(kind, out, relative), project, env)
    ms = System.monotonic_time(:millisecond) - started

    try do
      parse(kind, project, out, output, status, ms)
    after
      File.rm(out)
    end
  end

  # The script tells Mix which files were saved, so it compiles them however close in time
  # to the last compile they were written.
  defp command(kind, out, paths) when kind in [:mix, :umbrella],
    do: ["elixir", Application.app_dir(:beamarium_core, @script), out | paths]

  defp command(:rebar3, _out, _paths), do: ["rebar3", "compile"]

  # rebar3 takes a source that is not newer than its beam, in whole seconds, as compiled, so
  # a save within the second of the last compile would be lost. Without its beam, a saved
  # module must compile. A saved header may be in any module, so its app compiles whole.
  defp forget_beams(project, paths) do
    for path <- paths, ebin <- rebar3_ebins(project) do
      case Path.extname(path) do
        ".erl" -> [Path.join(ebin, Path.basename(path, ".erl") <> ".beam")]
        ".hrl" -> Path.wildcard(Path.join(ebin, "*.beam"))
        _ -> []
      end
      |> Enum.each(&File.rm/1)
    end
  end

  # Under `sh`, so the toolchain's PATH finds the tool. The tool's stdin is closed, so a tool
  # that asks a question, such as Mix offering to install Hex, gets no answer instead of
  # waiting forever. The tool runs in its own process group, which `sh` kills when its own
  # stdin, the pipe from this VM, closes, so a build never outlives the core or its project.
  # A tool that crashes writes no crash dump into the project.
  @run ~S"""
  exec 3>&2 2>/dev/null
  set -m
  "$@" </dev/null 2>&3 3>&- &
  tool=$!
  (while read -r _; do :; done; kill -KILL -$tool) &
  watch=$!
  wait $tool
  status=$?
  kill $watch
  exit $status
  """

  @doc """
  Runs `argv` in `project` under its toolchain's `env`, and returns its output and exit
  status. `opts` are `:mix_env`, which is `"dev"` when not given, and `:into`, as for
  `System.cmd/3`. Killing the calling process ends the tool.
  """
  def shell(argv, project, env, opts \\ []) do
    mix_env = Keyword.get(opts, :mix_env, "dev")

    env =
      Enum.to_list(Map.merge(env, %{"MIX_ENV" => mix_env, "ERL_CRASH_DUMP_SECONDS" => "0"})) ++
        [{"BEAMARIUM_SOCKET", nil}]

    System.cmd(
      "/bin/sh",
      ["-c", @run, "sh" | argv],
      [cd: project, env: env, stderr_to_stdout: true] ++ Keyword.take(opts, [:into])
    )
  rescue
    e -> {Exception.message(e), 127}
  end

  defp parse(kind, project, out, output, status, ms) when kind in [:mix, :umbrella] do
    with {:ok, bytes} <- File.read(out),
         %{status: status, diagnostics: diagnostics, ebins: ebins} = result when is_list(ebins) <-
           safe_term(bytes),
         {:ok, diagnostics} <- mix_diagnostics(diagnostics, project) do
      case result do
        %{error: error} when is_binary(error) ->
          {:failed, ms, diagnostics ++ [problem(project, first_line(error))]}

        _ when status == :ok ->
          {:ok, ms, diagnostics, ebins}

        _ ->
          {:failed, ms, ensure_error(diagnostics, project, output, status)}
      end
    else
      _ -> {:failed, ms, [problem(project, first_error(output, status))]}
    end
  end

  defp parse(:rebar3, project, _out, output, status, ms) do
    diagnostics = rebar3_diagnostics(output, project)

    if status == 0 do
      {:ok, ms, diagnostics, rebar3_ebins(project)}
    else
      {:failed, ms, ensure_error(diagnostics, project, output, status)}
    end
  end

  @doc false
  # The ebin of each app the project's own sources define, top level or under apps/. A
  # wildcard's alternatives cannot hold a `/`, so each layout is its own pattern.
  def rebar3_ebins(project) do
    for pattern <- ["src/*.app.src", "apps/*/src/*.app.src"],
        app <- Path.wildcard(Path.join(project, pattern)),
        do: Path.join([project, "_build/default/lib", Path.basename(app, ".app.src"), "ebin"])
  end

  defp safe_term(bytes) do
    :erlang.binary_to_term(bytes, [:safe])
  rescue
    ArgumentError -> nil
  end

  @severities %{error: :error, warning: :warning, information: :info, hint: :info}

  defp mix_diagnostics(list, project) when is_list(list) do
    parsed =
      for %{file: file, line: line, column: column, severity: severity, message: message} <- list,
          is_binary(file) and is_binary(message) and is_map_key(@severities, severity) do
        %{
          file: Path.expand(file, project),
          line: positive(line),
          column: positive(column),
          severity: @severities[severity],
          message: first_line(message)
        }
      end

    {:ok, parsed}
  end

  defp mix_diagnostics(_, _), do: :error

  defp positive(n) when is_integer(n) and n > 0, do: n
  defp positive(_), do: nil

  # A failed build always shows why, even when the tool printed nothing it could place.
  defp ensure_error(diagnostics, project, output, status) do
    if Enum.any?(diagnostics, &(&1.severity == :error)),
      do: diagnostics,
      else: diagnostics ++ [problem(project, first_error(output, status))]
  end

  defp problem(project, message) do
    file =
      Enum.find(["mix.exs", "rebar.config"], "mix.exs", &File.exists?(Path.join(project, &1)))

    %{
      file: Path.join(project, file),
      line: nil,
      column: nil,
      severity: :error,
      message: message
    }
  end

  @doc false
  # The error a tool raised, as `** (Mix) Could not find an SCM for dependency :phoenix`,
  # which may follow a question it asked on the same line, or else the last line it printed.
  #
  # A tool compiled for a newer OTP release than the project's cannot load, and then the
  # last line is only the end of a stack trace.
  def first_error(output, status) do
    cond do
      output =~ "undefined function rebar3:main/1" -> needs_newer_otp("rebar3")
      output =~ "{undef,[{elixir,start_cli" -> needs_newer_otp("Elixir")
      output =~ "Failed to load module 'elixir'" -> needs_newer_otp("Elixir")
      true -> shown_error(output, status)
    end
  end

  defp needs_newer_otp(tool) do
    "This project's #{tool} was built for a newer Erlang/OTP release than the project uses. " <>
      "Install a #{tool} that supports the project's release, or use a newer Erlang/OTP."
  end

  defp shown_error(output, status) do
    lines =
      output
      |> String.replace_invalid()
      |> String.replace(@ansi, "")
      |> String.split("\n")
      |> Enum.map(&String.trim/1)
      |> Enum.reject(&(&1 == ""))

    raised =
      Enum.find_value(lines, fn line ->
        case :binary.match(line, "** (") do
          {at, _} -> binary_part(line, at, byte_size(line) - at)
          :nomatch -> nil
        end
      end)

    case raised || List.last(lines) do
      nil -> "The build exited with status #{status} and printed nothing."
      line -> String.slice(line, 0, @message_chars)
    end
  end

  # rebar3 prints each problem as a block: the file after `┌─`, the line number before `│`,
  # and the message after `╰──`, under the column it points at. On an output that is not
  # set up for Unicode, Erlang writes those characters as `\\x{250C}` escapes. Older releases, or a project
  # set to the minimal format, print `file:line:column: message` instead.
  @escaped ~r/\\x\{([0-9A-Fa-f]{2,6})\}/
  @minimal ~r/^(\S+\.[eh]rl):(\d+):(?:(\d+):)?\s*(.+)$/u
  @source_line ~r/^\s*(\d+)\s*│/u

  @doc false
  def rebar3_diagnostics(output, project) do
    output
    |> String.replace_invalid()
    |> String.replace(@ansi, "")
    |> String.replace(@escaped, fn escaped ->
      [_, hex] = Regex.run(@escaped, escaped)
      <<String.to_integer(hex, 16)::utf8>>
    end)
    |> String.split("\n")
    |> Enum.reduce({[], nil}, &rebar3_line(&1, &2, project))
    |> elem(0)
    |> Enum.reverse()
  end

  defp rebar3_line(line, {found, block}, project) do
    minimal = Regex.run(@minimal, String.trim(line))
    source = block && Regex.run(@source_line, line, return: :index)

    cond do
      minimal ->
        [_, file, row, column, message] = minimal
        {[rebar3_problem(project, file, row, column, message) | found], nil}

      String.contains?(line, "┌─") ->
        file = line |> String.split("┌─", parts: 2) |> List.last() |> String.trim()
        {found, %{file: String.trim_trailing(file, ":"), row: nil, code_at: nil}}

      source ->
        [{start, length}, {row_at, row_length}] = source
        row = binary_part(line, row_at, row_length)
        {found, %{block | row: row, code_at: chars(line, start + length) + 2}}

      block && block.row && String.contains?(line, "╰──") ->
        [before, message] = String.split(line, "╰──", parts: 2)
        column = Integer.to_string(String.length(before) - block.code_at + 1)
        {[rebar3_problem(project, block.file, block.row, column, message) | found], nil}

      true ->
        {found, block}
    end
  end

  defp chars(line, byte_offset), do: String.length(binary_part(line, 0, byte_offset))

  defp rebar3_problem(project, file, row, column, message) do
    message = String.trim(message)

    {severity, message} =
      case message do
        "Warning: " <> rest -> {:warning, rest}
        rest -> {:error, rest}
      end

    %{
      file: Path.expand(file, project),
      line: positive(parse_int(row)),
      column: positive(parse_int(column)),
      severity: severity,
      message: String.slice(message, 0, @message_chars)
    }
  end

  defp parse_int(text) do
    case Integer.parse(text || "") do
      {n, ""} -> n
      _ -> nil
    end
  end

  @doc false
  def first_line(message) do
    message
    |> String.replace_invalid()
    |> String.split("\n", trim: true)
    |> Enum.find("", &(String.trim(&1) != ""))
    |> String.trim()
    |> String.slice(0, @message_chars)
  end
end
