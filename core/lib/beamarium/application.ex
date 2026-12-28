defmodule Beamarium.Application do
  @moduledoc false
  use Application

  @impl true
  def start(_type, _args) do
    forget_release_env()

    children =
      case System.get_env("BEAMARIUM_SOCKET") do
        nil ->
          [Beamarium.Projects, Beamarium.Topology, Beamarium.Tests, Beamarium.Tracing]

        path ->
          [
            Beamarium.Projects,
            Beamarium.Topology,
            Beamarium.Tests,
            Beamarium.Tracing,
            {Beamarium.ToolServer, Path.join(Path.dirname(path), "tools.sock")},
            {Beamarium.ProtocolServer, path}
          ]
      end

    # The core has no purpose without its shell connection, so a ProtocolServer crash ends
    # the app, and a permanent app takes the VM down with it.
    Supervisor.start_link(children,
      strategy: :one_for_one,
      max_restarts: 0,
      name: Beamarium.Supervisor
    )
  end

  @release_env ~w(BINDIR EMU PROGNAME ROOTDIR)

  @doc false
  # A release's start scripts put its own Erlang first on the PATH and say where it lives,
  # and every program the core starts would inherit that: a project's `erl` would be the
  # app's, which cannot boot. So when the core runs as a release, it takes its folders off
  # the PATH and forgets those variables, its cookie among them.
  def forget_release_env do
    if root = System.get_env("RELEASE_ROOT") do
      path =
        System.get_env("PATH", "")
        |> String.split(":")
        |> Enum.reject(&(&1 == root or String.starts_with?(&1, root <> "/")))
        |> Enum.join(":")

      System.put_env("PATH", path)

      for {name, _} <- System.get_env(),
          name in @release_env or String.starts_with?(name, "RELEASE_"),
          do: System.delete_env(name)
    end

    :ok
  end
end
