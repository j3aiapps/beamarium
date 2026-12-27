defmodule Cluster.Application do
  @moduledoc false
  use Application

  @impl true
  def start(_type, _args) do
    Supervisor.start_link([Cluster.Worker, Cluster.Watcher],
      strategy: :one_for_one,
      name: Cluster.Supervisor
    )
  end
end
