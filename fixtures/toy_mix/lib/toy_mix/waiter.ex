defmodule ToyMix.Waiter do
  @moduledoc """
  A process that waits in a `receive` inside this module's own code, so a reload of this
  module leaves it running the old code until it is killed.
  """

  def start do
    spawn(fn ->
      Process.register(self(), __MODULE__)
      wait()
    end)
  end

  defp wait do
    receive do
      {:ping, from} ->
        send(from, :pong)
        wait()
    end
  end
end
