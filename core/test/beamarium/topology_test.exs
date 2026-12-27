defmodule Beamarium.TopologyTest.Support do
  @moduledoc false
  import ExUnit.Assertions

  alias Beamarium.Protocol.Subscribe
  alias Beamarium.Topology

  def subscribe(sub, project, node, view) do
    Topology.subscribe(%Subscribe{sub: sub, project: project, node: node, view: view}, self())
  end

  def tree(page_size \\ 50, shown \\ []),
    do: %{view: :tree, app: nil, page_size: page_size, shown: shown}

  def snapshot(sub) do
    assert_receive {:topology, %Beamarium.Protocol.Snapshot{sub: ^sub, seq: 1} = snapshot},
                   10_000

    snapshot
  end

  @doc "The next diff of `sub` that `pass?` accepts, checking that seqs run without a gap."
  def await_diff(sub, seq, pass?) do
    assert_receive {:topology, %Beamarium.Protocol.Diff{sub: ^sub} = diff}, 5_000
    assert diff.seq == seq + 1
    if pass?.(diff.diff), do: diff, else: await_diff(sub, diff.seq, pass?)
  end
end

defmodule Beamarium.TopologyTest.ToyMix do
  use ExUnit.Case, async: false

  import Beamarium.NodeCase
  import Beamarium.TopologyTest.Support

  alias Beamarium.Protocol.Ended
  alias Beamarium.Topology

  @moduletag timeout: 180_000

  setup_all do
    {root, project} = compiled_copy("toy_mix")
    open(root, project)
    %{node: node} = start_up(project)

    on_exit(fn ->
      stop(root, project)
      File.rm_rf!(root)
    end)

    %{project: project, node: node}
  end

  test "a killed static child is reported restarted under its stable id, and nothing else",
       %{project: project, node: node} do
    subscribe(1, project, node, tree())
    %{graph: graph} = snapshot(1)

    supervisor = "#{node}/ToyMix.Supervisor"
    counter = "#{supervisor}/ToyMix.Counter"

    assert [
             %{
               id: ^supervisor,
               label: "ToyMix.Supervisor",
               rank: 0,
               info: %{kind: :supervisor, strategy: "one_for_one", children: 1}
             },
             %{id: ^counter, label: "ToyMix.Counter", rank: 0, info: %{kind: :worker}}
           ] = graph.vertices

    assert graph.edges == [%{from: supervisor, to: counter, kind: :supervises}]

    pid = :erpc.call(String.to_atom(node), Process, :whereis, [ToyMix.Counter])
    Process.exit(pid, :kill)

    diff = await_diff(1, 1, &(&1.restarted != [])).diff
    assert diff.restarted == [counter]
    assert diff.added == [] and diff.removed == []
    assert diff.edges_added == [] and diff.edges_removed == []

    Topology.unsubscribe(1)
    refute_receive {:topology, %{sub: 1}}, 1_500
  end

  test "the counter's neighborhood links it to its supervisor", %{project: project, node: node} do
    pid = :erpc.call(String.to_atom(node), Process, :whereis, [ToyMix.Counter])
    text = List.to_string(:erpc.call(String.to_atom(node), :erlang, :pid_to_list, [pid]))

    subscribe(2, project, node, %{view: :neighborhood, pid: text, depth: 1})
    %{graph: %{vertices: [center | neighbors], edges: edges}} = snapshot(2)
    Topology.unsubscribe(2)

    assert %{id: ^text, label: "ToyMix.Counter", info: %{kind: :process, mailbox: 0}} = center
    assert %{id: sup} = Enum.find(neighbors, &(&1.label == "ToyMix.Supervisor"))

    assert %{from: min(sup, text), to: max(sup, text), kind: :link} in edges
  end

  test "a neighborhood leaves out the agent's own read of the process", %{
    project: project,
    node: node
  } do
    name = String.to_atom(node)
    pid = :erpc.call(name, Process, :whereis, [ToyMix.Counter])
    text = List.to_string(:erpc.call(name, :erlang, :pid_to_list, [pid]))

    # A suspended counter cannot answer, so the read of its state monitors it for a second.
    held =
      Task.async(fn ->
        :erpc.call(name, Code, :eval_string, [
          ":erlang.suspend_process(Process.whereis(ToyMix.Counter)); Process.sleep(1_500)"
        ])
      end)

    read = Task.async(fn -> Beamarium.Agent.proc_detail(name, text) end)
    Process.sleep(300)

    subscribe(5, project, node, %{view: :neighborhood, pid: text, depth: 1})
    %{graph: %{vertices: vertices, edges: edges}} = snapshot(5)
    Topology.unsubscribe(5)
    Task.await(read)
    Task.await(held)

    assert Enum.map(vertices, & &1.label) == ["ToyMix.Counter", "ToyMix.Supervisor"]
    assert Enum.map(edges, & &1.kind) == [:link]
  end

  test "a view of a node that is not the project's ends", %{project: project} do
    subscribe(3, project, "someone_else@localhost", tree())
    assert_receive {:topology, %Ended{sub: 3, reason: "The node is not up"}}, 5_000
  end

  test "a neighborhood of an exited process ends with why", %{project: project, node: node} do
    subscribe(4, project, node, %{view: :neighborhood, pid: "<0.999999.0>", depth: 1})
    assert_receive {:topology, %Ended{sub: 4, reason: "the process has exited"}}, 5_000
  end
