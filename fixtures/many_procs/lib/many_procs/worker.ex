defmodule ManyProcs.Worker do
  @moduledoc "Holds a little state of a size that varies by worker, so sorting by memory is visible."
  use GenServer

  def start_link(n), do: GenServer.start_link(__MODULE__, n)

  @impl true
  def init(n),
    do: {:ok, %{n: n, data: :binary.copy("x", rem(n, 97) * 4) |> :binary.bin_to_list()}}
end
