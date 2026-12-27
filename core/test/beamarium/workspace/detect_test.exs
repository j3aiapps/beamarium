defmodule Beamarium.Workspace.DetectTest do
  use ExUnit.Case, async: true

  alias Beamarium.Workspace
  alias Beamarium.Workspace.Detect

  @fixtures Path.expand("../../../../fixtures", __DIR__)

  @mix """
  defmodule Toy.MixProject do
    use Mix.Project
    def project, do: [app: :toy, version: "0.1.0"]
  end
  """

  @umbrella """
  defmodule Toy.Umbrella do
    use Mix.Project
    def project, do: [apps_path: "apps", version: "0.1.0"]
  end
  """

  defp fixture(name), do: name |> then(&Path.join(@fixtures, &1)) |> Workspace.listing()

  test "toy_mix is one Mix project with no app grouping" do
    assert Detect.detect(fixture("toy_mix")) == [%{kind: :mix, path: ".", apps: []}]
  end

  test "toy_umbrella is one umbrella whose app is not a project of its own" do
    assert Detect.detect(fixture("toy_umbrella")) == [
             %{kind: :umbrella, path: ".", apps: ["apps/toy_app"]}
           ]
  end

  test "toy_rebar3 is one rebar3 project with a single app" do
    assert Detect.detect(fixture("toy_rebar3")) == [%{kind: :rebar3, path: ".", apps: []}]
  end

  test "a Mix project nested in a rebar3 repository is a project of its own" do
    listing = %{
      "rebar.config" => nil,
      "apps/core/src/core.app.src" => nil,
      "apps/web/src/web.app.src" => nil,
      "apps/web/rebar.config" => nil,
      "tools/admin/mix.exs" => @mix
    }

    assert Detect.detect(listing) == [
             %{kind: :rebar3, path: ".", apps: ["apps/core", "apps/web"]},
             %{kind: :mix, path: "tools/admin", apps: []}
           ]
  end

  test "an umbrella's apps_path decides which Mix projects are its apps" do
    listing = %{
      "mix.exs" => String.replace(@umbrella, ~s("apps"), ~s("./services")),
      "services/a/mix.exs" => @mix,
      "services/b/mix.exs" => @mix,
      "apps/stray/mix.exs" => @mix
    }

    assert Detect.detect(listing) == [
             %{kind: :umbrella, path: ".", apps: ["services/a", "services/b"]},
             %{kind: :mix, path: "apps/stray", apps: []}
           ]
  end

  test "apps_path in a comment or a string does not make an umbrella" do
    for source <- [
          ~s(# apps_path: "apps"\n) <> @mix,
          String.replace(@mix, "use Mix.Project", ~s(@doc "apps_path: x"\n  use Mix.Project))
        ] do
      assert Detect.detect(%{"mix.exs" => source}) == [%{kind: :mix, path: ".", apps: []}]
    end
  end

  test "a folder with both mix.exs and rebar.config is both kinds" do
    assert Detect.detect(%{"mix.exs" => @mix, "rebar.config" => nil}) == [
             %{kind: :mix, path: ".", apps: []},
             %{kind: :rebar3, path: ".", apps: []}
           ]
  end

  test "an empty listing has no projects" do
    assert Detect.detect(%{}) == []
    assert Detect.detect(fixture("no_project")) == []
  end

  @tag :tmp_dir
  test "the walk skips deps, _build, and fixture folders and lists contents only for mix.exs",
       %{tmp_dir: root} do
    for path <-
          ~w(deps/dep/mix.exs _build/x/mix.exs test/fixtures/p/mix.exs priv/t/mix.exs lib/mix.exs rebar.config) do
      File.mkdir_p!(Path.dirname(Path.join(root, path)))
      File.write!(Path.join(root, path), @mix)
    end

    assert Workspace.listing(root) == %{"lib/mix.exs" => @mix, "rebar.config" => nil}
  end
end