end

defmodule Beamarium.TopologyTest.ManyProcs do
  use ExUnit.Case, async: false

  import Beamarium.NodeCase
  import Beamarium.TopologyTest.Support

  alias Beamarium.Topology

  @moduletag timeout: 180_000

  setup_all do
    {root, project} = compiled_copy("many_procs")
    open(root, project)
    %{node: node} = start_up(project)

    on_exit(fn ->
      stop(root, project)
      File.rm_rf!(root)
    end)

    %{project: project, node: node}
  end

  test "a dynamic supervisor lists one page by pid and groups the rest",
       %{project: project, node: node} do
    workers = "#{node}/ManyProcs.Supervisor/ManyProcs.Workers"

    subscribe(1, project, node, tree())
    %{graph: graph} = snapshot(1)
    Topology.unsubscribe(1)

    assert %{info: %{strategy: "one_for_one", children: 10_000}} = vertex(graph, workers)
    assert_page(graph, workers, 50, "+9,950 more")

    subscribe(2, project, node, tree(50, [%{supervisor: workers, count: 150}]))
    %{graph: graph} = snapshot(2)
    Topology.unsubscribe(2)

    assert_page(graph, workers, 150, "+9,850 more")
  end

  test "a tree read with the last reply's pages still shows a child that starts or dies",
       %{node: node} do
    target = String.to_atom(node)
    workers = "#{node}/ManyProcs.Supervisor/ManyProcs.Workers"
    tree = fn pages -> Beamarium.Agent.tree(target, nil, 50, %{}, pages) end

    page = fn graph -> for %{from: ^workers, to: to} <- graph.edges, do: vertex(graph, to) end

    {:ok, first} = tree.(%{})
    {:ok, again} = tree.(first.pages)
    assert again.graph == first.graph

    spec = {ManyProcs.Worker, 1}
    {:ok, extra} = :erpc.call(target, DynamicSupervisor, :start_child, [ManyProcs.Workers, spec])

    on_exit(fn ->
      :erpc.call(target, DynamicSupervisor, :terminate_child, [ManyProcs.Workers, extra])
    end)

    {:ok, grown} = tree.(again.pages)
    assert %{info: %{children: 10_001}} = vertex(grown.graph, workers)
    assert page.(grown.graph) |> List.last() |> Map.fetch!(:label) == "+9,951 more"

    [%{id: shown, pid: text} | _] = page.(grown.graph)
    pid = :erpc.call(target, :erlang, :list_to_pid, [String.to_charlist(text)])
    watch = Process.monitor(pid)
    Process.exit(pid, :kill)
    assert_receive {:DOWN, ^watch, :process, _, _}, 5_000

    {:ok, healed} = tree.(grown.pages)
    assert vertex(healed.graph, shown) == nil
    assert length(page.(healed.graph)) == 51
  end

  test "the cluster shows the node and a connected peer, never the core",
       %{project: project, node: node} do
    target = String.to_atom(node)
    cookie = :erpc.call(target, :erlang, :get_cookie, [])
    # The project's node finds the peer by its host, which must be one that is loopback on
    # every computer.
    peer = start_external(cookie, "ok.", System.find_executable("erl"), "localhost")
    true = :erpc.call(target, :net_kernel, :connect_node, [String.to_atom(peer)])

    subscribe(3, project, node, %{view: :cluster})
    %{graph: graph} = snapshot(3)
    Topology.unsubscribe(3)

    assert [
             %{id: ^node, rank: 0, info: %{kind: :node, role: :target, procs: procs}},
             %{id: ^peer, rank: 1, info: %{kind: :node, role: :peer, otp_release: release}}
           ] = graph.vertices

    assert procs > 10_000
    assert release == List.to_string(:erlang.system_info(:otp_release))
    refute Enum.any?(graph.vertices, &(&1.id == Atom.to_string(node())))
    assert graph.edges == [%{from: min(node, peer), to: max(node, peer), kind: :distribution}]
  end

  defp vertex(graph, id), do: Enum.find(graph.vertices, &(&1.id == id))

  defp assert_page(graph, workers, count, more) do
    children = for %{from: ^workers, to: to} <- graph.edges, do: vertex(graph, to)
    {[group], page} = Enum.split_with(children, &(&1.info.kind == :group))

    assert length(page) == count
    assert Enum.map(page, & &1.rank) == Enum.to_list(0..(count - 1))
    assert Enum.all?(page, &(&1.id == "#{workers}/#{&1.pid}" and &1.label == "ManyProcs.Worker"))
    assert Enum.map(page, & &1.pid) == Enum.sort_by(Enum.map(page, & &1.pid), &pid_order/1)
    group_id = "#{workers}/+more"
    assert %{id: ^group_id, label: ^more, rank: ^count} = group

    assert group.info == %{
             kind: :group,
             supervisor: workers,
             shown: count,
             hidden: 10_000 - count
           }
  end

  defp pid_order(text) do
    [_, a, b] = Regex.run(~r/<\d+\.(\d+)\.(\d+)>/, text)
    {String.to_integer(b), String.to_integer(a)}
  end
