defmodule Cluster.Watcher do
  @moduledoc "Monitors `Cluster.Worker`, and the worker that replaces it after a restart."
  use GenServer

  def start_link(_), do: GenServer.start_link(__MODULE__, nil, name: __MODULE__)

  @impl true
  def init(nil), do: {:ok, watch()}

  @impl true
  def handle_info({:DOWN, ref, :process, _, _}, ref) do
    Process.send_after(self(), :watch, 100)
    {:noreply, nil}
  end

  def handle_info(:watch, nil), do: {:noreply, watch()}

  # By pid, not by name, so the process info lists the worker's pid among the monitors.
  defp watch do
    case Process.whereis(Cluster.Worker) do
      nil ->
        Process.send_after(self(), :watch, 100)
        nil

      pid ->
        Process.monitor(pid)
    end
  end
end
