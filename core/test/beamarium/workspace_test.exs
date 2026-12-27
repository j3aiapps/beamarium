defmodule Beamarium.WorkspaceTest do
  use ExUnit.Case, async: true

  alias Beamarium.Protocol.Project
  alias Beamarium.Workspace

  @fixtures Path.expand("../../../fixtures", __DIR__)

  for {dir, kind} <- [toy_mix: :mix, toy_umbrella: :umbrella, toy_rebar3: :rebar3] do
    test "#{dir} is one #{kind} project" do
      root = Path.join(@fixtures, unquote(to_string(dir)))
      assert [%Project{kind: unquote(kind), path: ^root}] = Workspace.detect(root)
    end
  end

  test "an umbrella's apps come back as absolute paths" do
    root = Path.join(@fixtures, "toy_umbrella")

    assert Workspace.detect(root) == [
             %Project{kind: :umbrella, path: root, apps: [Path.join(root, "apps/toy_app")]}
           ]
  end

  test "a folder with no project file has no projects" do
    assert Workspace.detect(Path.join(@fixtures, "no_project")) == []
  end

  @tag :tmp_dir
  test "apps_path in a comment does not make an umbrella", %{tmp_dir: root} do
    File.write!(Path.join(root, "mix.exs"), """
    defmodule Toy.MixProject do
      use Mix.Project
      # Not an umbrella, so no apps_path: "apps" here.
      def project, do: [app: :toy, version: "0.1.0"]
    end
    """)

    assert Workspace.detect(root) == [%Project{kind: :mix, path: root, apps: []}]
  end

  @tag :tmp_dir
  test "a one-line project list with apps_path is an umbrella", %{tmp_dir: root} do
    File.write!(Path.join(root, "mix.exs"), """
    defmodule Toy.MixProject do
      use Mix.Project
      def project, do: [apps_path: "apps", version: "0.1.0"]
    end
    """)

    assert Workspace.detect(root) == [%Project{kind: :umbrella, path: root, apps: []}]
  end

  @tag :tmp_dir
  test "apps_path inside a string does not make an umbrella", %{tmp_dir: root} do
    File.write!(Path.join(root, "mix.exs"), ~S'''
    defmodule Toy.MixProject do
      use Mix.Project
      @moduledoc """
      apps_path: is how umbrellas are declared.
      """
      def project, do: [app: :toy, version: "0.1.0"]
    end
    ''')

    assert Workspace.detect(root) == [%Project{kind: :mix, path: root, apps: []}]
  end
end