end

defmodule Beamarium.Topology.DiffTest do
  use ExUnit.Case, async: true

  alias Beamarium.Topology.Diff

  defp worker(id, pid, mailbox \\ 0),
    do: %{id: id, label: id, rank: 0, pid: pid, info: %{kind: :worker, mailbox: mailbox}}

  defp graph(vertices, edges \\ []), do: %{vertices: vertices, edges: edges}

  test "a new pid under a stable id is a restart" do
    diff = Diff.diff(graph([worker("n/S/a", "<0.1.0>")]), graph([worker("n/S/a", "<0.2.0>")]))

    assert diff == %{
             added: [],
             changed: [worker("n/S/a", "<0.2.0>")],
             removed: [],
             restarted: ["n/S/a"],
             edges_added: [],
             edges_removed: []
           }
  end

  test "a dynamic child's new pid is one vertex removed and another added, not a restart" do
    edge = &%{from: "n/D", to: "n/D/" <> &1, kind: :supervises}
    old = graph([worker("n/D/<0.1.0>", "<0.1.0>")], [edge.("<0.1.0>")])
    new = graph([worker("n/D/<0.2.0>", "<0.2.0>")], [edge.("<0.2.0>")])

    assert Diff.diff(old, new) == %{
             added: [worker("n/D/<0.2.0>", "<0.2.0>")],
             changed: [],
             removed: ["n/D/<0.1.0>"],
             restarted: [],
             edges_added: [edge.("<0.2.0>")],
             edges_removed: [edge.("<0.1.0>")]
           }
  end

  test "a stats change is a change, and a child that stopped running is not a restart" do
    old = graph([worker("a", "<0.1.0>"), worker("b", "<0.3.0>")])
    new = graph([worker("a", "<0.1.0>", 7), worker("b", nil)])

    assert %{changed: [_, _], restarted: []} = Diff.diff(old, new)
    assert Diff.diff(new, new).changed == []
  end
end
