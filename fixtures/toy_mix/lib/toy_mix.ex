defmodule ToyMix do
  @moduledoc """
  Documentation for `ToyMix`.
  """

  @doc """
  Hello world.

  ## Examples

      iex> ToyMix.hello()
      :world

  """
  def hello do
    :world
  end

  def bump_counter, do: ToyMix.Counter.bump()
end
