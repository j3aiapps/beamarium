defmodule Beamarium.ProtocolFixturesTest do
  use ExUnit.Case, async: true

  alias Beamarium.Protocol

  @fixtures Path.expand("../../../protocol/fixtures", __DIR__)

  test "every fixture parses into a domain struct and re-encodes byte for byte" do
    files = Path.wildcard(Path.join(@fixtures, "*.json"))

    assert Enum.map(files, &Path.basename/1) ==
             ~w(build_failed.json build_ok.json build_project.json build_running.json complete.json completed.json diff.json ended.json
                eval.json eval_stop.json evaluated.json expand.json expanded.json hello.json kill_old_code.json node_attach.json node_booting.json
                node_build_failed.json node_building.json node_exited.json node_lost.json
                node_refused.json node_start.json node_stop.json node_stopped.json
                node_stopping.json node_up.json open_workspace.json
                proc_act.json proc_acted.json proc_detail.json proc_list.json proc_view.json procs.json reload.json saved.json
                snapshot_cluster.json snapshot_neighborhood.json snapshot_tree.json
                subscribe_cluster.json subscribe_neighborhood.json subscribe_tree.json
                test.json test_output.json test_stop.json tested.json
                toolchain.json toolchain_env.json trace_clear.json trace_events.json
                trace_toggle.json traced.json unsubscribe.json workspace.json)

    for file <- files do
      bytes = File.read!(file)
      assert {:ok, message} = Protocol.decode(bytes), file
      assert is_struct(message), file
      assert Protocol.encode(message) == bytes, file
    end
  end

  test "a toolchain's otp_major must fit the shell's u8" do
    frame = fn major ->
      JSON.encode!(%{
        "type" => "toolchain",
        "id" => 1,
        "project" => "/p",
        "env" => %{},
        "otp_major" => major
      })
    end

    for major <- [nil, 0, 29, 255] do
      assert {:ok, %Protocol.Toolchain{otp_major: ^major}} = Protocol.decode(frame.(major))
    end

    for major <- [-1, 256, 1.5, "29"] do
      assert {:error, {:bad_message, _}} = Protocol.decode(frame.(major)), inspect(major)
    end
  end

  test "a node message with a field of the wrong type is an error" do
    good = File.read!(Path.join(@fixtures, "procs.json")) |> JSON.decode!()

    for {key, bad} <- [{"limit", -1}, {"sort", "size"}, {"node", 7}, {"id", "1"}] do
      frame = JSON.encode!(Map.put(good, key, bad))
      assert {:error, {:bad_message, _}} = Protocol.decode(frame), key
    end

    up = File.read!(Path.join(@fixtures, "node_up.json")) |> JSON.decode!()
    frame = JSON.encode!(put_in(up, ["state", "state"], "sleeping"))
    assert {:error, {:bad_message, _}} = Protocol.decode(frame)
  end

  test "a decoded snapshot's graph is the shape the agent builds" do
    for file <- ~w(snapshot_cluster snapshot_neighborhood snapshot_tree) do
      {:ok, %Protocol.Snapshot{graph: graph}} =
        Protocol.decode(File.read!(Path.join(@fixtures, file <> ".json")))

      assert Protocol.graph?(graph), file
      refute Protocol.graph?(put_in(graph.vertices, [%{id: "x"}])), file
    end
  end

  test "a frame of an unknown type is an error, not a crash" do
    assert {:error, {:bad_message, _}} = Protocol.decode(~s({"type":"nope"}))
  end
end
