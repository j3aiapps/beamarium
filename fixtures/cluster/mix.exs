defmodule Cluster.MixProject do
  use Mix.Project

  def project do
    [app: :cluster, version: "0.1.0", elixir: "~> 1.20", deps: []]
  end

  def application do
    [extra_applications: [:logger], mod: {Cluster.Application, []}]
  end
end
