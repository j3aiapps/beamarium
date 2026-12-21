defmodule Beamarium.ApplicationTest do
  use ExUnit.Case, async: false

  @names ~w(PATH RELEASE_ROOT RELEASE_COOKIE ROOTDIR BINDIR EMU PROGNAME)

  setup do
    before = Map.new(@names, &{&1, System.get_env(&1)})

    on_exit(fn ->
      for {name, value} <- before,
          do: if(value, do: System.put_env(name, value), else: System.delete_env(name))
    end)
  end

  test "as a release, the core's children do not inherit where the release's Erlang lives" do
    path = System.get_env("PATH")
    System.put_env(Map.new(@names -- ["PATH"], &{&1, "/app/core"}))
    System.put_env("PATH", "/app/core/erts-17/bin:/app/core/bin:/app/core-other:" <> path)
    Beamarium.Application.forget_release_env()

    assert Enum.filter(@names -- ["PATH"], &System.get_env/1) == []
    assert System.get_env("PATH") == "/app/core-other:" <> path
    assert {"", 0} = System.cmd("sh", ["-c", "printf %s \"$ROOTDIR$RELEASE_COOKIE\""])
  end

  test "outside a release, the environment stays as it is" do
    System.delete_env("RELEASE_ROOT")
    System.put_env("ROOTDIR", "/elsewhere")
    Beamarium.Application.forget_release_env()
    assert System.get_env("ROOTDIR") == "/elsewhere"
  end
end
