defmodule Beamarium.ProjectNode do
  @moduledoc """
  Owns one project's node: a managed node this core starts under the project's toolchain, or
  an external node attached by name and cookie.

      :stopped → :building → :booting → :up → :lost → :up
                     ↘ :build_failed       ↘ :exited    ↘ :exited
      :booting | :up | :lost → (stop) → :stopping → :stopped
      :building → (stop) → :stopped
      :stopped → (attach) → :booting → :up | :refused

  Start first asks `Beamarium.Build` for a fresh build and launches the node only from a green
  one, because a failed compile deletes beams on disk and the node would boot without them.

  A managed node runs detached from the core under a small `sh` wrapper that writes the
  node's exit status to a file, so the node outlives a core restart and the next core finds
  it again through `Beamarium.NodeRegistry`. The node writes a ready file once its
  applications have started; the core counts the node up only then.

  Connecting and loading the agent can each block for seconds on a node that hangs, so a
  short-lived probe process does that work and sends its result back. The state machine
  keeps only the reference of the probe it waits for and drops any other probe's result, so
  Stop and status queries never wait on the network.

  Every state change goes to `notify` as `{:node_state, project, state}`, where `state` is the
  `Beamarium.Protocol` node state map.
  """
  @behaviour :gen_statem

  require Logger

  alias Beamarium.{Agent, Build, NodeRegistry, Toolchain}

  @boot_poll 25
  @connect_every 8
  @alive_every 40
  @lost_poll 500
  @stop_grace 5_000
  @tail_lines 40
  @tail_bytes 16_384
  @line_chars 300
  @log_max_bytes 4_194_304
  @log_keep_bytes 1_048_576
  @not_answered "The node did not answer; the code was not loaded."

  defstruct [
    :root,
    :project,
    :kind,
    :notify,
    :env,
    :pending_start,
    :target,
    :info,
    :since_ms,
    :exit,
    :reason,
    :probe,
    :build,
    :diagnostics,
    polls: 0,
    agent_failures: 0
  ]

  # A node this core talks to. `dir` holds a managed node's log, pid, status, and ready
  # files; an attached node has none.
  defmodule Target do
    @moduledoc false
    defstruct [:node, :cookie, :managed, :dir, :os_pid, :spawned_at, connected: false]
  end

  ## API

  def child_spec(opts) do
    %{id: {__MODULE__, opts[:project]}, start: {__MODULE__, :start_link, [opts]}}
  end

  @doc """
  Options: `:root` the workspace, `:project` its path, `:kind` `:mix`, `:umbrella`, or
  `:rebar3`, and `:notify` the pid that gets state changes.
  """
  def start_link(opts),
    do: :gen_statem.start_link(via(opts[:project]), __MODULE__, opts, [])

  def via(project), do: {:via, Registry, {Beamarium.ProjectNodes, project}}

  def start(project, flags), do: :gen_statem.cast(via(project), {:start, flags})
  def attach(project, name, cookie), do: :gen_statem.cast(via(project), {:attach, name, cookie})
  def stop(project), do: :gen_statem.cast(via(project), :stop)

  @doc """
  Loads the changed beams in `ebins` into `project`'s node when it is a managed node that is
  up. Runs in the caller's process, so the state machine never waits on the node. Only a node
  that does not run skips quietly: one that runs but cannot take the code now says why, and
  the next sync loads whatever differs from what the node runs.
  """
  @spec sync_code(Path.t(), [String.t()]) ::
          {:ok, String.t(), non_neg_integer(), {:ok, list()} | {:error, term()}}
          | {:not_loaded, String.t(), String.t()}
          | {:skipped, :not_running}
          | {:skipped, :attached, String.t()}
  def sync_code(project, ebins) do
    case :gen_statem.call(via(project), :hot_target, 2_000) do
      {:managed, node} ->
        {micros, result} = :timer.tc(fn -> Agent.sync_code(node, ebins) end)
        {:ok, Atom.to_string(node), div(micros, 1000), result}

      {:attached, node} ->
        {:skipped, :attached, Atom.to_string(node)}

      {:booting, node} ->
        {:not_loaded, node, "The node is still starting; the code was not loaded."}

      {:lost, node} ->
        {:not_loaded, node, @not_answered}

      :not_running ->
        {:skipped, :not_running}
    end
  catch
    :exit, {:noproc, _} -> {:skipped, :not_running}
    :exit, _ -> {:not_loaded, "", @not_answered}
  end

  @doc "Sends the current state to `notify` again, and sends later ones there too."
  def announce(project, notify), do: :gen_statem.cast(via(project), {:announce, notify})

  @doc "The node to query for `project`, while it is up."
  @spec target(Path.t()) :: {:ok, node()} | :error
  def target(project) do
    :gen_statem.call(via(project), :target, 2_000)
  catch
    :exit, _ -> :error
  end

  @doc """
  Makes this core a hidden node that listens for no connections, so it needs no epmd entry
  and no open port, and never shows in the project's `Node.list/0`.
  """
  def ensure_distributed do
    if Node.alive?() do
      :ok
    else
      name = :"beamarium_core_#{random(8)}@localhost"
      opts = %{name_domain: :shortnames, dist_listen: false, hidden: true}

      reach_this_computer_by_loopback()

      case :net_kernel.start(name, opts) do
        {:ok, _} -> :ok
        {:error, {:already_started, _}} -> :ok
        error -> error
      end
    end
  end

  # A user's node is named after this computer's hostname, which some Macs resolve to their
  # network address. An epmd that Beamarium started answers on loopback alone, so a lookup
  # there would find no node. This holds for the core's own lookups only.
  defp reach_this_computer_by_loopback do
    :ok = :inet_db.add_host({127, 0, 0, 1}, [String.to_charlist(short_host())])
    :ok = :inet_db.set_lookup([:file | List.delete(:inet_db.res_option(:lookup), :file)])
  end

  ## gen_statem

  @impl true
  def callback_mode, do: [:handle_event_function, :state_enter]

  @impl true
  def init(opts) do
    data = %__MODULE__{
      root: Keyword.fetch!(opts, :root),
      project: Keyword.fetch!(opts, :project),
      kind: Keyword.fetch!(opts, :kind),
      notify: Keyword.fetch!(opts, :notify)
    }

    resolve_toolchain(data.project)

    case NodeRegistry.lookup(data.root, data.project) do
      nil ->
        {:ok, :stopped, data}

      entry ->
        target = struct(Target, Map.put(entry, :managed, true))
        data = %{data | target: target, since_ms: now_ms()}

        # A node that had booted runs on unseen by this core, which is what lost means.
        if ready?(target), do: {:ok, :lost, data}, else: {:ok, :booting, data}
    end
  end

  @impl true
  def handle_event(:enter, _old, state, data) do
    if state == :exited and data.target.managed,
      do: NodeRegistry.delete(data.root, data.project)

    send(data.notify, {:node_state, data.project, shown(state, data)})

    case state do
      :booting ->
        {:keep_state, %{data | polls: 0, agent_failures: 0}, [{:state_timeout, 0, :poll}]}

      :lost ->
        {:keep_state_and_data, [{:state_timeout, 0, :poll}]}

      _ ->
        :keep_state_and_data
    end
  end

  def handle_event({:call, from}, :target, state, data) do
    reply = if state == :up, do: {:ok, node_atom(data.target)}, else: :error
    {:keep_state_and_data, [{:reply, from, reply}]}
  end

  def handle_event({:call, from}, :hot_target, state, data) do
    reply =
      case state do
        :up when data.target.managed -> {:managed, node_atom(data.target)}
        :up -> {:attached, node_atom(data.target)}
        state when state in [:booting, :lost] -> {state, data.target.node}
        _ -> :not_running
      end

    {:keep_state_and_data, [{:reply, from, reply}]}
  end

  def handle_event(:cast, {:announce, notify}, state, data) do
    send(notify, {:node_state, data.project, shown(state, data)})
    {:keep_state, %{data | notify: notify}}
  end

  # A green build that came before the toolchain launches once the toolchain is known.
  def handle_event(:info, {:toolchain, env}, state, data) do
    data = %{data | env: env}

    case data.pending_start do
      flags when is_list(flags) and state == :building and data.build == nil ->
        launch(%{data | pending_start: nil}, flags)

      _ ->
        {:keep_state, data}
    end
  end

  # A folder that is gone has nothing to build, and the launch says why no node starts. It
  # waits in `:building` for the toolchain if that has not come yet.
  def handle_event(:cast, {:start, flags}, state, data)
      when state in [:stopped, :exited, :refused, :build_failed] do
    cond do
      File.dir?(data.project) -> green_then_launch(data, flags)
      data.env != nil -> launch(%{data | exit: nil}, flags)
      true -> {:next_state, :building, %{data | build: nil, pending_start: flags, exit: nil}}
    end
  end

  def handle_event(:info, {:build, ref, result}, :building, %{build: ref} = data) do
    Process.demonitor(ref, [:flush])
    data = %{data | build: nil}

    case result do
      :ok when data.env != nil -> launch(%{data | pending_start: nil}, data.pending_start)
      :ok -> {:keep_state, data}
      {:failed, diagnostics} -> {:next_state, :build_failed, %{data | diagnostics: diagnostics}}
    end
  end

  def handle_event(:info, {:DOWN, ref, :process, _, _}, :building, %{build: ref} = data),
    do: failed(%{data | build: nil}, "The build ended before it reported.")

  def handle_event(:cast, :stop, :building, data) do
    if data.build, do: Process.demonitor(data.build, [:flush])
    {:next_state, :stopped, %{data | build: nil, pending_start: nil}}
  end

  def handle_event(:cast, {:attach, name, cookie}, state, data)
      when state in [:stopped, :exited, :refused, :build_failed] do
    again(state, attach_node(%{data | pending_start: nil, exit: nil}, name, cookie))
  end

  # A node counts as stopped only once a managed node's OS process is gone, or an attached
  # node holds nothing of Beamarium's, so a Start or Attach cannot race the old node, and a
  # core that dies meanwhile leaves the registry entry for the next core to find.
  def handle_event(:cast, :stop, state, data) when state in [:booting, :up, :lost] do
    stop_target(data.target, self())
    {:next_state, :stopping, %{data | info: nil, pending_start: nil, probe: nil}}
  end

  def handle_event(:info, {:stopped, node}, :stopping, %{target: %Target{node: node}} = data) do
    if data.target.managed, do: NodeRegistry.delete(data.root, data.project)
    {:next_state, :stopped, %{data | target: nil}}
  end

  def handle_event(:cast, :stop, _state, data),
    do: {:keep_state, %{data | pending_start: nil}}

  def handle_event(:cast, _ignored, _state, _data), do: :keep_state_and_data

  def handle_event(:state_timeout, :poll, :booting, data), do: poll_booting(data)
  def handle_event(:state_timeout, :poll, :lost, data), do: {:keep_state, probe(data, true)}

  def handle_event(:info, {:probe, ref, result}, state, %{probe: ref} = data),
    do: probed(state, result, watch(%{data | probe: nil}, result))

  def handle_event(:info, {:probe, _stale, result}, state, data) do
    drop_probe(result, state, data)
    :keep_state_and_data
  end

  # An attached node may run on another host, so whether it still runs is left to the probe
  # in the lost state, which may wait on the network.
  def handle_event(:info, {:nodedown, node}, state, %{target: %Target{} = target} = data)
      when state in [:booting, :up] do
    if Atom.to_string(node) == target.node do
      data = %{data | target: %{target | connected: false}}

      cond do
        state == :booting -> {:keep_state, data}
        target.managed and not alive?(target) -> exited(data)
        true -> {:next_state, :lost, %{data | since_ms: now_ms()}}
      end
    else
      :keep_state_and_data
    end
  end

  def handle_event(:info, _stale, _state, _data), do: :keep_state_and_data

  # A second refusal or a failed restart lands in the state it left, which would skip the
  # enter that reports it.
  defp again(state, {:next_state, state, data}), do: {:repeat_state, data}
  defp again(_state, result), do: result

  defp failed(data, message) do
    diagnostic = %{
      file: data.project,
      line: nil,
      column: nil,
      severity: :error,
      message: message
    }

    {:next_state, :build_failed, %{data | diagnostics: [diagnostic]}}
  end

  ## Starting a managed node

  defp green_then_launch(data, flags) do
    case Build.green(data.project) do
      {:ok, ref} ->
        {:next_state, :building, %{data | build: ref, pending_start: flags, exit: nil}}

      :error ->
        failed(data, "Beamarium has no build for this project.")
    end
  end

  defp launch(data, flags) do
    sweep(data)

    with :ok <- ensure_distributed(),
         {:ok, target} <- spawn_node(data, flags) do
      remember(data, target)
      {:next_state, :booting, %{data | target: target, info: nil, exit: nil}}
    else
      {:error, reason} ->
        Logger.error("cannot start the node for #{data.project}: #{inspect(reason)}")
        message = "Beamarium could not start the node: #{inspect(reason)}"
        exited(%{data | target: %Target{node: "", managed: true}}, {nil, [message]})
    end
  end

  # Removes the folders of this project's earlier nodes. None is in the registry any more, so
  # each belongs to a node that has ended.
  defp sweep(data) do
    pattern = Path.join([data.root, ".beamarium", "nodes", "beamarium_#{slug(data.project)}_*"])
    Enum.each(Path.wildcard(pattern), &File.rm_rf/1)
  end

  defp remember(data, target) do
    entry = Map.take(Map.from_struct(target), [:node, :cookie, :os_pid, :dir, :spawned_at])
    NodeRegistry.put(data.root, data.project, entry)
  end

  defp spawn_node(data, flags) do
    name = "beamarium_#{slug(data.project)}_#{random(6)}@localhost"
    cookie = random(20)
    dir = Path.join([NodeRegistry.dir(data.root), "nodes", hd(String.split(name, "@"))])
    File.mkdir_p!(dir)
    files = Map.new([:log, :pid, :status, :ready], &{&1, Path.join(dir, Atom.to_string(&1))})

    env =
      Map.merge(data.env, %{
        "MIX_ENV" => "dev",
        "BM_LOG" => files.log,
        "BM_PID" => files.pid,
        "BM_STATUS" => files.status,
        "BM_READY" => files.ready
      })

    {epmd_flags, epmd_address} = epmd()

    port_env =
      Enum.map(env, fn {k, v} -> {String.to_charlist(k), String.to_charlist(v)} end) ++
        Enum.map(~w(BEAMARIUM_SOCKET ERL_CRASH_DUMP_SECONDS), &{String.to_charlist(&1), false}) ++
        [{~c"ERL_EPMD_ADDRESS", epmd_address}]

    argv = command(data.kind, data.project, name, cookie, epmd_flags ++ flags)
    spawned_at = now_ms()

    opts = [:exit_status, args: ["-c", wrapper(), "sh" | argv], cd: data.project, env: port_env]

    case open_port(opts) do
      {:ok, port} -> await_wrapper(port, name, cookie, dir, spawned_at)
      error -> error
    end
  end

  # The flags and the ERL_EPMD_ADDRESS that leave one epmd running. `erl` starts an epmd on
  # every boot, and one that binds loopback and one that binds every address do not exclude
  # each other. Beside a user's epmd, one on loopback would hide the user's nodes. Beside one
  # on loopback, one on every address would open port 4369 to the network. So a node starts
  # an epmd, on loopback, only when none answers. The node's own port stays on loopback
  # either way, through `inet_dist_use_interface`.
  defp epmd do
    case :erl_epmd.names({127, 0, 0, 1}) do
      {:ok, _} -> {~w(-start_epmd false), false}
      _ -> {[], ~c"127.0.0.1"}
    end
  end

  # A project folder that is gone makes the spawn raise.
  defp open_port(opts) do
    {:ok, Port.open({:spawn_executable, "/bin/sh"}, opts)}
  rescue
    e in ErlangError -> {:error, {:spawn, e.original}}
  end

  defp await_wrapper(port, name, cookie, dir, spawned_at) do
    receive do
      {^port, {:exit_status, 0}} ->
        target = %Target{dir: dir}

        {:ok,
         %Target{
           node: name,
           cookie: cookie,
           managed: true,
           dir: dir,
           os_pid: await_pid(target, 500),
           spawned_at: spawned_at
         }}

      {^port, {:exit_status, status}} ->
        {:error, {:wrapper_exit, status}}
    after
      5_000 ->
        Port.close(port)
        {:error, :wrapper_timeout}
    end
  end

  # Runs the node in the background with no terminal, writes its pid, and after it ends,
  # its exit status. The outer shell returns at once, so the node is no child of the core.
  # The node appends to its log, so the log can be cut to its last part while the node
  # writes, which keeps a chatty node from filling the disk.
  defp wrapper do
    """
    exec </dev/null >/dev/null 2>&1
    (
      "$@" >>"$BM_LOG" 2>&1 </dev/null &
      node=$!
      echo $node >"$BM_PID.tmp" && mv "$BM_PID.tmp" "$BM_PID"
      (
        while kill -0 $node; do
          sleep 2
          if [ "$(wc -c <"$BM_LOG")" -gt #{@log_max_bytes} ]; then
            tail -c #{@log_keep_bytes} "$BM_LOG" >"$BM_LOG.cut" && cat "$BM_LOG.cut" >"$BM_LOG"
            rm -f "$BM_LOG.cut"
          fi
        done
      ) &
      wait $node
      echo $? >"$BM_STATUS.tmp" && mv "$BM_STATUS.tmp" "$BM_STATUS"
    ) &
    """
  end

  @dist_flags ["-kernel", "inet_dist_use_interface", "{127,0,0,1}"]
  @mix_ready ~S|File.write!(System.fetch_env!("BM_READY"), Integer.to_string(System.os_time(:millisecond)))|

  defp command(kind, _project, name, cookie, flags) when kind in [:mix, :umbrella] do
    erl = Enum.join(@dist_flags ++ flags, " ")

    ~w(elixir --sname #{name} --cookie #{cookie}) ++
      ["--erl", erl, "-S", "mix", "run", "--no-halt", "-e", @mix_ready]
  end

  defp command(:rebar3, project, name, cookie, flags) do
    config =
      if File.exists?(Path.join(project, "config/sys.config")),
        do: ~w(-config config/sys),
        else: []

    start =
      "lists:foreach(fun(A) -> case application:ensure_all_started(A) of {ok, _} -> ok; " <>
        "E -> io:format(standard_error, \"Beamarium could not start ~p: ~p~n\", [A, E]), " <>
        "halt(1) end end, [#{Enum.map_join(rebar3_apps(project), ",", &"'#{&1}'")}]), " <>
        "file:write_file(os:getenv(\"BM_READY\"), integer_to_list(os:system_time(millisecond)))."

    script = ~S|rebar3 compile && exec erl "$@" -pa _build/default/lib/*/ebin|

    ["/bin/sh", "-c", script, "sh", "-sname", name, "-setcookie", cookie, "-noinput"] ++
      @dist_flags ++ config ++ flags ++ ["-eval", start]
  end

  # The apps `rebar3 shell` would start: the shell config's, else every app in the project.
  defp rebar3_apps(project) do
    configured =
      case :file.consult(Path.join(project, "rebar.config")) do
        {:ok, terms} -> get_in(terms, [:shell, :apps])
        _ -> nil
      end

    configured ||
      for file <- Path.wildcard(Path.join(project, "{src,apps/*/src}/*.app.src")),
          do: file |> Path.basename(".app.src") |> String.to_atom()
  end

  ## Attaching to an external node

  # Each node name and cookie that reaches an atom stays in the atom table, so input is
  # checked first, and the probe makes atoms only for a name that epmd lists.
  @node_name ~r/\A[A-Za-z0-9_-]{1,64}(@[A-Za-z0-9_.-]{1,190})?\z/
  @cookie ~r/\A[\x21-\x7e]{1,255}\z/

  defp attach_node(data, name, cookie) do
    name = if String.contains?(name, "@"), do: name, else: "#{name}@#{short_host()}"
    target = %Target{node: name, cookie: cookie, managed: false}

    cond do
      not Regex.match?(@node_name, name) ->
        {:next_state, :refused, %{data | target: target, reason: "#{name} is not a node name."}}

      not Regex.match?(@cookie, cookie) ->
        reason = "A cookie is 1 to 255 printable characters with no spaces."
        {:next_state, :refused, %{data | target: target, reason: reason}}

      true ->
        {:next_state, :booting, %{data | target: target, info: nil}}
    end
  end

  # Runs in the probe. Any failure leaves the core disconnected from the node and the node
  # without the agent.
  defp attach_probe(target) do
    # The lookup below comes before the core joins distribution.
    reach_this_computer_by_loopback()

    if registered?(target.node) do
      case reach(target, true) do
        {:reached, _, _} = reached ->
          reached

        {:unreachable, _} ->
          release(target)
          {:refused, "Connection refused. Check the cookie."}

        {:agent_failed, target, error} ->
          release(target)
          {:refused, agent_refusal(target.node, error)}
      end
    else
      {:refused, "No node named #{target.node} is running on this computer."}
    end
  end

  defp agent_refusal(node, error) do
    "Connected to #{node}, but Beamarium could not load its agent there: " <>
      agent_cause(error)
  end

  defp agent_cause({:error, {:error, {:exception, :undef, [{module, _, _, _} | _]}}})
       when module in [:compile, :erl_scan, :erl_parse],
       do: "the node has no Erlang compiler (#{module} is missing)."

  defp agent_cause(error),
    do: String.slice(inspect(error, limit: 8, printable_limit: 200), 0, 300)

  defp short_host do
    {:ok, host} = :inet.gethostname()
    List.to_string(host)
  end

  defp registered?(name) do
    [short, host] = String.split(name, "@", parts: 2)

    match?(
      {:port, _, _},
      :erl_epmd.port_please(String.to_charlist(short), String.to_charlist(host))
    )
  end

  ## Polling

  defp poll_booting(%{target: %Target{managed: false}} = data),
    do: {:keep_state, start_probe(data, &attach_probe/1)}

  defp poll_booting(%{target: target} = data) do
    data = %{data | polls: data.polls + 1}
    target = if target.os_pid, do: target, else: %{target | os_pid: read_pid(file(target, :pid))}
    data = %{data | target: target}

    cond do
      File.exists?(file(target, :status)) ->
        exited(data)

      target.connected and ready?(target) ->
        {:keep_state, probe(data, true)}

      target.connected ->
        {:keep_state, data, [{:state_timeout, @boot_poll, :poll}]}

      ready?(target) or rem(data.polls, @connect_every) == 1 ->
        {:keep_state, probe(data, ready?(target))}

      true ->
        check_alive_then_poll(data)
    end
  end

  defp check_alive_then_poll(data) do
    if rem(data.polls, @alive_every) == 0 and not alive?(data.target),
      do: exited(data),
      else: {:keep_state, data, [{:state_timeout, @boot_poll, :poll}]}
  end

  ## Probes

  defp probe(data, agent?), do: start_probe(data, &reach(&1, agent?))

  # The probe is linked, so it ends with the state machine. It never raises, so the state
  # machine never ends with it.
  defp start_probe(data, work) do
    ref = make_ref()
    owner = self()
    target = data.target

    spawn_link(fn ->
      result =
        try do
          work.(target)
        catch
          kind, reason -> {:unreachable, {kind, reason}}
        end

      send(owner, {:probe, ref, result})
    end)

    %{data | probe: ref}
  end

  # Results: `{:reached, target, info}` once connected with the agent loaded,
  # `{:connected, target}` when the agent was not asked for, `{:agent_failed, target, error}`,
  # `{:unreachable, alive?}`, and, for an attach, `{:refused, reason}`.
  defp reach(target, agent?) do
    case connect(target) do
      {:ok, target} when agent? -> load_agent(target)
      {:ok, target} -> {:connected, target}
      :error -> {:unreachable, alive?(target)}
    end
  end

  defp connect(%Target{connected: true} = target), do: {:ok, target}

  defp connect(target) do
    node = node_atom(target)

    with :ok <- ensure_distributed(),
         true <- :erlang.set_cookie(node, String.to_atom(target.cookie)),
         true <- Node.connect(node) do
      {:ok, %{target | connected: true}}
    else
      _ -> :error
    end
  end

  defp load_agent(target) do
    node = node_atom(target)

    with {:ok, _} <- Agent.inject(node),
         {:ok, info} <- Agent.info(node) do
      {:reached, %{target | os_pid: info.os_pid}, info}
    else
      error -> {:agent_failed, target, error}
    end
  end

  # Node monitors belong to the process that sets them, so the state machine watches a node
  # the probe connected.
  defp watch(%{target: current} = data, result) do
    case probed_target(result) do
      %Target{connected: true} = target ->
        unless current.connected, do: :erlang.monitor_node(node_atom(target), true)
        %{data | target: target}

      _ ->
        data
    end
  end

  defp probed_target({:reached, target, _}), do: target
  defp probed_target({:connected, target}), do: target
  defp probed_target({:agent_failed, target, _}), do: target
  defp probed_target(_), do: nil

  defp probed(:booting, {:reached, target, info}, data), do: up(data, target, info)
  defp probed(:lost, {:reached, target, info}, data), do: up(data, target, info)

  defp probed(:booting, {:refused, reason}, data),
    do: {:next_state, :refused, %{data | reason: reason}}

  defp probed(:booting, {:connected, _}, data),
    do: {:keep_state, data, [{:state_timeout, @boot_poll, :poll}]}

  defp probed(:booting, {:agent_failed, _, error}, data) do
    data = agent_failed(data, error)
    {:keep_state, data, [{:state_timeout, backoff(data), :poll}]}
  end

  defp probed(:booting, {:unreachable, _}, data), do: check_alive_then_poll(data)

  defp probed(:lost, {:unreachable, false}, data), do: exited(data)

  defp probed(:lost, result, data) do
    data =
      case result do
        {:agent_failed, _, error} -> agent_failed(data, error)
        _ -> data
      end

    {:keep_state, data, [{:state_timeout, max(@lost_poll, backoff(data)), :poll}]}
  end

  # A probe whose result nobody waits for may still have connected, for example to a node
  # the user detached meanwhile. Unless that node is the one this state machine now holds,
  # it is let go.
  defp drop_probe(result, state, data) do
    with %Target{connected: true} = target <- probed_target(result),
         false <- state in [:booting, :up, :lost] and data.target.node == target.node do
      spawn(fn -> release(target) end)
    end
  end

  defp up(data, target, info) do
    if target.managed, do: remember(data, target)
    info = Map.put(info, :boot_ms, boot_ms(target))
    {:next_state, :up, %{data | target: target, info: info, agent_failures: 0}}
  end

  defp agent_failed(data, error) do
    if data.agent_failures == 0,
      do:
        Logger.warning(
          "node #{data.target.node} is connected but the agent failed: #{inspect(error)}"
        )

    %{data | agent_failures: data.agent_failures + 1}
  end

  # An agent that keeps failing is tried less and less often, up to every 5 s, so the user's
  # node is not asked to compile it 40 times a second.
  defp backoff(%{agent_failures: n}), do: backoff_ms(n)

  @doc false
  def backoff_ms(failures), do: min(@boot_poll * Integer.pow(2, min(failures, 10)), 5_000)

  defp boot_ms(%Target{managed: true, spawned_at: spawned} = target) when is_integer(spawned) do
    case Integer.parse(read(file(target, :ready))) do
      {ready, ""} when ready >= spawned -> ready - spawned
      _ -> nil
    end
  end

  defp boot_ms(_), do: nil

  ## Exit, stop, and cleanup

  defp exited(%{target: target} = data, exit \\ nil) do
    exit = exit || {exit_status(target), log_tail(target)}
    {:next_state, :exited, %{data | exit: exit, info: nil}}
  end

  # The wrapper writes the status a moment after the node's connection drops.
  defp exit_status(%Target{dir: nil}), do: nil
  defp exit_status(target), do: await_status(target, 0)

  defp await_status(target, waited) do
    case Integer.parse(String.trim(read(file(target, :status)))) do
      {status, ""} ->
        status

      _ when waited < 1_000 ->
        Process.sleep(50)
        await_status(target, waited + 50)

      _ ->
        nil
    end
  end

  defp log_tail(%Target{dir: nil}), do: []

  defp log_tail(target) do
    path = file(target, :log)

    case File.open(path, [:read, :binary]) do
      {:ok, io} ->
        {:ok, size} = :file.position(io, :eof)

        bytes =
          case :file.pread(io, max(size - @tail_bytes, 0), @tail_bytes) do
            {:ok, bytes} -> bytes
            _ -> ""
          end

        File.close(io)

        bytes
        |> String.split(~r/\r?\n/)
        |> then(&if size > @tail_bytes, do: tl(&1), else: &1)
        |> Enum.map(&(&1 |> String.replace_invalid() |> String.slice(0, @line_chars)))
        |> Enum.drop_while(&(&1 == ""))
        |> Enum.reverse()
        |> Enum.drop_while(&(&1 == ""))
        |> Enum.take(@tail_lines)
        |> Enum.reverse()

      {:error, _} ->
        []
    end
  end

  # Asks a managed node to stop and kills it after a grace period, or releases an attached
  # node, and tells `owner` once done. Runs apart from the state machine, which shows the
  # node stopping meanwhile, and reports even if a step fails, so the node never stays
  # stopping.
  defp stop_target(%Target{} = target, owner) do
    if node = existing_atom(target), do: :erlang.monitor_node(node, false)

    spawn(fn ->
      try do
        if target.managed, do: stop_managed(target), else: release(target)
      after
        send(owner, {:stopped, target.node})
      end
    end)
  end

  defp stop_managed(target) do
    node = node_atom(target)
    target = %{target | os_pid: target.os_pid || await_pid(target, 2_000)}
    if target.connected, do: :erpc.cast(node, :init, :stop, []), else: signal(target, "TERM")
    await_exit(target, @stop_grace)
    if alive?(target), do: signal(target, "KILL")
    await_exit(target, 1_000)
    :erlang.disconnect_node(node)
    remove_dir(target)
  end

  # Leaves an attached node as it was before Beamarium connected: no agent module and no
  # connection to this core.
  defp release(%Target{} = target) do
    node = existing_atom(target)

    if node in Node.list(:connected) do
      if not target.managed, do: Agent.remove(node)
      :erlang.disconnect_node(node)
    end

    :ok
  end

  # The wrapper writes the pid a moment after it starts the node.
  defp await_pid(target, left) do
    case read_pid(file(target, :pid)) do
      nil when left > 0 ->
        Process.sleep(50)
        await_pid(target, left - 50)

      pid ->
        pid
    end
  end

  defp await_exit(target, left) when left > 0 do
    if alive?(target) do
      Process.sleep(100)
      await_exit(target, left - 100)
    end
  end

  defp await_exit(_target, _left), do: :ok

  defp signal(target, signal) do
    if alive?(target),
      do: System.cmd("kill", ["-#{signal}", "#{target.os_pid}"], stderr_to_stdout: true)
  end

  # A managed node's pid counts only while it still runs this node, so a recycled pid is
  # never signalled. An attached node may run anywhere, so it counts while epmd lists it.
  defp alive?(%Target{managed: false, node: node}), do: registered?(node)

  defp alive?(%Target{os_pid: pid, node: node}) when is_integer(pid) do
    case System.cmd("ps", ["-o", "command=", "-p", "#{pid}"], stderr_to_stdout: true) do
      {out, 0} -> String.contains?(out, hd(String.split(node, "@")))
      _ -> false
    end
  end

  defp alive?(%Target{}), do: true

  defp remove_dir(%Target{dir: dir}) when is_binary(dir), do: File.rm_rf(dir)
  defp remove_dir(_), do: :ok

  ## Helpers

  defp shown(:stopped, _), do: %{state: :stopped}
  defp shown(:building, _), do: %{state: :building}

  defp shown(:build_failed, %{diagnostics: diagnostics}),
    do: %{state: :build_failed, diagnostics: Enum.take(diagnostics, 20)}

  defp shown(:stopping, %{target: t}), do: %{state: :stopping, node: t.node}
  defp shown(:booting, %{target: t}), do: %{state: :booting, node: t.node, managed: t.managed}

  defp shown(:up, %{target: t, info: info}) do
    %{
      state: :up,
      node: t.node,
      managed: t.managed,
      otp_release: info.otp_release,
      boot_ms: info.boot_ms
    }
  end

  defp shown(:lost, %{target: t, since_ms: since}),
    do: %{state: :lost, node: t.node, managed: t.managed, since_ms: since}

  defp shown(:exited, %{target: t, exit: {status, tail}}),
    do: %{state: :exited, node: t.node, status: status, log_tail: tail}

  defp shown(:refused, %{target: t, reason: reason}),
    do: %{state: :refused, node: t.node, reason: reason}

  defp ready?(target), do: File.exists?(file(target, :ready))
  defp file(%Target{dir: dir}, name), do: Path.join(dir, Atom.to_string(name))
  defp node_atom(%Target{node: node}), do: String.to_atom(node)

  # A node whose name never became an atom was never connected.
  defp existing_atom(%Target{node: node}) do
    String.to_existing_atom(node)
  rescue
    ArgumentError -> nil
  end

  defp read(path) do
    case File.read(path) do
      {:ok, text} -> text
      _ -> ""
    end
  end

  defp read_pid(path) do
    case Integer.parse(String.trim(read(path))) do
      {pid, ""} when pid > 0 -> pid
      _ -> nil
    end
  end

  # Unlinked, so a state machine that ends mid-probe does not cut the probe's `erl` off its
  # output, which makes that `erl` write a crash dump into the core's folder.
  defp resolve_toolchain(project) do
    parent = self()
    spawn(fn -> send(parent, {:toolchain, Toolchain.resolve(project).env}) end)
  end

  defp slug(project) do
    project |> Path.basename() |> String.downcase() |> String.replace(~r/[^a-z0-9_]/, "_")
  end

  defp random(n) do
    alphabet = ~c"abcdefghijklmnopqrstuvwxyz0123456789"

    for <<byte <- :crypto.strong_rand_bytes(n)>>,
      into: "",
      do: <<Enum.at(alphabet, rem(byte, 36))>>
  end

  defp now_ms, do: System.os_time(:millisecond)
end
