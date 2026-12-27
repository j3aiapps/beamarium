defmodule Beamarium.SkewTest do
  @moduledoc """
  Runs a project node on an older OTP release than the core's and uses every part of the
  agent on it. `BEAMARIUM_OLD_ERL` names the `erl` files to test, with `:` between them.
  Without it these tests are skipped.
  """
  use ExUnit.Case, async: false

  import Beamarium.NodeCase

  alias Beamarium.{Agent, ProjectNode}

  @moduletag timeout: 180_000

  @erls "BEAMARIUM_OLD_ERL" |> System.get_env("") |> String.split(":", trim: true)
  @source Path.expand("../../../fixtures/toy_rebar3/src", __DIR__)

  if @erls == [] do
    @tag skip: "set BEAMARIUM_OLD_ERL to the erl of an older OTP release"
    test "an older OTP release", do: :ok
  end

  for erl <- @erls do
    test "a node of #{erl} attaches and the agent works on it", %{} do
      use_agent(unquote(erl))
    end
  end

  defp use_agent(erl) do
    root = Path.join(System.tmp_dir!(), "bm-skew-#{System.unique_integer([:positive])}")
    project = Path.join(root, "toy_rebar3")
    ebin = Path.join(project, "ebin")
    File.mkdir_p!(ebin)
    File.cp_r!(@source, Path.join(project, "src"))
    File.cp!(Path.join(@source, "toy_rebar3.app.src"), Path.join(ebin, "toy_rebar3.app"))
    on_exit(fn -> File.rm_rf!(root) end)
    sources = Path.wildcard(Path.join(project, "src/*.erl"))
    erlc = Path.join(Path.dirname(erl), "erlc")
    {_, 0} = System.cmd(erlc, ["+debug_info", "-o", ebin | sources])

    cookie = "bm#{System.unique_integer([:positive])}"

    external =
      start_external(
        cookie,
        "code:add_patha(\"#{ebin}\"), {ok, _} = application:ensure_all_started(toy_rebar3).",
        erl
      )

    open(root, project, :rebar3)
    on_exit(fn -> stop(root, project) end)
    ProjectNode.attach(project, external, cookie)
    assert %{state: state} = shown = await_state(project, [:up, :refused])
    assert state == :up, inspect(shown)
    node = String.to_atom(external)

    assert {:ok, %{otp_release: release}} = Agent.info(node)
    IO.puts("core OTP #{System.otp_release()}, node OTP #{release}")

    assert {:ok, %{rows: rows}} = Agent.procs(node, :memory, 100)
    assert %{pid: pid} = Enum.find(rows, &(&1.name == "toy_rebar3_counter"))

    assert {:ok, %{state: "0", actions: actions}} = Agent.proc_detail(node, pid)
    assert "suspend" in actions and "restart" in actions

    assert {:ok, _} = Agent.proc_act(node, pid, :suspend)
    assert {:ok, %{status: "suspended"}} = Agent.proc_detail(node, pid)
    assert {:ok, _} = Agent.proc_act(node, pid, :resume)
    assert {:ok, _} = Agent.proc_act(node, pid, :gc)
    assert {:ok, %{select: new}} = Agent.proc_act(node, pid, :restart)
    assert is_binary(new) and new != pid

    assert %{pid: sup} = Enum.find(rows, &(&1.name == "toy_rebar3_sup"))
    assert {:ok, %{state: state, actions: actions}} = Agent.proc_detail(node, sup)
    assert is_binary(state) and "suspend" in actions
    assert {:ok, _} = Agent.proc_act(node, sup, :suspend)

    assert {:ok, %{status: "suspended", actions: actions}} = Agent.proc_detail(node, sup)
    assert "resume" in actions
    assert {:ok, _} = Agent.proc_act(node, sup, :resume)
    assert {:ok, %{status: "waiting"}} = Agent.proc_detail(node, sup)

    assert {:ok, %{value: "6"}} = Agent.eval(node, :erlang, "lists:sum([1, 2, 3]).")

    assert {:ok, %{size: 3, items: [%{label: "increment", kind: :function, detail: "/0"}]}} =
             Agent.complete(node, :erlang, "toy_rebar3_counter:inc")

    assert {:ok, %{items: []}} = Agent.complete(node, :elixir, "Enum.ma")

    assert {:ok, %{error: "** exception error: badarith" <> _}} =
             Agent.eval(node, :erlang, "1 / 0.")

    assert {:ok, %{graph: %{vertices: [_ | _]}}} = Agent.tree(node, nil, 50, %{})
    assert {:ok, %{graph: %{vertices: [_ | _]}}} = Agent.neighborhood(node, new, 1)
    assert {:ok, %{graph: %{vertices: [_ | _]}}} = Agent.cluster(node, [Node.self()])

    file = Path.join(project, "src/toy_rebar3_counter.erl")
    rel = "src/toy_rebar3_counter.erl"
    assert {:ok, [_]} = Agent.trace_toggle(node, file, rel, 11)
    assert {:ok, [_, _]} = Agent.trace_toggle(node, file, rel, 17)
    assert {:ok, %{value: "1"}} = Agent.eval(node, :erlang, "toy_rebar3_counter:increment().")
    Process.sleep(300)

    assert {:ok, %{events: events, notice: nil}} = Agent.trace_take(node, 100)

    assert Enum.map(events, &{&1.kind, &1.function}) == [
             {:call, "increment"},
             {:send, "send"},
             {:call, "handle_call"},
             {:return, "handle_call"},
             {:send, "send"},
             {:return, "increment"}
           ]

    assert {:ok, []} = Agent.trace_clear(node)

    File.write!(
      file,
      String.replace(File.read!(file), "Count + 1, Count + 1", "Count, Count + 2")
    )

    {_, 0} = System.cmd(erlc, ["+debug_info", "-o", ebin, file])
    assert {:ok, [{"toy_rebar3_counter", :loaded}]} = Agent.sync_code(node, [ebin])

    ProjectNode.stop(project)
    assert %{state: :stopped} = await_state(project, [:stopped])
    assert Node.list(:connected) == []
  end
end
