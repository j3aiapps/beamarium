defmodule Beamarium.Projects do
  @moduledoc """
  One `Beamarium.ProjectNode` and one `Beamarium.Build` per project, found by project path.
  """
  require Logger

  alias Beamarium.{Build, ProjectNode}

  def child_spec(_) do
    %{
      id: __MODULE__,
      type: :supervisor,
      start: {Supervisor, :start_link, [children(), [strategy: :rest_for_one]]}
    }
  end

  defp children do
    [
      Beamarium.NodeRegistry,
      {Registry, keys: :unique, name: Beamarium.ProjectNodes},
      {DynamicSupervisor, name: __MODULE__.Supervisor, strategy: :one_for_one}
    ]
  end

  @doc """
  Starts a `ProjectNode` and a `Build` for each project that has none, and has every
  project's node and build send their events to `notify`.
  """
  def open(root, projects, notify) do
    for %{path: path, kind: kind} <- projects, module <- [Build, ProjectNode] do
      opts = [root: root, project: path, kind: kind, notify: notify]

      case DynamicSupervisor.start_child(__MODULE__.Supervisor, {module, opts}) do
        {:ok, _} -> :ok
        {:error, {:already_started, _}} -> module.announce(path, notify)
        {:error, reason} -> Logger.error("no #{inspect(module)} for #{path}: #{inspect(reason)}")
      end
    end

    :ok
  end
end
