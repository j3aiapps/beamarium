defmodule ToyMix.Application do
  @moduledoc false
  use Application

  @impl true
  def start(_type, _args) do
    ToyMix.Waiter.start()
    Supervisor.start_link([ToyMix.Counter], strategy: :one_for_one, name: ToyMix.Supervisor)
  end
end
