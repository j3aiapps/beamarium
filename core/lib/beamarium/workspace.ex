defmodule Beamarium.Workspace do
  @moduledoc "Finds the Mix and rebar3 projects in a workspace folder."

  alias Beamarium.Protocol.Project
  alias Beamarium.Workspace.Detect

  # Project files deeper than this are not looked for. An umbrella app's `src/*.app.src` is
  # three folders down.
  @max_depth 4
  # Stops the walk in a huge folder. Project files sit near the top, so a cut listing still
  # finds them.
  @max_entries 20_000
  # `test` and `priv` hold fixture and template projects; each found project starts its own
  # language servers, so those must not count.
  @skip ~w(.git _build deps node_modules _checkouts .elixir_ls .expert .beamarium cover doc test priv)

  def detect(root) do
    root
    |> listing()
    |> Detect.detect()
    |> Enum.map(fn project ->
      %Project{
        kind: project.kind,
        path: absolute(root, project.path),
        apps: Enum.map(project.apps, &absolute(root, &1))
      }
    end)
  end

  @doc "Each project file under `root`, relative to it, with the contents of each `mix.exs`."
  def listing(root) do
    {files, _budget} = walk(root, "", 0, @max_entries)
    Map.new(files)
  end

  defp walk(_root, _rel, _depth, budget) when budget <= 0, do: {[], 0}

  defp walk(root, rel, depth, budget) do
    case File.ls(Path.join(root, rel)) do
      {:ok, names} ->
        names
        |> Enum.sort()
        |> Enum.reduce({[], budget - length(names)}, fn name, {acc, budget} ->
          path = if rel == "", do: name, else: Path.join(rel, name)
          full = Path.join(root, path)

          cond do
            project_file?(name) and File.regular?(full) ->
              {[{path, contents(name, full)} | acc], budget}

            depth < @max_depth and name not in @skip and dir?(full) ->
              {files, budget} = walk(root, path, depth + 1, budget)
              {files ++ acc, budget}

            true ->
              {acc, budget}
          end
        end)

      {:error, _} ->
        {[], budget}
    end
  end

  defp project_file?(name),
    do: name in ["mix.exs", "rebar.config"] or String.ends_with?(name, ".app.src")

  defp contents("mix.exs", full) do
    case File.read(full) do
      {:ok, source} -> source
      {:error, _} -> ""
    end
  end

  defp contents(_name, _full), do: nil

  # A symlinked folder is not followed, so a link back up the tree cannot loop.
  defp dir?(full), do: match?({:ok, %File.Stat{type: :directory}}, File.lstat(full))

  defp absolute(root, "."), do: root
  defp absolute(root, path), do: Path.join(root, path)
end
