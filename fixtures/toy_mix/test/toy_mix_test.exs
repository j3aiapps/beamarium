defmodule ToyMixTest do
  use ExUnit.Case
  doctest ToyMix

  test "greets the world" do
    assert ToyMix.hello() == :world
  end
end
