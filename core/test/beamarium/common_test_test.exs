defmodule Beamarium.CommonTestTest do
  use ExUnit.Case, async: false

  import Beamarium.NodeCase

  alias Beamarium.Protocol.Tested
  alias Beamarium.Tests
  alias Beamarium.Tests.CommonTest

  @moduletag timeout: 180_000

  @suite """
  -module(counter_SUITE).
  -export([all/0, init_per_suite/1, end_per_suite/1, adds/1, breaks/1, skips/1]).

  all() -> [adds, breaks, skips].

  init_per_suite(Config) -> Config.
  end_per_suite(_Config) -> ok.

  adds(_Config) ->
      2 = 1 + 1.

  breaks(_Config) ->
      X = 1 + 1,
      X = 3.

  skips(_Config) ->
      {skip, "not yet"}.
  """

  @log """
  === Suite started at 2026-12-18 17:12:29
  =cases         3
  =case          counter_SUITE:init_per_suite
  =result        ok
  =elapsed       0.000010s
  =case          counter_SUITE:adds
  =result        ok
  =elapsed       0.000002s
  =case          counter_SUITE:breaks
  =result        failed: {{badmatch,2},
                          [{counter_SUITE,breaks,1,
                               [{file,"test/counter_SUITE.erl"},{line,14}]},
                           {test_server,ts_tc,3,[{file,"test_server.erl"},{line,1799}]}]}, [{counter_SUITE,
                                                                            breaks,
                                                                            14},
                                                                           {test_server,
                                                                            ts_tc,
                                                                            1799}]
  =elapsed       0.000001s
  === *** FAILED test case 2 of 3 ***
  =case          counter_SUITE:skips
  =result        skipped: "not yet"
  =elapsed       0.000000s
  =case          ct_framework:init_per_group
  =group_props   [{name,g},{suite,other_SUITE}]
  =result        failed: {error,timeout}, [{other_SUITE,init_per_group,3}]
  =elapsed       5.000000s
  """

  test "a suite log becomes one result per case, with where each failed" do
    assert [adds, breaks, skips, group] = CommonTest.parse(@log)

    assert %{module: "counter_SUITE", name: "adds", outcome: :passed, us: 2} = adds

    assert %{name: "breaks", outcome: :failed, failed_at: 14, message: "{badmatch,2}"} =
             breaks

    assert %{name: "skips", outcome: :skipped, message: nil} = skips

    assert %{module: "other_SUITE", name: "init_per_group", outcome: :invalid, us: 5_000_000} =
             group

    assert group.message == "{error,timeout}"
  end

  describe "a rebar3 project with a suite" do
    setup do
      root = Path.join(System.tmp_dir!(), "bm-ct-#{System.unique_integer([:positive])}")
      project = Path.join(root, "toy_rebar3")
      File.mkdir_p!(root)
      File.cp_r!(Path.expand("../../../fixtures/toy_rebar3", __DIR__), project)
      File.rm_rf!(Path.join(project, "_build"))
      File.mkdir_p!(Path.join(project, "test"))
      File.write!(Path.join(project, "test/counter_SUITE.erl"), @suite)
      on_exit(fn -> File.rm_rf!(root) end)
      open(root, project, :rebar3)
      %{project: project, suite: Path.join(project, "test/counter_SUITE.erl")}
    end

    test "a whole run runs EUnit, then the suite, and reports each case",
         %{project: project, suite: suite} do
      run(project, 1, %{file: nil, line: nil, failed: false})

      assert_receive {:tests, %Tested{id: 1, status: status, error: nil, results: results}},
                     120_000

      assert status != 0
      assert_received {:tests, %{id: 1, text: "$ rebar3 eunit\n"}}
      assert_received {:tests, %{id: 1, text: "$ rebar3 ct\n"}}

      assert Enum.map(results, &{&1.name, &1.outcome}) ==
               [{"adds", :passed}, {"breaks", :failed}, {"skips", :skipped}]

      assert %{file: ^suite, line: 12, failed_at: 14, message: "{badmatch,3}"} =
               Enum.at(results, 1)
    end

    test "the case at a line runs alone, and a failed run runs only what failed",
         %{project: project, suite: suite} do
      run(project, 2, %{file: suite, line: 9, failed: false})
      assert_receive {:tests, %Tested{id: 2, status: 0, results: [%{name: "adds"}]}}, 120_000
      assert_received {:tests, %{text: "$ rebar3 ct --suite=test/counter_SUITE --case=adds\n"}}

      assert Tests.steps(:rebar3, project, %{failed: true}) ==
               {:error, "No Common Test case failed in the last run."}

      run(project, 3, %{file: suite, line: nil, failed: false})
      assert_receive {:tests, %Tested{id: 3}}, 120_000

      # rebar3's retry.spec lists the skipped cases with the failed ones.
      run(project, 4, %{file: nil, line: nil, failed: true})
      assert_receive {:tests, %Tested{id: 4, results: results}}, 120_000

      assert Enum.map(results, &{&1.name, &1.outcome}) == [
               {"breaks", :failed},
               {"skips", :skipped}
             ]

      assert_received {:tests,
                       %{text: "$ rebar3 ct --suite=test/counter_SUITE --case=breaks,skips\n"}}
    end
  end

  defp run(project, id, request) do
    Tests.run(Map.merge(%{id: id, project: project}, request), self())
  end
end
