defmodule Beamarium.ProtocolServer do
  @moduledoc """
  Owns the shell's socket. The core lives exactly as long as this connection.
  """
  use GenServer
  require Logger

  alias Beamarium.{Agent, Build, ProjectNode, Projects, Protocol, Toolchain, Topology, Workspace}

  alias Beamarium.Protocol.{
    Hello,
    KillOldCode,
    NodeAttach,
    NodeStart,
    NodeStop,
    OpenWorkspace,
    ProcAct,
    ProcDetail,
    Complete,
    Eval,
    EvalStop,
    Expand,
    Procs,
    Saved,
    Subscribe,
    ToolchainEnv,
    Unsubscribe
  }

  def start_link(path), do: GenServer.start_link(__MODULE__, path, name: __MODULE__)

  @impl true
  def init(path) do
    {:ok, socket} = :gen_tcp.connect({:local, path}, 0, [:binary, packet: 4, active: true])
    :ok = :gen_tcp.send(socket, Protocol.encode(%Hello{os_pid: String.to_integer(System.pid())}))
    {:ok, socket}
  end

  @impl true
  def handle_info({:tcp, socket, frame}, socket) do
    case Protocol.decode(frame) do
      {:ok, %OpenWorkspace{root: root} = request} ->
        %Protocol.Workspace{projects: projects} = reply = handle(request)
        _ = :gen_tcp.send(socket, Protocol.encode(reply))
        Projects.open(root, projects, self())

      {:ok, %NodeStart{project: project, flags: flags}} ->
        ProjectNode.start(project, flags)

      {:ok, %NodeAttach{project: project, name: name, cookie: cookie}} ->
        ProjectNode.attach(project, name, cookie)

      {:ok, %NodeStop{project: project}} ->
        ProjectNode.stop(project)

      {:ok, %Saved{project: project, path: path, version: version}} ->
        Build.saved(project, path, version)

      {:ok, %KillOldCode{project: project, node: node, module: module, pids: pids}} ->
        Build.kill_old_code(project, node, module, pids)

      {:ok, %Protocol.BuildProject{project: project}} ->
        Build.build(project)

      {:ok, %Protocol.Test{} = request} ->
        Beamarium.Tests.run(request, self())

      {:ok, %Protocol.TestStop{project: project}} ->
        Beamarium.Tests.stop(project)

      # Finding the function reads the module's debug info, which takes a moment.
      {:ok, %Protocol.TraceToggle{} = request} ->
        server = self()

        Task.start(fn ->
          :gen_tcp.send(socket, Protocol.encode(toggle_trace(request, server)))
        end)

      {:ok, %Protocol.TraceClear{project: project, node: node}} ->
        Task.start(fn -> on_node(project, node, &Agent.trace_clear/1) end)

      {:ok, %Subscribe{} = request} ->
        Topology.subscribe(request, self())

      {:ok, %Unsubscribe{sub: sub}} ->
        Topology.unsubscribe(sub)

      # A node answers in milliseconds, but a busy one can take seconds, so other requests
      # do not wait. The shell keeps at most one of each in flight.
      {:ok, %request_type{} = request} when request_type in [Procs, ProcDetail, ProcAct, Complete] ->
        Task.start(fn -> :gen_tcp.send(socket, Protocol.encode(handle(request))) end)

      # An evaluation runs as long as its code does.
      {:ok, %Eval{} = request} ->
        Task.start(fn -> :gen_tcp.send(socket, Protocol.encode(handle(request))) end)

      # A macro runs the project's own code, which can take long.
      {:ok, %Expand{} = request} ->
        Task.start(fn -> :gen_tcp.send(socket, Protocol.encode(handle(request))) end)

      {:ok, %EvalStop{project: project, node: node}} ->
        Task.start(fn ->
          on_node(project, node, &with(:ok <- Agent.eval_stop(&1), do: {:ok, nil}))
        end)

      # Resolving runs mise and erl, which take a few hundred ms, so it does not hold up
      # other requests.
      {:ok, %ToolchainEnv{} = request} ->
        Task.start(fn -> :gen_tcp.send(socket, Protocol.encode(handle(request))) end)

      {:ok, other} ->
        Logger.warning("dropped message the shell should not send: #{inspect(other)}")

      {:error, reason} ->
        Logger.warning("dropped frame: #{inspect(reason)}")
    end

    {:noreply, socket}
  end

  def handle_info({:node_state, project, state}, socket) do
    send_checked(socket, %Protocol.Node{project: project, state: state})
    {:noreply, socket}
  end

  def handle_info({:build, message}, socket) do
    send_checked(socket, message)
    {:noreply, socket}
  end

  def handle_info({:tracing, message}, socket) do
    send_checked(socket, message)
    {:noreply, socket}
  end

  def handle_info({:tests, message}, socket) do
    send_checked(socket, message)
    {:noreply, socket}
  end

  def handle_info({:topology, message}, socket) do
    send_checked(socket, message)
    {:noreply, socket}
  end

  def handle_info({:tcp_closed, socket}, socket) do
    System.stop(0)
    {:noreply, socket}
  end

  # A message the codec refuses is logged, not sent, so it never takes the connection down.
  defp send_checked(socket, message) do
    _ = :gen_tcp.send(socket, Protocol.encode(message))
  rescue
    e -> Logger.error("cannot send #{inspect(message, limit: 20)}: #{Exception.message(e)}")
  end

  defp handle(%OpenWorkspace{id: id, root: root}),
    do: %Protocol.Workspace{id: id, root: root, projects: Workspace.detect(root)}

  defp handle(%Procs{id: id, project: project, node: node, sort: sort, limit: limit}) do
    reply = %Protocol.ProcList{
      id: id,
      project: project,
      node: node,
      sort: sort,
      total: 0,
      rows: [],
      error: nil
    }

    case on_node(project, node, &Agent.procs(&1, sort, limit)) do
      {:ok, %{total: total, rows: rows}} -> %{reply | total: total, rows: rows}
      {:error, message} -> %{reply | error: message}
    end
  end

  defp handle(%ProcDetail{id: id, project: project, node: node, pid: pid}) do
    reply = %Protocol.ProcView{
      id: id,
      project: project,
      node: node,
      pid: pid,
      detail: nil,
      error: nil
    }

    case on_node(project, node, &Agent.proc_detail(&1, pid)) do
      {:ok, detail} -> %{reply | detail: detail}
      {:error, message} -> %{reply | error: message}
    end
  end

  defp handle(%ProcAct{id: id, project: project, node: node, pid: pid, action: action}) do
    reply = %Protocol.ProcActed{
      id: id,
      project: project,
      node: node,
      pid: pid,
      action: action,
      note: nil,
      select: nil,
      error: nil
    }

    case on_node(project, node, &Agent.proc_act(&1, pid, action)) do
      {:ok, %{note: note, select: select}} -> %{reply | note: note, select: select}
      {:error, message} -> %{reply | error: message}
    end
  end

  defp handle(%Expand{id: id, project: project, node: node} = request) do
    reply = %Protocol.Expanded{
      id: id,
      project: project,
      node: node,
      name: "",
      once: "",
      full: "",
      error: nil
    }

    %{text: text, line: line, column: column} = request

    case on_node(project, node, &Agent.expand(&1, text, line, column)) do
      {:ok, result} -> struct!(reply, result)
      {:error, message} -> %{reply | error: message}
    end
  end

  defp handle(%Complete{id: id, project: project, node: node, lang: lang, code: code}) do
    reply = %Protocol.Completed{
      id: id,
      project: project,
      node: node,
      size: 0,
      items: [],
      error: nil
    }

    case on_node(project, node, &Agent.complete(&1, lang, code)) do
      {:ok, result} -> struct!(reply, result)
      {:error, message} -> %{reply | error: message}
    end
  end

  defp handle(%Eval{id: id, project: project, node: node, lang: lang, code: code}) do
    reply = %Protocol.Evaluated{
      id: id,
      project: project,
      node: node,
      output: "",
      value: nil,
      error: nil
    }

    case on_node(project, node, &Agent.eval(&1, lang, code)) do
      {:ok, result} -> struct!(reply, result)
      {:error, message} -> %{reply | error: message}
    end
  end

  defp handle(%ToolchainEnv{id: id, project: project}) do
    %{env: env, otp_major: otp_major} = Toolchain.resolve(project)
    %Protocol.Toolchain{id: id, project: project, env: env, otp_major: otp_major}
  end

  # Runs `call` only while `node` is still the project's node that is up, so a request made
  # before a restart never reaches the node that replaced it.
  defp on_node(project, node, call) do
    with {:ok, target} <- ProjectNode.target(project),
         true <- Atom.to_string(target) == node,
         {:ok, _} = ok <- call.(target) do
      ok
    else
      {:error, reason} when is_binary(reason) -> {:error, reason}
      {:error, reason} -> {:error, "The node did not answer: #{inspect(reason, limit: 5)}"}
      _ -> {:error, "The node is not up"}
    end
  end

  defp toggle_trace(%Protocol.TraceToggle{} = request, server) do
    %{id: id, project: project, node: node, file: file, line: line} = request
    reply = %Protocol.Traced{id: id, project: project, node: node, points: [], error: nil}
    rel = Path.relative_to(file, project)

    case on_node(project, node, &Agent.trace_toggle(&1, file, rel, line)) do
      {:ok, points} ->
        Beamarium.Tracing.watch(project, node, server)
        %{reply | points: points}

      {:error, message} ->
        %{reply | error: message}
    end
  end
end
