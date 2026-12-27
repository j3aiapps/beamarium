defmodule ManyProcs.Application do
  @moduledoc false
  use Application

  @workers 10_000

  @impl true
  def start(_type, _args) do
    children = [{DynamicSupervisor, name: ManyProcs.Workers, strategy: :one_for_one}]

    {:ok, sup} =
      Supervisor.start_link(children, strategy: :one_for_one, name: ManyProcs.Supervisor)

    for n <- 1..@workers do
      {:ok, _} = DynamicSupervisor.start_child(ManyProcs.Workers, {ManyProcs.Worker, n})
    end

    {:ok, sup}
  end
end
