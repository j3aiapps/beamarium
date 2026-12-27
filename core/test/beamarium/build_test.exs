defmodule Beamarium.BuildTest do
  use ExUnit.Case, async: false

  import Beamarium.NodeCase

  alias Beamarium.ProjectNode
  alias Beamarium.Protocol.{Build, Reload}

  @moduletag timeout: 300_000

  setup do
    {root, project} = compiled_copy("toy_mix")

    on_exit(fn ->
      stop(root, project)
      File.rm_rf!(root)
    end)

    open(root, project)
    counter = Path.join(project, "lib/toy_mix/counter.ex")
    %{root: root, project: project, counter: counter, source: File.read!(counter)}
  end

  test "a syntax error is reported on its line, the node keeps its code and state, and a fix reloads",
       %{project: project, counter: counter, source: source} do
    %{node: node} = start_up(project)
    node = String.to_atom(node)
    assert :erpc.call(node, ToyMix.Counter, :increment, []) == 1

    File.write!(
      counter,
      String.replace(source, ~s(def greet, do: "v1"), ~s(def greet, do: "v2"(\n))
    )

    Beamarium.Build.saved(project, counter, 2)
    %{build: %{state: :failed, diagnostics: diagnostics}} = await_built(project, 2)

    assert %{line: 7, severity: :error} = Enum.find(diagnostics, &(&1.file == counter))
    refute_receive {:build, %Reload{}}, 500
    assert :erpc.call(node, ToyMix.Counter, :greet, []) == "v1"
    assert :erpc.call(node, ToyMix.Counter, :increment, []) == 2

    File.write!(counter, String.replace(source, ~s("v1"), ~s("v2")))
    Beamarium.Build.saved(project, counter, 3)
    %{build: %{state: :ok}} = await_built(project, 3)

    assert_receive {:build, %Reload{saved: %{version: 3}, error: nil, modules: modules}}, 30_000
    assert %{result: :loaded, module: "ToyMix.Counter"} in modules
    assert :erpc.call(node, ToyMix.Counter, :greet, []) == "v2"
    assert :erpc.call(node, ToyMix.Counter, :increment, []) == 3
  end

  test "a node that is up but does not answer shows an error, and the next save loads the code",
       %{project: project, counter: counter, source: source} do
    %{node: node} = start_up(project)
    node = String.to_atom(node)
    [{statem, _}] = Registry.lookup(Beamarium.ProjectNodes, project)

    File.write!(counter, String.replace(source, ~s("v1"), ~s("v2")))
    :sys.suspend(statem)
    Beamarium.Build.saved(project, counter, 2)
    %{build: %{state: :ok}} = await_built(project, 2)

    assert_receive {:build, %Reload{saved: %{version: 2}, modules: [], error: error}}, 30_000
    assert error == "The node did not answer; the code was not loaded."
    :sys.resume(statem)
    assert :erpc.call(node, ToyMix.Counter, :greet, []) == "v1"

    Beamarium.Build.saved(project, counter, 3)
    assert_receive {:build, %Reload{saved: %{version: 3}, error: nil, modules: modules}}, 30_000
    assert %{result: :loaded, module: "ToyMix.Counter"} in modules
    assert :erpc.call(node, ToyMix.Counter, :greet, []) == "v2"
  end

  test "a save with no node running builds and loads nothing, quietly",
       %{project: project, counter: counter, source: source} do
    File.write!(counter, String.replace(source, ~s("v1"), ~s("v2")))
    Beamarium.Build.saved(project, counter, 2)
    %{build: %{state: :ok}} = await_built(project, 2)
    refute_receive {:build, %Reload{}}, 1_000
  end

  test "a same-size save within the second of the last one still reloads",
       %{project: project, counter: counter, source: source} do
    %{node: node} = start_up(project)
    node = String.to_atom(node)
    second = System.os_time(:second) - 30

    for {version, text} <- [{2, "v2"}, {3, "v3"}] do
      File.write!(counter, String.replace(source, "v1", text))
      File.touch!(counter, second)
      Beamarium.Build.saved(project, counter, version)
      %{build: %{state: :ok}} = await_built(project, version)
      assert_receive {:build, %Reload{saved: %{version: ^version}}}, 30_000
      assert :erpc.call(node, ToyMix.Counter, :greet, []) == text
    end
  end

  test "five saves within 100 ms cause at most two builds",
       %{project: project, counter: counter, source: source} do
    for version <- 1..5 do
      File.write!(counter, String.replace(source, ~s("v1"), ~s("v1.#{version}")))
      Beamarium.Build.saved(project, counter, version)
      Process.sleep(20)
    end

    %{build: %{state: :ok}} = await_built(project, 5)
    Process.sleep(1_000)

    builds = count_running(0)
    assert builds in 1..2, "#{builds} builds"
  end

  test "five saves a fifth of a second apart cause at most two builds, and the last one loads",
       %{project: project, counter: counter, source: source} do
    %{node: node} = start_up(project)
    node = String.to_atom(node)
    flush_builds()

    for version <- 1..5 do
      File.write!(counter, String.replace(source, ~s("v1"), ~s("v1.#{version}")))
      Beamarium.Build.saved(project, counter, version)
      Process.sleep(200)
    end

    %{build: %{state: :ok}} = await_built(project, 5)
    assert_receive {:build, %Reload{saved: %{version: 5}}}, 30_000
    assert :erpc.call(node, ToyMix.Counter, :greet, []) == "v1.5"
    Process.sleep(1_000)

    builds = count_running(0)
    assert builds in 1..2, "#{builds} builds"
  end

  test "an exception raised while compiling is placed on its own line",
       %{project: project, counter: counter, source: source} do
    broken =
      String.replace(
        source,
        ~s(def greet, do: "v1"),
        ~s(def greet do\n    @impl true\n    "v1"\n  end)
      )

    File.write!(counter, broken)
    Beamarium.Build.saved(project, counter, 2)
    %{build: %{state: :failed, diagnostics: diagnostics}} = await_built(project, 2)

    assert %{line: 8, severity: :error, message: "** (ArgumentError) cannot set attribute" <> _} =
             Enum.find(diagnostics, &(&1.file == counter))
  end

  test "a build that stops before compiling shows the error it raised",
       %{project: project, counter: counter} do
    mix_exs = Path.join(project, "mix.exs")
    deps = ~s(      # {:dep_from_hexpm, "~> 0.3.0"},)

    File.write!(
      mix_exs,
      String.replace(File.read!(mix_exs), deps, ~s(      {:gone, path: "gone"},))
    )

    Beamarium.Build.saved(project, counter, 2)
    %{build: %{state: :failed, diagnostics: diagnostics}} = await_built(project, 2)

    assert [%{file: ^mix_exs, message: "Can't continue due to errors on dependencies"}] =
             diagnostics
  end

  test "closing a project ends its running build and leaves no crash dump",
       %{project: project, counter: counter} do
    pid_file = Path.join(project, "compiling.pid")

    File.write!(Path.join(project, "lib/slow.ex"), """
    defmodule Slow do
      File.write!(#{inspect(pid_file)}, System.pid())
      Process.sleep(60_000)
    end
    """)

    Beamarium.Build.saved(project, counter, 2)
    os_pid = await_file(pid_file, 100)
    assert alive?(os_pid)

    [{build, _}] = Registry.lookup(Beamarium.ProjectNodes, {:build, project})
    DynamicSupervisor.terminate_child(Beamarium.Projects.Supervisor, build)

    await_gone(os_pid, 30)
    refute File.exists?(Path.join(project, "erl_crash.dump"))
  end

  test "a rebar3 save within the second of its last compile still compiles", %{root: root} do
    project = Path.join(root, "toy_rebar3")
    File.cp_r!(Path.expand("../../../fixtures/toy_rebar3", __DIR__), project)
    {_, 0} = System.cmd("rebar3", ["compile"], cd: project, stderr_to_stdout: true)
    open(root, project, :rebar3)

    source = Path.join(project, "src/toy_rebar3_counter.erl")
    beam = Path.join(project, "_build/default/lib/toy_rebar3/ebin/toy_rebar3_counter.beam")
    original = File.read!(source)
    second = System.os_time(:second) - 30

    md5s =
      for {version, step} <- [{2, "2"}, {3, "3"}] do
        File.write!(source, String.replace(original, "Count + 1}", "Count + #{step}}"))
        File.touch!(source, second)
        Beamarium.Build.saved(project, source, version)
        %{build: %{state: :ok}} = await_built(project, version)
        :erlang.md5(File.read!(beam))
      end

    assert Enum.uniq(md5s) == md5s
  end

  test "Start with a broken build does not start a node and says the build failed",
       %{project: project, counter: counter, source: source} do
    File.write!(counter, String.replace(source, "def greet", "def greet("))
    ProjectNode.start(project, [])

    assert %{state: :build_failed, diagnostics: [_ | _]} =
             await_state(project, [:build_failed, :booting])

    refute_receive {:node_state, ^project, %{state: :booting}}, 500

    File.write!(counter, source)
    start_up(project)
  end

  test "a process blocked in old code is named, later syncs say it is still blocked, and it is killed only when asked",
       %{project: project} do
    %{node: node} = start_up(project)
    target = String.to_atom(node)
    waiter_file = Path.join(project, "lib/toy_mix/waiter.ex")
    waiter = :erpc.call(target, Process, :whereis, [ToyMix.Waiter])
    pid = List.to_string(:erpc.call(target, :erlang, :pid_to_list, [waiter]))

    source = File.read!(waiter_file)

    File.write!(
      waiter_file,
      String.replace(source, "  defp wait do", "  def v2, do: 2\n\n  defp wait do")
    )

    Beamarium.Build.saved(project, waiter_file, 2)
    %{build: %{state: :ok}} = await_built(project, 2)

    assert_receive {:build, %Reload{modules: modules}}, 30_000

    assert %{result: :blocked, module: "ToyMix.Waiter", loaded: true, procs: [%{pid: ^pid}]} =
             Enum.find(modules, &(&1.module == "ToyMix.Waiter"))

    Process.sleep(500)
    assert :erpc.call(target, Process, :alive?, [waiter])

    counter = Path.join(project, "lib/toy_mix/counter.ex")
    File.write!(counter, String.replace(File.read!(counter), ~s("v1"), ~s("v2")))
    Beamarium.Build.saved(project, counter, 3)
    assert_receive {:build, %Reload{saved: %{version: 3}, modules: modules}}, 30_000

    assert [
             %{result: :loaded, module: "ToyMix.Counter"},
             %{result: :still_blocked, module: "ToyMix.Waiter", procs: [%{pid: ^pid}]}
           ] = Enum.sort_by(modules, & &1.module)

    File.write!(waiter_file, String.replace(File.read!(waiter_file), "v2, do: 2", "v2, do: 3"))
    Beamarium.Build.saved(project, waiter_file, 4)
    assert_receive {:build, %Reload{saved: %{version: 4}, modules: modules}}, 30_000

    assert [%{result: :blocked, module: "ToyMix.Waiter", loaded: false, procs: [%{pid: ^pid}]}] =
             modules

    Beamarium.Build.kill_old_code(project, node, "ToyMix.Waiter", [pid])
    assert_receive {:build, %Reload{modules: after_kill}}, 30_000
    refute Enum.any?(after_kill, &(&1.result == :blocked))
    refute :erpc.call(target, Process, :alive?, [waiter])
  end

  test "rebar3 output in either format becomes diagnostics on the right lines" do
    rich = """
    ===> Compiling src/toy_rebar3_counter.erl failed
        \\x{250C}\\x{2500} src/toy_rebar3_counter.erl:
        \\x{2502}
     16 \\x{2502}  handle_call(increment, _From, Count) ->
        \\x{2502}  \\x{2570}\\x{2500}\\x{2500} syntax error before: handle_call

        ┌─ src/toy_rebar3_counter.erl:
        │
     19 │  handle_cast(Unused, Count) ->
        │              ╰── Warning: variable 'Unused' is unused
    src/other.erl:3:7: head mismatch
    """

    assert [
             %{file: "/p/src/toy_rebar3_counter.erl", line: 16, column: 1, severity: :error},
             %{line: 19, column: 13, severity: :warning, message: "variable 'Unused' is unused"},
             %{file: "/p/src/other.erl", line: 3, column: 7, message: "head mismatch"}
           ] = Beamarium.Build.rebar3_diagnostics(rich, "/p")
  end

  test "a tool built for a newer OTP release is named instead of its stack trace" do
    # What each tool printed on an older release than it was compiled for.
    rebar3 = """
    escript: exception error: undefined function rebar3:main/1
      in function  escript:run/2 (escript.erl, line 750)
      in call from init:do_boot/3
    """

    otp25 = """
    {"init terminating in do_boot",{undef,[{elixir,start_cli,[],[]},{init,start_em,1,[]}]}}

    Crash dump is being written to: erl_crash.dump...done
    """

    otp26 = """
    Error! Failed to load module 'elixir' because it requires a more recent Erlang/OTP version
    Crash dump is being written to: erl_crash.dump...done
    """

    for {output, tool} <- [{rebar3, "rebar3"}, {otp25, "Elixir"}, {otp26, "Elixir"}] do
      assert "This project's " <> rest = Beamarium.Build.first_error(output, 1)
      assert rest =~ "#{tool} was built for a newer Erlang/OTP release"
    end

    assert Beamarium.Build.first_error("one\ntwo\n", 1) == "two"
  end

  test "a rebar3 project's ebins cover the top-level app and each app under apps/" do
    root = Path.join(System.tmp_dir!(), "bm-rebar3-#{System.unique_integer([:positive])}")
    on_exit(fn -> File.rm_rf!(root) end)

    for src <- ["src/top.app.src", "apps/one/src/one.app.src"] do
      File.mkdir_p!(Path.dirname(Path.join(root, src)))
      File.write!(Path.join(root, src), "")
    end

    assert Enum.sort(Beamarium.Build.rebar3_ebins(root)) ==
             Enum.sort(
               for app <- ["top", "one"], do: Path.join(root, "_build/default/lib/#{app}/ebin")
             )
  end

  defp await_built(project, version) do
    receive do
      {:build, %Build{project: ^project, saved: %{version: ^version}, build: %{state: state}} = b}
      when state != :running ->
        b
    after
      60_000 -> flunk("no finished build of version #{version}")
    end
  end

  defp flush_builds do
    receive do
      {:build, _} -> flush_builds()
    after
      0 -> :ok
    end
  end

  defp await_file(_file, 0), do: flunk("the build never started compiling")

  defp await_file(file, tries) do
    case File.read(file) do
      {:ok, pid} when pid != "" ->
        pid

      _ ->
        Process.sleep(100)
        await_file(file, tries - 1)
    end
  end

  defp alive?(os_pid),
    do: match?({_, 0}, System.cmd("kill", ["-0", os_pid], stderr_to_stdout: true))

  defp count_running(n) do
    receive do
      {:build, %Build{build: %{state: :running}}} -> count_running(n + 1)
    after
      0 -> n
    end
  end
end
