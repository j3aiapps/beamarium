defmodule Beamarium.Protocol do
  @moduledoc """
  The core's side of the messages that `beamarium-protocol` defines in Rust.

  Frames carry one JSON object whose `type` names the message. Encoding sorts object keys,
  so the bytes match the Rust encoder and the fixtures in `protocol/fixtures`.
  """

  defmodule Hello do
    @moduledoc false
    @enforce_keys [:os_pid]
    defstruct [:os_pid]
  end

  defmodule OpenWorkspace do
    @moduledoc false
    @enforce_keys [:id, :root]
    defstruct [:id, :root]
  end

  defmodule Workspace do
    @moduledoc false
    @enforce_keys [:id, :root, :projects]
    defstruct [:id, :root, :projects]
  end

  defmodule ToolchainEnv do
    @moduledoc false
    @enforce_keys [:id, :project]
    defstruct [:id, :project]
  end

  defmodule Toolchain do
    @moduledoc false
    @enforce_keys [:id, :project, :env, :otp_major]
    defstruct [:id, :project, :env, :otp_major]
  end

  defmodule Project do
    @moduledoc false
    @enforce_keys [:kind, :path, :apps]
    defstruct [:kind, :path, :apps]
  end

  @kinds %{"mix" => :mix, "umbrella" => :umbrella, "rebar3" => :rebar3}

  # The node messages, as a table: each type's struct and its fields' wire types. A node
  # state is a map with an atom `:state` and that state's fields.
  @severities %{"error" => :error, "warning" => :warning, "info" => :info}

  @diagnostic [
    file: :string,
    line: {:nullable, :int},
    column: {:nullable, :int},
    severity: {:enum, @severities},
    message: :string
  ]

  @node_states %{
    "stopped" => [],
    "building" => [],
    "build_failed" => [diagnostics: {:list, {:map, @diagnostic}}],
    "stopping" => [node: :string],
    "booting" => [node: :string, managed: :bool],
    "up" => [node: :string, managed: :bool, otp_release: :string, boot_ms: {:nullable, :int}],
    "lost" => [node: :string, managed: :bool, since_ms: :int],
    "exited" => [node: :string, status: {:nullable, :int}, log_tail: {:list, :string}],
    "refused" => [node: :string, reason: :string]
  }

  @proc_row [
    pid: :string,
    name: :string,
    current: :string,
    memory: :int,
    mailbox: :int,
    reductions: :int
  ]

  @proc_info @proc_row ++
               [
                 status: :string,
                 initial_call: :string,
                 links: {:list, :string},
                 monitors: {:list, :string},
                 state: {:nullable, :string},
                 state_note: {:nullable, :string},
                 actions: {:list, :string},
                 confirm: {:nullable, :string}
               ]

  @proc_actions %{
    "kill" => :kill,
    "gc" => :gc,
    "suspend" => :suspend,
    "resume" => :resume,
    "restart" => :restart
  }

  @langs %{"elixir" => :elixir, "erlang" => :erlang}

  @completion [
    label: :string,
    kind:
      {:enum,
       %{
         "variable" => :variable,
         "function" => :function,
         "macro" => :macro,
         "module" => :module,
         "field" => :field
       }},
    detail: :string
  ]
  @sorts %{"memory" => :memory, "mailbox" => :mailbox, "reductions" => :reductions}

  @views %{
    "cluster" => [],
    "tree" => [
      app: {:nullable, :string},
      page_size: :int,
      shown: {:list, {:map, [supervisor: :string, count: :int]}}
    ],
    "neighborhood" => [pid: :string, depth: :int]
  }

  @vertex_infos %{
    "node" => [
      role: {:enum, %{"target" => :target, "peer" => :peer}},
      otp_release: {:nullable, :string},
      procs: {:nullable, :int},
      memory: {:nullable, :int}
    ],
    "supervisor" => [strategy: {:nullable, :string}, children: :int],
    "worker" => [mailbox: :int],
    "group" => [supervisor: :string, shown: :int, hidden: :int],
    "process" => [mailbox: {:nullable, :int}, hidden: :int]
  }

  @vertex [
    id: :string,
    label: :string,
    rank: :int,
    pid: {:nullable, :string},
    info: {:tagged, :kind, @vertex_infos}
  ]

  @edge_kinds %{
    "distribution" => :distribution,
    "supervises" => :supervises,
    "link" => :link,
    "monitor" => :monitor
  }

  @edge [from: :string, to: :string, kind: {:enum, @edge_kinds}]

  @graph [vertices: {:list, {:map, @vertex}}, edges: {:list, {:map, @edge}}]

  @graph_diff [
    added: {:list, {:map, @vertex}},
    changed: {:list, {:map, @vertex}},
    removed: {:list, :string},
    restarted: {:list, :string},
    edges_added: {:list, {:map, @edge}},
    edges_removed: {:list, {:map, @edge}}
  ]

  @saved [path: :string, version: :int]

  @build_states %{
    "running" => [],
    "ok" => [ms: :int, diagnostics: {:list, {:map, @diagnostic}}],
    "failed" => [ms: :int, diagnostics: {:list, {:map, @diagnostic}}]
  }

  @old_code_procs {:list, {:map, [pid: :string, name: :string]}}

  @trace_point [module: :string, function: :string, arity: :int, file: :string, line: :int]

  @test_outcomes %{
    "passed" => :passed,
    "failed" => :failed,
    "skipped" => :skipped,
    "excluded" => :excluded,
    "invalid" => :invalid
  }

  @test_result [
    module: :string,
    name: :string,
    file: {:nullable, :string},
    line: {:nullable, :int},
    outcome: {:enum, @test_outcomes},
    us: :int,
    message: {:nullable, :string},
    failed_at: {:nullable, :int}
  ]

  @trace_event [
    pid: :string,
    name: :string,
    kind:
      {:enum, %{"call" => :call, "return" => :return, "exception" => :exception, "send" => :send}},
    module: :string,
    function: :string,
    arity: :int,
    depth: :int,
    at_us: :int,
    text: :string,
    to: {:nullable, :string}
  ]

  @module_reloads %{
    "loaded" => [module: :string],
    "blocked" => [module: :string, procs: @old_code_procs, loaded: :bool],
    "still_blocked" => [module: :string, procs: @old_code_procs],
    "failed" => [module: :string, reason: :string]
  }

  @messages %{
    "saved" => {Saved, [project: :string, path: :string, version: :int]},
    "kill_old_code" =>
      {KillOldCode, [project: :string, node: :string, module: :string, pids: {:list, :string}]},
    "build" =>
      {Build,
       [
         project: :string,
         saved: {:nullable, {:map, @saved}},
         build: {:tagged, :state, @build_states}
       ]},
    "reload" =>
      {Reload,
       [
         project: :string,
         node: :string,
         saved: {:nullable, {:map, @saved}},
         ms: :int,
         modules: {:list, {:tagged, :result, @module_reloads}},
         error: {:nullable, :string}
       ]},
    "node_start" => {NodeStart, [id: :int, project: :string, flags: {:list, :string}]},
    "node_attach" => {NodeAttach, [id: :int, project: :string, name: :string, cookie: :string]},
    "node_stop" => {NodeStop, [id: :int, project: :string]},
    "procs" =>
      {Procs, [id: :int, project: :string, node: :string, sort: {:enum, @sorts}, limit: :int]},
    "eval" =>
      {Eval, [id: :int, project: :string, node: :string, lang: {:enum, @langs}, code: :string]},
    "complete" =>
      {Complete,
       [id: :int, project: :string, node: :string, lang: {:enum, @langs}, code: :string]},
    "completed" =>
      {Completed,
       [
         id: :int,
         project: :string,
         node: :string,
         size: :int,
         items: {:list, {:map, @completion}},
         error: {:nullable, :string}
       ]},
    "eval_stop" => {EvalStop, [project: :string, node: :string]},
    "build_project" => {BuildProject, [project: :string]},
    "trace_toggle" =>
      {TraceToggle, [id: :int, project: :string, node: :string, file: :string, line: :int]},
    "trace_clear" => {TraceClear, [project: :string, node: :string]},
    "traced" =>
      {Traced,
       [
         id: :int,
         project: :string,
         node: :string,
         points: {:list, {:map, @trace_point}},
         error: {:nullable, :string}
       ]},
    "trace_events" =>
      {TraceEvents,
       [
         project: :string,
         node: :string,
         points: {:list, {:map, @trace_point}},
         events: {:list, {:map, @trace_event}},
         dropped: :int,
         notice: {:nullable, :string}
       ]},
    "test" =>
      {Test,
       [
         id: :int,
         project: :string,
         file: {:nullable, :string},
         line: {:nullable, :int},
         failed: :bool
       ]},
    "test_stop" => {TestStop, [project: :string]},
    "test_output" => {TestOutput, [id: :int, text: :string]},
    "tested" =>
      {Tested,
       [
         id: :int,
         project: :string,
         status: {:nullable, :int},
         ms: :int,
         error: {:nullable, :string},
         results: {:nullable, {:list, {:map, @test_result}}}
       ]},
    "expand" =>
      {Expand,
       [id: :int, project: :string, node: :string, text: :string, line: :int, column: :int]},
    "expanded" =>
      {Expanded,
       [
         id: :int,
         project: :string,
         node: :string,
         name: :string,
         once: :string,
         full: :string,
         error: {:nullable, :string}
       ]},
    "evaluated" =>
      {Evaluated,
       [
         id: :int,
         project: :string,
         node: :string,
         output: :string,
         value: {:nullable, :string},
         error: {:nullable, :string}
       ]},
    "proc_detail" => {ProcDetail, [id: :int, project: :string, node: :string, pid: :string]},
    "proc_act" =>
      {ProcAct,
       [
         id: :int,
         project: :string,
         node: :string,
         pid: :string,
         action: {:enum, @proc_actions}
       ]},
    "proc_acted" =>
      {ProcActed,
       [
         id: :int,
         project: :string,
         node: :string,
         pid: :string,
         action: {:enum, @proc_actions},
         note: {:nullable, :string},
         select: {:nullable, :string},
         error: {:nullable, :string}
       ]},
    "node" => {Node, [project: :string, state: {:tagged, :state, @node_states}]},
    "proc_list" =>
      {ProcList,
       [
         id: :int,
         project: :string,
         node: :string,
         sort: {:enum, @sorts},
         total: :int,
         rows: {:list, {:map, @proc_row}},
         error: {:nullable, :string}
       ]},
    "proc_view" =>
      {ProcView,
       [
         id: :int,
         project: :string,
         node: :string,
         pid: :string,
         detail: {:nullable, {:map, @proc_info}},
         error: {:nullable, :string}
       ]},
    "subscribe" =>
      {Subscribe, [sub: :int, project: :string, node: :string, view: {:tagged, :view, @views}]},
    "unsubscribe" => {Unsubscribe, [sub: :int]},
    "snapshot" => {Snapshot, [sub: :int, seq: :int, cost_us: :int, graph: {:map, @graph}]},
    "diff" => {Diff, [sub: :int, seq: :int, cost_us: :int, diff: {:map, @graph_diff}]},
    "ended" => {Ended, [sub: :int, reason: :string]}
  }

  @doc "Whether `term` is a graph that `encode/1` can send, as the agent builds it."
  def graph?(term), do: shaped?(term, {:map, @graph})

  for {type, {module, fields}} <- @messages do
    keys = Keyword.keys(fields)

    defmodule Module.concat(__MODULE__, module) do
      @moduledoc false
      @enforce_keys keys
      defstruct keys
      def __type__, do: unquote(type)
    end
  end

  def decode(binary) do
    with {:ok, map} <- JSON.decode(binary) do
      from_map(map)
    end
  end

  def encode(message), do: JSON.encode!(to_map(message), &encode_sorted/2)

  defp from_map(%{"type" => "hello", "os_pid" => pid}) when is_integer(pid),
    do: {:ok, %Hello{os_pid: pid}}

  defp from_map(%{"type" => "open_workspace", "id" => id, "root" => root})
       when is_integer(id) and is_binary(root),
       do: {:ok, %OpenWorkspace{id: id, root: root}}

  defp from_map(%{"type" => "workspace", "id" => id, "root" => root, "projects" => projects})
       when is_integer(id) and is_binary(root) and is_list(projects) do
    parsed = Enum.map(projects, &project/1)

    if Enum.all?(parsed, &is_struct(&1, Project)),
      do: {:ok, %Workspace{id: id, root: root, projects: parsed}},
      else: {:error, {:bad_message, projects}}
  end

  defp from_map(%{"type" => "toolchain_env", "id" => id, "project" => project})
       when is_integer(id) and is_binary(project),
       do: {:ok, %ToolchainEnv{id: id, project: project}}

  defp from_map(%{
         "type" => "toolchain",
         "id" => id,
         "project" => project,
         "env" => env,
         "otp_major" => otp_major
       })
       when is_integer(id) and is_binary(project) and is_map(env) and
              (is_nil(otp_major) or otp_major in 0..255) do
    if Enum.all?(env, fn {k, v} -> is_binary(k) and is_binary(v) end),
      do: {:ok, %Toolchain{id: id, project: project, env: env, otp_major: otp_major}},
      else: {:error, {:bad_message, env}}
  end

  defp from_map(%{"type" => type} = map) when is_map_key(@messages, type) do
    {module, fields} = Map.fetch!(@messages, type)

    case fields(map, fields) do
      {:ok, values} -> {:ok, struct!(Module.concat(__MODULE__, module), values)}
      :error -> {:error, {:bad_message, map}}
    end
  end

  defp from_map(other), do: {:error, {:bad_message, other}}

  defp fields(map, fields) do
    Enum.reduce_while(fields, {:ok, []}, fn {key, type}, {:ok, acc} ->
      case value(Map.fetch(map, Atom.to_string(key)), type) do
        {:ok, value} -> {:cont, {:ok, [{key, value} | acc]}}
        :error -> {:halt, :error}
      end
    end)
  end

  defp value({:ok, v}, :int) when is_integer(v) and v >= 0, do: {:ok, v}
  defp value({:ok, v}, :string) when is_binary(v), do: {:ok, v}
  defp value({:ok, v}, :bool) when is_boolean(v), do: {:ok, v}
  defp value({:ok, nil}, {:nullable, _}), do: {:ok, nil}
  defp value(found, {:nullable, type}), do: value(found, type)
  defp value({:ok, v}, {:enum, values}) when is_map_key(values, v), do: {:ok, values[v]}

  defp value({:ok, list}, {:list, type}) when is_list(list) do
    Enum.reduce_while(Enum.reverse(list), {:ok, []}, fn item, {:ok, acc} ->
      case value({:ok, item}, type) do
        {:ok, v} -> {:cont, {:ok, [v | acc]}}
        :error -> {:halt, :error}
      end
    end)
  end

  defp value({:ok, %{} = map}, {:map, fields}) do
    with {:ok, values} <- fields(map, fields), do: {:ok, Map.new(values)}
  end

  defp value({:ok, %{} = map}, {:tagged, tag, variants}) do
    with {:ok, name} when is_map_key(variants, name) <- Map.fetch(map, Atom.to_string(tag)),
         {:ok, values} <- fields(map, Map.fetch!(variants, name)) do
      {:ok, Map.new([{tag, String.to_atom(name)} | values])}
    else
      _ -> :error
    end
  end

  defp value(_, _), do: :error

  defp shaped?(v, :int), do: is_integer(v) and v >= 0
  defp shaped?(v, :string), do: is_binary(v)
  defp shaped?(nil, {:nullable, _}), do: true
  defp shaped?(v, {:nullable, type}), do: shaped?(v, type)
  defp shaped?(v, {:enum, values}), do: v in Map.values(values)
  defp shaped?(list, {:list, type}) when is_list(list), do: Enum.all?(list, &shaped?(&1, type))

  defp shaped?(%{} = map, {:map, fields}),
    do: Enum.all?(fields, fn {key, type} -> shaped?(Map.get(map, key, :missing), type) end)

  defp shaped?(%{} = map, {:tagged, tag, variants}) do
    with name when is_atom(name) <- Map.get(map, tag),
         {:ok, fields} <- Map.fetch(variants, Atom.to_string(name)) do
      shaped?(map, {:map, fields})
    else
      _ -> false
    end
  end

  defp shaped?(_, _), do: false

  defp wire(v, {:nullable, _}) when is_nil(v), do: nil
  defp wire(v, {:nullable, type}), do: wire(v, type)
  defp wire(v, {:enum, values}), do: Enum.find_value(values, fn {k, a} -> a == v && k end)
  defp wire(list, {:list, type}), do: Enum.map(list, &wire(&1, type))
  defp wire(map, {:map, fields}), do: wire_fields(map, fields)

  defp wire(%{} = map, {:tagged, tag, variants}) do
    name = Atom.to_string(Map.fetch!(map, tag))
    Map.put(wire_fields(map, Map.fetch!(variants, name)), Atom.to_string(tag), name)
  end

  defp wire(v, _scalar), do: v

  defp wire_fields(map, fields),
    do:
      Map.new(fields, fn {key, type} ->
        {Atom.to_string(key), wire(Map.fetch!(map, key), type)}
      end)

  defp project(%{"kind" => kind, "path" => path, "apps" => apps} = project)
       when is_map_key(@kinds, kind) and is_binary(path) and is_list(apps) do
    if Enum.all?(apps, &is_binary/1),
      do: %Project{kind: Map.fetch!(@kinds, kind), path: path, apps: apps},
      else: project
  end

  defp project(other), do: other

  defp to_map(%Hello{os_pid: pid}), do: %{"type" => "hello", "os_pid" => pid}

  defp to_map(%OpenWorkspace{id: id, root: root}),
    do: %{"type" => "open_workspace", "id" => id, "root" => root}

  defp to_map(%Workspace{id: id, root: root, projects: projects}) do
    %{
      "type" => "workspace",
      "id" => id,
      "root" => root,
      "projects" =>
        Enum.map(
          projects,
          &%{"kind" => Atom.to_string(&1.kind), "path" => &1.path, "apps" => &1.apps}
        )
    }
  end

  defp to_map(%ToolchainEnv{id: id, project: project}),
    do: %{"type" => "toolchain_env", "id" => id, "project" => project}

  defp to_map(%Toolchain{id: id, project: project, env: env, otp_major: otp_major}) do
    %{
      "type" => "toolchain",
      "id" => id,
      "project" => project,
      "env" => env,
      "otp_major" => otp_major
    }
  end

  defp to_map(%module{} = message) do
    type = module.__type__()
    {_, fields} = Map.fetch!(@messages, type)
    Map.put(wire_fields(Map.from_struct(message), fields), "type", type)
  end

  defp encode_sorted(map, encoder) when is_map(map) and not is_struct(map),
    do: :json.encode_key_value_list(Enum.sort(Map.to_list(map)), encoder)

  defp encode_sorted(term, encoder), do: JSON.protocol_encode(term, encoder)
end
