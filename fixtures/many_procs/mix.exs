defmodule ManyProcs.MixProject do
  use Mix.Project

  def project do
    [app: :many_procs, version: "0.1.0", elixir: "~> 1.20", deps: []]
  end

  def application do
    [extra_applications: [:logger], mod: {ManyProcs.Application, []}]
  end
end
