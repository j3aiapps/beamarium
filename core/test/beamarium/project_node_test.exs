defmodule Beamarium.ProjectNodeTest do
  # Starts real nodes, which register with epmd and take seconds to boot.
  use ExUnit.Case, async: false

  import Beamarium.NodeCase

  alias Beamarium.{Agent, NodeRegistry, ProjectNode}

  @moduletag timeout: 180_000

  setup_all do
    {root, project} = compiled_copy("toy_mix")
    on_exit(fn -> File.rm_rf!(root) end)
    %{root: root, project: project}
  end

  setup %{root: root, project: project} do
    on_exit(fn -> stop(root, project) end)
    assert %{state: :stopped} = open(root, project)
    :ok
  end

  test "a managed node comes up on loopback, and a killed one shows its exit and log",
       %{root: root, project: project} do
    assert %{state: :up, managed: true, otp_release: release, boot_ms: boot_ms, node: node} =
             start_up(project)

    assert release == List.to_string(:erlang.system_info(:otp_release))
    assert is_integer(boot_ms) and boot_ms > 0
    assert node =~ ~r/^beamarium_toy_mix_[a-z0-9]{6}@localhost$/

    os_pid = os_pid(root, project)
    {lsof, 0} = System.cmd("lsof", ["-nP", "-a", "-p", "#{os_pid}", "-iTCP", "-sTCP:LISTEN"])
    listening = lsof |> String.split("\n", trim: true) |> tl()
    assert listening != []
    assert Enum.all?(listening, &(&1 =~ "127.0.0.1:")), lsof

    System.cmd("kill", ["-9", "#{os_pid}"])

    assert %{state: :exited, status: 137, log_tail: tail, node: ^node} =
             await_state(project, [:exited, :lost])

    assert is_list(tail)
    assert NodeRegistry.lookup(root, project) == nil
  end

  test "a dropped connection shows the node lost, then up again", %{root: root, project: project} do
    %{node: node} = start_up(project)
    os_pid = os_pid(root, project)

    :erlang.disconnect_node(String.to_atom(node))

    assert %{state: :lost, node: ^node, since_ms: since} = await_state(project, [:lost, :exited])
    assert_in_delta since, System.os_time(:millisecond), 5_000
    assert %{state: :up, node: ^node} = await_state(project, [:up, :exited])
    assert os_pid(root, project) == os_pid
  end

  test "a node whose application raises on start shows the crash in its log tail, as text",
       %{project: project} do
    app = Path.join(project, "lib/toy_mix/application.ex")
    original = File.read!(app)
    on_exit(fn -> File.write!(app, original) end)

    File.write!(
      app,
      String.replace(
        original,
        "def start(_type, _args) do",
        ~s|def start(_type, _args) do\n    IO.binwrite(:stderr, <<0xFF, 0xFE, "bad bytes\\n">>)\n    raise "boom"|
      )
    )

    Beamarium.ProjectNode.start(project, [])

    assert %{state: :exited, status: status, log_tail: tail} =
             await_state(project, [:exited, :up])

    assert status != 0
    assert Enum.any?(tail, &(&1 =~ "boom")), inspect(tail)
    assert Enum.all?(tail, &String.valid?/1), inspect(tail)
    assert Enum.any?(tail, &(&1 =~ "bad bytes"))
  end

  test "a stopping node counts as stopped only once its OS process is gone",
       %{root: root, project: project} do
    nodes = Path.join([root, ".beamarium", "nodes"])
    stale = Path.join(nodes, "beamarium_toy_mix_old123")
    other = Path.join(nodes, "beamarium_other_old123")
    Enum.each([stale, other], &File.mkdir_p!/1)

    %{node: node} = start_up(project)
    refute File.exists?(stale), "a start removes the folders of the project's ended nodes"
    assert File.exists?(other)
    os_pid = os_pid(root, project)

    Beamarium.ProjectNode.stop(project)
    assert %{state: :stopping, node: ^node} = await_state(project, [:stopping, :stopped])
    assert NodeRegistry.lookup(root, project).os_pid == os_pid
    assert %{state: :stopped} = await_state(project, [:stopped])
    assert {_, status} = System.cmd("kill", ["-0", "#{os_pid}"], stderr_to_stdout: true)
    assert status != 0, "the OS process is gone when the node shows stopped"
    assert NodeRegistry.lookup(root, project) == nil
  end

  test "an agent that keeps failing is tried less often, up to every 5 s" do
    delays = Enum.map(0..12, &Beamarium.ProjectNode.backoff_ms/1)
    assert hd(delays) == 25
    assert delays == Enum.sort(delays)
    assert List.last(delays) == 5_000
  end

  test "each failed attach reports its own reason", %{project: project} do
    Beamarium.ProjectNode.attach(project, "bm_absent_one@localhost", "c")
    assert %{state: :refused, reason: first} = await_state(project, [:refused, :up])
    assert first =~ "bm_absent_one@localhost"

    Beamarium.ProjectNode.attach(project, "bm_absent_two@localhost", "c")
    assert %{state: :refused, reason: second} = await_state(project, [:refused, :up])
    assert second =~ "bm_absent_two@localhost"
  end

  test "attach input that cannot name a node is refused before it becomes an atom",
       %{project: project} do
    name = "bm bad #{System.unique_integer([:positive])}@localhost"
    ProjectNode.attach(project, name, "c")
    assert %{state: :refused, reason: reason} = await_state(project, [:refused, :booting])
    assert reason =~ "not a node name"
    assert_raise ArgumentError, fn -> String.to_existing_atom(name) end

    ProjectNode.attach(project, "bm_absent_three@localhost", "two words")
    assert %{state: :refused, reason: reason} = await_state(project, [:refused, :booting])
    assert reason =~ "cookie"
  end

  test "a project folder that is gone shows why the node could not start", %{root: root} do
    gone = Path.join(root, "gone")
    Beamarium.Projects.open(root, [%{path: gone, kind: :mix}], self())
    assert %{state: :stopped} = await_state(gone, [:stopped])

    Beamarium.ProjectNode.start(gone, [])
    assert %{state: :exited, log_tail: [message]} = await_state(gone, [:exited, :booting])
    assert message =~ "could not start the node"
    stop(root, gone)
  end

  test "starting a node beside a running epmd leaves the user's nodes findable by name",
       %{project: project} do
    external = start_external("bm#{System.unique_integer([:positive])}")
    [short, host] = String.split(external, "@")
    epmds = epmd_count()

    start_up(project)

    assert epmd_count() == epmds, "no second epmd starts"

    assert {:port, _, _} =
             :erl_epmd.port_please(String.to_charlist(short), String.to_charlist(host))
  end

  test "an attach whose agent cannot load says why and leaves the node untouched",
       %{project: project} do
    cookie = "bm#{System.unique_integer([:positive])}"

    external =
      start_external(
        cookie,
        "code:del_path(compiler), code:purge(compile), code:delete(compile), " <>
          "code:purge(compile)."
      )

    ProjectNode.attach(project, external, cookie)
    assert %{state: :booting, managed: false} = await_state(project, [:booting])
    assert %{state: :refused, reason: reason} = await_state(project, [:refused, :up])
    assert reason =~ "no Erlang compiler", reason
    refute reason =~ "cookie"
    assert Node.list(:connected) == []
  end

  @tag :tmp_dir
  test "attaching finds a node when this computer's hostname leads to the network",
       %{project: project, tmp_dir: tmp_dir} do
    cookie = "bm#{System.unique_integer([:positive])}"
    external = start_external(cookie)

    # As a core that has not reached any node yet, on a Mac whose hostname is no loopback
    # name. 192.0.2.1 is an address that no computer has.
    {:ok, host} = :inet.gethostname()
    hosts = Path.join(tmp_dir, "hosts")
    File.write!(hosts, "192.0.2.1 #{host}\n")
    before = :inet_db.res_option(:hosts_file)
    lookup = :inet_db.res_option(:lookup)

    on_exit(fn ->
      :inet_db.set_hosts_file(before)
      :inet_db.set_lookup(lookup)
    end)

    :inet_db.del_host({127, 0, 0, 1})
    :ok = :inet_db.set_hosts_file(String.to_charlist(hosts))
    :ok = :inet_db.set_lookup([:file, :native])
    assert :inet.getaddr(host, :inet) == {:ok, {192, 0, 2, 1}}

    ProjectNode.attach(project, external, cookie)
    assert %{state: :up, managed: false} = await_state(project, [:up, :refused], 10_000)
  end

  test "a detached node keeps no agent and no connection", %{project: project} do
    cookie = "bm#{System.unique_integer([:positive])}"
    external = start_external(cookie)
    node = String.to_atom(external)

    ProjectNode.attach(project, external, cookie)
    assert %{state: :up, managed: false} = await_state(project, [:up, :refused])
    assert :erpc.call(node, :code, :is_loaded, [:beamarium_agent]) != false

    ProjectNode.stop(project)
    assert %{state: :stopped} = await_state(project, [:stopped])
    assert Node.list(:connected) == []

    true = Node.connect(node)
    on_exit(fn -> :erlang.disconnect_node(node) end)
    assert :erpc.call(node, :code, :is_loaded, [:beamarium_agent]) == false
    assert Agent.remove(node) == :ok
  end

  test "a node that hangs while lost still stops and answers at once",
       %{root: root, project: project} do
    %{node: node} = start_up(project)
    os_pid = os_pid(root, project)
    on_exit(fn -> System.cmd("kill", ["-CONT", "#{os_pid}"]) end)

    System.cmd("kill", ["-STOP", "#{os_pid}"])
    :erlang.disconnect_node(String.to_atom(node))
    assert %{state: :lost} = await_state(project, [:lost, :exited])
    # The reconnect is now waiting on the hung node's handshake.
    Process.sleep(300)

    {query_us, :error} = :timer.tc(fn -> ProjectNode.target(project) end)
    ProjectNode.stop(project)
    {stop_us, %{state: :stopping}} = :timer.tc(fn -> await_state(project, [:stopping]) end)

    assert query_us < 100_000, "a status query took #{div(query_us, 1000)} ms"
    assert stop_us < 500_000, "Stop took #{div(stop_us, 1000)} ms to show stopping"
    assert %{state: :stopped} = await_state(project, [:stopped], 15_000)
  end

  test "the state folder is closed to other users every time it is used", %{root: root} do
    dir = NodeRegistry.dir(root)
    File.chmod!(dir, 0o755)
    assert NodeRegistry.dir(root) == dir
    assert File.stat!(dir).mode |> Bitwise.band(0o777) == 0o700
  end
end
