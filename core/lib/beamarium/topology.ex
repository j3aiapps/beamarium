defmodule Beamarium.Topology do
  @moduledoc """
  Owns every diagram subscription. Each one polls its node once a second through a
  short-lived probe, and sends `notify` a snapshot first and a diff after every poll, as
  `{:topology, message}`. This process never calls the network: a probe does, and a result
  whose ref is not its subscription's current probe is dropped.

  A subscription has exactly one of a probe in flight or a timer armed. The next poll is
  armed when the last one answers, so polls never overlap and a slow node is polled less
  often, never more.
  """
  use GenServer

  alias Beamarium.{Agent, ProjectNode, Protocol}
  alias Beamarium.Protocol.{Ended, Snapshot, Subscribe}
  alias Beamarium.Topology.Diff

  @every 1_000

  defmodule Sub do
    @moduledoc false
    @enforce_keys [:request, :notify, :watch]
    defstruct [:request, :notify, :watch, :probe, :timer, seq: 0, last: nil, pages: %{}]
  end

  def start_link(_), do: GenServer.start_link(__MODULE__, :ok, name: __MODULE__)

  @doc "Starts subscription `request.sub`, replacing any with the same id."
  @spec subscribe(%Subscribe{}, pid()) :: :ok
  def subscribe(%Subscribe{} = request, notify),
    do: GenServer.cast(__MODULE__, {:subscribe, request, notify})

  @doc "Ends subscription `sub`. An unknown one is ignored."
  @spec unsubscribe(non_neg_integer()) :: :ok
  def unsubscribe(sub), do: GenServer.cast(__MODULE__, {:unsubscribe, sub})

  @impl true
  def init(:ok), do: {:ok, %{}}

  @impl true
  def handle_cast({:subscribe, %Subscribe{sub: id} = request, notify}, subs) do
    sub = %Sub{request: request, notify: notify, watch: Process.monitor(notify)}
    {:noreply, Map.put(drop(subs, id), id, poll(sub))}
  end

  def handle_cast({:unsubscribe, id}, subs), do: {:noreply, drop(subs, id)}

  @impl true
  def handle_info({:tick, id, ref}, subs) do
    case subs do
      %{^id => %Sub{timer: ^ref} = sub} -> {:noreply, %{subs | id => poll(sub)}}
      _ -> {:noreply, subs}
    end
  end

  def handle_info({:polled, id, ref, result}, subs) do
    case subs do
      %{^id => %Sub{probe: ^ref} = sub} -> {:noreply, applied(subs, sub, result)}
      _ -> {:noreply, subs}
    end
  end

  def handle_info({:DOWN, watch, :process, _, _}, subs),
    do: {:noreply, Map.reject(subs, fn {_, sub} -> sub.watch == watch end)}

  defp drop(subs, id) do
    case Map.pop(subs, id) do
      {%Sub{watch: watch}, subs} ->
        Process.demonitor(watch, [:flush])
        subs

      {nil, subs} ->
        subs
    end
  end

  # The probe is linked, so it ends with this process. It never raises, so this process
  # never ends with it.
  defp poll(%Sub{request: request, pages: pages} = sub) do
    ref = make_ref()
    owner = self()
    spawn_link(fn -> send(owner, {:polled, request.sub, ref, probe(request, pages)}) end)
    %{sub | probe: ref, timer: nil}
  end

  # `{:ok, polled}`, `{:ended, reason}` when the view cannot go on, or `{:error, reason}`
  # for a failure worth another try.
  defp probe(%Subscribe{project: project, node: node, view: view}, pages) do
    with {:ok, target} <- ProjectNode.target(project),
         true <- Atom.to_string(target) == node do
      case fetch(target, view, pages) do
        {:error, reason} when is_binary(reason) -> {:ended, reason}
        result -> result
      end
    else
      _ -> {:ended, "The node is not up"}
    end
  catch
    kind, reason -> {:error, {kind, reason}}
  end

  defp fetch(target, %{view: :cluster}, _pages), do: Agent.cluster(target, [node()])

  defp fetch(target, %{view: :tree, app: app, page_size: page_size, shown: shown}, pages),
    do: Agent.tree(target, app, page_size, Map.new(shown, &{&1.supervisor, &1.count}), pages)

  defp fetch(target, %{view: :neighborhood, pid: pid, depth: depth}, _pages),
    do: Agent.neighborhood(target, pid, depth |> max(1) |> min(2))

  defp applied(subs, %Sub{request: %{sub: id}} = sub, result) do
    case result do
      {:ok, %{graph: graph, cost_us: cost_us, pages: pages}} ->
        message =
          if sub.last == nil,
            do: %Snapshot{sub: id, seq: 1, cost_us: cost_us, graph: graph},
            else: %Protocol.Diff{
              sub: id,
              seq: sub.seq + 1,
              cost_us: cost_us,
              diff: Diff.diff(sub.last, graph)
            }

        send(sub.notify, {:topology, message})
        %{subs | id => arm(%{sub | seq: message.seq, last: graph, pages: pages})}

      {:ended, reason} ->
        send(sub.notify, {:topology, %Ended{sub: id, reason: reason}})
        drop(subs, id)

      # The shell shows a view that stops getting diffs as not updating.
      {:error, _} ->
        %{subs | id => arm(sub)}
    end
  end

  defp arm(%Sub{request: %{sub: id}} = sub) do
    ref = make_ref()
    Process.send_after(self(), {:tick, id, ref}, @every)
    %{sub | probe: nil, timer: ref}
  end
end
