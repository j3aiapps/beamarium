defmodule ToyApp.Application do
  @moduledoc false
  use Application

  @impl true
  def start(_type, _args) do
    Supervisor.start_link([ToyApp.Counter], strategy: :one_for_one, name: ToyApp.Supervisor)
  end
end
