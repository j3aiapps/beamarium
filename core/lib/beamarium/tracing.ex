defmodule Beamarium.Tracing do
  @moduledoc """
  Takes the calls that traced functions see from each project's node, and sends them to
  `notify` as `{:tracing, %TraceEvents{}}`.

  A poller per project takes them every 250 ms while the node has a trace. It ends when
  the node has none left, or when the node does not answer. A take returns at most
  500 calls, so a burst reaches the shell in parts. The latest calls of each project stay
  here for the assistant to read.
  """
  use GenServer

  alias Beamarium.Agent
  alias Beamarium.Protocol.TraceEvents

  @every_ms 250
  @limit 500
  @kept 200

  def start_link(_), do: GenServer.start_link(__MODULE__, nil, name: __MODULE__)

  @doc "The node of `project` has traces, so its calls are taken until it has none."
  def watch(project, node, notify),
    do: GenServer.cast(__MODULE__, {:watch, project, node, notify})

  @impl true
  def init(nil) do
    :ets.new(__MODULE__, [:named_table, :public])
    {:ok, %{}}
  end

  @doc "The latest calls that `project`'s traced functions saw, the oldest first."
  def recent(project) do
    case :ets.lookup(__MODULE__, project) do
      [{_, events}] -> events
      [] -> []
    end
  end

  # project => {pid, node}
  @impl true
  def handle_cast({:watch, project, node, notify}, pollers) do
    case pollers do
      %{^project => {_, ^node}} ->
        {:noreply, pollers}

      _ ->
        with %{^project => {old, _}} <- pollers, do: Process.exit(old, :kill)
        {pid, _} = spawn_monitor(fn -> poll(project, node, notify, nil) end)
        {:noreply, Map.put(pollers, project, {pid, node})}
    end
  end

  @impl true
  def handle_info({:DOWN, _, :process, pid, _}, pollers) do
    {:noreply, Map.reject(pollers, fn {_, {p, _}} -> p == pid end)}
  end

  defp poll(project, node_name, notify, last) do
    with {:ok, target} <- Beamarium.ProjectNode.target(project),
         true <- Atom.to_string(target) == node_name,
         {:ok, taken} <- Agent.trace_take(target, @limit) do
      %{points: points, events: events, dropped: dropped, notice: notice} = taken

      if events != [],
        do: :ets.insert(__MODULE__, {project, Enum.take(recent(project) ++ events, -@kept)})

      if events != [] or dropped > 0 or notice != nil or points != last do
        send(
          notify,
          {:tracing, struct!(TraceEvents, Map.merge(taken, %{project: project, node: node_name}))}
        )
      end

      if points != [] or events != [] do
        Process.sleep(@every_ms)
        poll(project, node_name, notify, points)
      end
    else
      _ ->
        message = %TraceEvents{
          project: project,
          node: node_name,
          points: [],
          events: [],
          dropped: 0,
          notice: "The node stopped, so tracing ended."
        }

        send(notify, {:tracing, message})
    end
  end
end
