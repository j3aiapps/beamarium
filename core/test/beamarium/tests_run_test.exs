defmodule Beamarium.TestsRunTest do
  use ExUnit.Case, async: false

  import Beamarium.NodeCase

  alias Beamarium.Protocol.Tested
  alias Beamarium.Tests

  @moduletag timeout: 180_000

  setup do
    {root, project} = compiled_copy("toy_mix")
    on_exit(fn -> File.rm_rf!(root) end)

    File.write!(Path.join(project, "test/more_test.exs"), """
    defmodule ToyMix.MoreTest do
      use ExUnit.Case

      test "two is three" do
        x = 1 + 1
        assert x == 3
      end

      @tag :skip
      test "later" do
      end
    end
    """)

    open(root, project)
    %{project: project}
  end

  test "a mix test run reports each test's result", %{project: project} do
    Tests.run(%{id: 1, project: project, file: nil, line: nil, failed: false}, self())
    assert_receive {:tests, %Tested{id: 1, status: 2, error: nil, results: results}}, 120_000

    by_name = Map.new(results, &{&1.name, &1})
    assert map_size(by_name) == 4
    more = Path.join(project, "test/more_test.exs")

    assert %{outcome: :failed, module: "ToyMix.MoreTest", file: ^more, line: 4, failed_at: 6} =
             by_name["test two is three"]

    assert by_name["test two is three"].message =~ "Assertion with == failed"
    assert by_name["test two is three"].message =~ "left:  2"
    assert %{outcome: :skipped, message: nil} = by_name["test later"]
    assert %{outcome: :passed} = by_name["test greets the world"]
    assert %{outcome: :passed} = by_name["doctest ToyMix.hello/0 (1)"]

    assert_received {:tests, %{text: "$ mix test\n"}}
  end

  test "a run of one test reports only that test", %{project: project} do
    file = Path.join(project, "test/more_test.exs")
    Tests.run(%{id: 2, project: project, file: file, line: 4, failed: false}, self())
    assert_receive {:tests, %Tested{id: 2, status: 2, results: results}}, 120_000

    assert Enum.sort(Enum.map(results, &{&1.name, &1.outcome})) == [
             {"test later", :excluded},
             {"test two is three", :failed}
           ]
  end

  test "a run of the failed tests runs only those that failed last time", %{project: project} do
    Tests.run(%{id: 4, project: project, file: nil, line: nil, failed: false}, self())
    assert_receive {:tests, %Tested{id: 4, status: 2}}, 120_000

    Tests.run(%{id: 5, project: project, file: nil, line: nil, failed: true}, self())
    assert_receive {:tests, %Tested{id: 5, status: 2, results: results}}, 120_000
    assert Enum.map(results, &{&1.name, &1.outcome}) == [{"test two is three", :failed}]
    assert_received {:tests, %{id: 5, text: "$ mix test --failed\n"}}
  end

  test "an umbrella's results name their files from the project's folder" do
    {root, project} = compiled_copy("toy_umbrella")
    on_exit(fn -> File.rm_rf!(root) end)
    open(root, project, :umbrella)

    Tests.run(%{id: 3, project: project, file: nil, line: nil, failed: false}, self())
    assert_receive {:tests, %Tested{id: 3, error: nil, results: [_ | _] = results}}, 120_000

    for %{file: file} <- results do
      assert String.starts_with?(file, Path.join(project, "apps/")), file
      assert File.exists?(file)
    end
  end

  test "lines that are not results are left out" do
    path = Path.join(System.tmp_dir!(), "bm-results-#{System.unique_integer([:positive])}")
    on_exit(fn -> File.rm(path) end)

    good = %{
      module: "M",
      name: "test a",
      file: nil,
      line: nil,
      outcome: :passed,
      us: 3,
      message: nil,
      failed_at: nil
    }

    lines = [
      good,
      %{good | outcome: :exploded},
      %{good | us: -1},
      {:not, :a, :map}
    ]

    text =
      Enum.map_join(lines, "\n", &Base.encode64(:erlang.term_to_binary(&1))) <> "\nnot base64!\n"

    File.write!(path, text)
    assert Tests.read_results(path, "/p") == [good]
    assert Tests.read_results(path <> ".missing", "/p") == nil

    File.write!(path, Base.encode64(:erlang.term_to_binary(%{good | file: "test/a_test.exs"})))
    assert [%{file: "/p/test/a_test.exs"}] = Tests.read_results(path, "/p")
  end
end
