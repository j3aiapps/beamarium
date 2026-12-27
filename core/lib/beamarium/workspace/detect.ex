defmodule Beamarium.Workspace.Detect do
  @moduledoc """
  Turns a folder listing into projects. Pure, so every layout is a table test.

  A listing maps each project file's path relative to the workspace root to its contents.
  Only `mix.exs` needs its contents; `rebar.config` and `*.app.src` map to `nil`.

  A `mix.exs` is a project unless it is an app of an umbrella. A `rebar.config` is a project
  unless it sits in another rebar3 project's `apps/` folder. So a Mix project nested in a
  rebar3 repository is a project of its own.
  """

  @type listing :: %{optional(String.t()) => String.t() | nil}
  @type project :: %{kind: :mix | :umbrella | :rebar3, path: String.t(), apps: [String.t()]}

  @spec detect(listing) :: [project]
  def detect(listing) do
    files = Map.keys(listing)
    mix_dirs = for file <- files, Path.basename(file) == "mix.exs", do: Path.dirname(file)
    rebar_dirs = for file <- files, Path.basename(file) == "rebar.config", do: Path.dirname(file)

    umbrellas =
      for dir <- mix_dirs,
          apps_path = apps_path(listing[join(dir, "mix.exs")]),
          into: %{},
          do: {dir, join(dir, apps_path)}

    umbrella_apps = for dir <- mix_dirs, Path.dirname(dir) in Map.values(umbrellas), do: dir
    rebar_apps = for dir <- rebar_dirs, parent <- rebar_dirs, rebar_app?(dir, parent), do: dir

    mix =
      for dir <- mix_dirs, dir not in umbrella_apps do
        case umbrellas do
          %{^dir => apps_dir} ->
            apps = for app <- umbrella_apps, Path.dirname(app) == apps_dir, do: app
            %{kind: :umbrella, path: dir, apps: Enum.sort(apps)}

          _ ->
            %{kind: :mix, path: dir, apps: []}
        end
      end

    rebar3 =
      for dir <- rebar_dirs, dir not in rebar_apps do
        %{kind: :rebar3, path: dir, apps: rebar3_apps(files, dir)}
      end

    Enum.sort_by(mix ++ rebar3, &{&1.path, &1.kind == :rebar3})
  end

  # The apps of a rebar3 project are the folders under `apps/` or `lib/` that hold a
  # `src/*.app.src`. A project with none is a single app, which needs no grouping.
  defp rebar3_apps(files, dir) do
    files
    |> Enum.filter(&String.ends_with?(&1, ".app.src"))
    |> Enum.map(&(&1 |> Path.dirname() |> Path.dirname()))
    |> Enum.filter(&(Path.dirname(&1) in [join(dir, "apps"), join(dir, "lib")]))
    |> Enum.uniq()
    |> Enum.sort()
  end

  defp rebar_app?(dir, parent),
    do: dir != parent and Path.dirname(dir) in [join(parent, "apps"), join(parent, "lib")]

  defp join(".", path), do: path
  defp join(dir, path), do: Path.join(dir, path)

  # Parses mix.exs without evaluating it. Comments and strings are not keyword pairs, so only
  # a real `apps_path:` key counts. A path that is not a literal string falls back to "apps".
  defp apps_path(nil), do: nil

  defp apps_path(source) do
    case Code.string_to_quoted(source) do
      {:ok, ast} ->
        {_, found} =
          Macro.prewalk(ast, nil, fn
            {:apps_path, value} = node, nil -> {node, literal_path(value)}
            node, found -> {node, found}
          end)

        found

      {:error, _} ->
        nil
    end
  end

  defp literal_path(value) when is_binary(value),
    do: value |> String.trim_leading("./") |> Path.relative()

  defp literal_path(_), do: "apps"
end
