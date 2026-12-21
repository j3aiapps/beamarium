defmodule Beamarium.MixProject do
  use Mix.Project

  def project do
    [
      app: :beamarium_core,
      version: "0.1.0",
      elixir: "~> 1.20",
      start_permanent: true,
      deps: [],
      releases: [
        beamarium_core: [include_executables_for: [:unix], include_erts: true]
      ]
    ]
  end

  def application do
    [
      extra_applications: [:logger, :crypto],
      mod: {Beamarium.Application, []}
    ]
  end
end
