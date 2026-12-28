defmodule Beamarium.AssistantTools do
  @moduledoc """
  What the AI assistant can see and do on the project's running node, as MCP tools.

  A tool marked `read: true` only looks. The shell allows those without asking the user, and
  asks before each call of the others, which run code or change what the node does.
  """

  alias Beamarium.{Agent, ProjectNode, Tracing}

  # The most text one answer holds, so a huge state does not fill the conversation.
  @most 60_000

  @pid %{type: "string", description: "A pid as the other tools give it, such as <0.215.0>"}

  @tools [
    %{
      name: "node_status",
      read: true,
      description:
        "The open projects and whether each one's node is up. Call this first when a question is about the running system.",
      properties: %{},
      required: []
    },
    %{
      name: "list_processes",
      read: true,
      description:
        "The node's top processes by memory (bytes), mailbox (messages waiting) or reductions (work done).",
      properties: %{
        sort: %{type: "string", enum: ["memory", "mailbox", "reductions"]},
        limit: %{type: "integer", minimum: 1, maximum: 200}
      },
      required: ["sort"]
    },
    %{
      name: "process_detail",
      read: true,
      description:
        "One process: its state, links, monitors, mailbox size, current function and supervisor where known.",
      properties: %{pid: @pid},
      required: ["pid"]
    },
    %{
      name: "supervision_tree",
      read: true,
      description:
        "The supervision tree of one application, or of all of them, with each supervisor's strategy.",
      properties: %{app: %{type: "string", description: "An application name, such as my_app"}},
      required: []
    },
    %{
      name: "process_neighborhood",
      read: true,
      description: "The processes linked to or monitoring a process, up to `depth` steps away.",
      properties: %{pid: @pid, depth: %{type: "integer", minimum: 1, maximum: 3}},
      required: ["pid"]
    },
    %{
      name: "module_docs",
      read: true,
      description:
        "Documentation of a module, or of one of its functions, from the exact version the node runs. Needs Elixir on the node. Write Elixir modules as Enum, Erlang ones as lists.",
      properties: %{module: %{type: "string"}, function: %{type: "string"}},
      required: ["module"]
    },
    %{
      name: "recent_calls",
      read: true,
      description:
        "The latest calls, returns, exceptions and sends that traced functions made, oldest first. Empty until a function is traced.",
      properties: %{limit: %{type: "integer", minimum: 1, maximum: 200}},
      required: []
    },
    %{
      name: "trace_function",
      read: false,
      description:
        "Starts tracing the function at a line of a saved source file, or ends its trace if it has one. Its calls then show in recent_calls and in the Trace tab. Tracing slows a busy function, so end it when done.",
      properties: %{
        file: %{type: "string", description: "Absolute path of the source file"},
        line: %{type: "integer", minimum: 1}
      },
      required: ["file", "line"]
    },
    %{
      name: "evaluate",
      read: false,
      description:
        "Evaluates Elixir or Erlang code on the running node, in the same session as the Console, so variables are shared with the user. Real side effects happen.",
      properties: %{
        language: %{type: "string", enum: ["elixir", "erlang"]},
        code: %{type: "string"}
      },
      required: ["language", "code"]
    }
  ]

  @project %{
    type: "string",
    description: "The project's folder. Needed only when more than one project is open."
  }

  @doc "The tools as `tools/list` gives them."
  def list do
    for tool <- @tools do
      %{
        name: tool.name,
        description: tool.description,
        annotations: %{readOnlyHint: tool.read},
        inputSchema: %{
          type: "object",
          properties: Map.put(tool.properties, :project, @project),
          required: tool.required
        }
      }
    end
  end

  @doc "Runs the tool `name`. The text is what the assistant reads."
  @spec call(String.t(), map()) :: {:ok, String.t()} | {:error, String.t()}
  def call(name, args) do
    args = readable_pid(args)

    case Enum.find(@tools, &(&1.name == name)) do
      nil ->
        {:error, "There is no tool #{name}"}

      tool ->
        with :ok <- check(tool, args), {:ok, result} <- run(name, args), do: {:ok, text(result)}
    end
  end

  # A model sometimes writes a pid as it would in HTML.
  defp readable_pid(%{"pid" => pid} = args) when is_binary(pid),
    do: %{args | "pid" => pid |> String.replace("&lt;", "<") |> String.replace("&gt;", ">")}

  defp readable_pid(args), do: args

  defp check(tool, args) do
    given = Map.take(args, Enum.map(tool.properties, fn {key, _} -> Atom.to_string(key) end))

    cond do
      missing = Enum.find(tool.required, &(not is_map_key(given, &1))) ->
        {:error, "#{tool.name} needs #{missing}"}

      bad =
          Enum.find(given, fn {key, value} ->
            not fits?(tool.properties[String.to_existing_atom(key)], value)
          end) ->
        {:error, "#{elem(bad, 0)} has a value #{tool.name} does not take"}

      true ->
        :ok
    end
  end

  defp fits?(%{enum: values}, value), do: value in values

  defp fits?(%{type: "integer"} = schema, value),
    do:
      is_integer(value) and value >= schema.minimum and value <= Map.get(schema, :maximum, value)

  defp fits?(%{type: "string"}, value), do: is_binary(value)

  defp run("node_status", _) do
    {:ok,
     for project <- projects() do
       case ProjectNode.target(project) do
         {:ok, node} -> %{project: project, state: "up", node: node}
         :error -> %{project: project, state: "not up", hint: hint()}
       end
     end}
  end

  defp run("recent_calls", args) do
    with {:ok, project} <- project(args),
         do: {:ok, project |> Tracing.recent() |> Enum.take(-Map.get(args, "limit", 100))}
  end

  defp run(name, args) do
    with {:ok, project} <- project(args), {:ok, node} <- target(project) do
      on(name, node, project, args)
    end
    |> case do
      {:ok, _} = ok -> ok
      {:error, message} when is_binary(message) -> {:error, message}
      {:error, reason} -> {:error, "The node did not answer: #{inspect(reason, limit: 5)}"}
    end
  end

  defp on("list_processes", node, _, %{"sort" => sort} = args),
    do: Agent.procs(node, String.to_existing_atom(sort), Map.get(args, "limit", 30))

  defp on("process_detail", node, _, %{"pid" => pid}), do: Agent.proc_detail(node, pid)

  defp on("supervision_tree", node, _, args),
    do: Agent.tree(node, args["app"], 50, %{})

  defp on("process_neighborhood", node, _, %{"pid" => pid} = args),
    do: Agent.neighborhood(node, pid, Map.get(args, "depth", 1))

  defp on("module_docs", node, _, %{"module" => module} = args),
    do: Agent.docs(node, module, args["function"])

  defp on("evaluate", node, _, %{"language" => language, "code" => code}),
    do: Agent.eval(node, String.to_existing_atom(language), code)

  defp on("trace_function", node, project, %{"file" => file, "line" => line}) do
    with {:ok, points} <- Agent.trace_toggle(node, file, Path.relative_to(file, project), line) do
      Tracing.watch(project, Atom.to_string(node), Process.whereis(Beamarium.ProtocolServer))
      {:ok, %{traced: points}}
    end
  end

  defp projects,
    do:
      Registry.select(Beamarium.ProjectNodes, [
        {{:"$1", :_, :_}, [{:is_binary, :"$1"}], [:"$1"]}
      ])
      |> Enum.sort()

  defp project(args) do
    case {args["project"], projects()} do
      {nil, [project]} ->
        {:ok, project}

      {_, []} ->
        {:error, "No Mix or rebar3 project is open"}

      {nil, several} ->
        {:error, "Several projects are open. Name one as project: #{Enum.join(several, ", ")}"}

      {named, all} ->
        if named in all, do: {:ok, named}, else: {:error, "#{named} is not an open project"}
    end
  end

  defp target(project) do
    with :error <- ProjectNode.target(project), do: {:error, "The node is not up. #{hint()}"}
  end

  defp hint, do: "The user can start it with Start in the Runtime panel."

  defp text(result) when is_binary(result), do: cut(result)
  defp text(result), do: result |> plain() |> JSON.encode!() |> cut()

  defp plain(%_{} = struct), do: struct |> Map.from_struct() |> plain()
  defp plain(%{} = map), do: Map.new(map, fn {key, value} -> {key, plain(value)} end)
  defp plain(list) when is_list(list), do: Enum.map(list, &plain/1)
  defp plain(value), do: value

  defp cut(text) do
    if String.length(text) > @most,
      do: String.slice(text, 0, @most) <> "\n(cut here: the answer was longer)",
      else: text
  end
end
