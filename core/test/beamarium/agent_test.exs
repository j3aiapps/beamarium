defmodule Beamarium.AgentTest do
  use ExUnit.Case, async: false

  import Beamarium.NodeCase

  alias Beamarium.{Agent, ProjectNode, Projects}

  @moduletag timeout: 180_000

  setup_all do
    {root, project} = compiled_copy("toy_mix")
    on_exit(fn -> File.rm_rf!(root) end)
    %{root: root, project: project}
  end

  setup %{root: root, project: project} do
    on_exit(fn -> stop(root, project) end)
    open(root, project)
    %{node: node} = start_up(project)
    %{node: String.to_atom(node)}
  end

  test "a second injection skips compiling", %{node: node} do
    true = :erpc.call(node, :code, :delete, [:beamarium_agent])
    :erpc.call(node, :code, :purge, [:beamarium_agent])

    assert Agent.inject(node) == {:ok, :compiled}
    assert Agent.inject(node) == {:ok, :skipped}
  end

  test "a state holding a 10 MB binary renders under the size limit", %{node: node} do
    for {fun, args} <- [{:copy, [<<0>>, 10_000_000]}, {:copy, ["a", 10_000_000]}] do
      {:ok, pid} = :erpc.call(node, Elixir.Agent, :start, [:binary, fun, args])
      pid = List.to_string(:erpc.call(node, :erlang, :pid_to_list, [pid]))

      {micros, {:ok, detail}} = :timer.tc(fn -> Agent.proc_detail(node, pid) end)
      assert String.length(detail.state) <= Agent.state_limit()
      assert micros < 1_000_000
    end
  end

  test "the process list names the counter and its detail shows its state", %{node: node} do
    assert {:ok, %{total: total, rows: rows}} = Agent.procs(node, :memory, 100)
    assert total > 50 and length(rows) <= 100
    assert Enum.map(rows, & &1.memory) == Enum.sort(Enum.map(rows, & &1.memory), :desc)

    assert %{pid: pid} = Enum.find(rows, &(&1.name == "ToyMix.Counter"))

    assert {:ok, %{state: "0", mailbox: 0, initial_call: "ToyMix.Counter.init/1"}} =
             Agent.proc_detail(node, pid)
  end

  test "the REPL keeps what Elixir code bound, imported and printed", %{node: node} do
    assert {:ok, %{value: "3", error: nil, output: ""}} = Agent.eval(node, :elixir, "x = 1 + 2")
    assert {:ok, %{value: "6"}} = Agent.eval(node, :elixir, "x * 2")

    assert {:ok, %{value: ":ok", output: "hi 3\n"}} =
             Agent.eval(node, :elixir, ~s|IO.puts("hi \#{x}")|)

    assert {:ok, %{error: nil}} = Agent.eval(node, :elixir, "import Bitwise")
    assert {:ok, %{value: "8"}} = Agent.eval(node, :elixir, "1 <<< x")

    assert {:ok, %{value: "0"}} = Agent.eval(node, :elixir, "ToyMix.Counter |> :sys.get_state()")
  end

  test "an Elixir error is reported and keeps the bindings", %{node: node} do
    assert {:ok, %{value: "1"}} = Agent.eval(node, :elixir, "kept = 1")

    assert {:ok, %{value: nil, error: "** (ArithmeticError) " <> _}} =
             Agent.eval(node, :elixir, "1 / 0")

    assert {:ok, %{value: nil, error: "** (TokenMissingError) " <> _}} =
             Agent.eval(node, :elixir, "if true do")

    assert {:ok, %{value: nil, error: error}} = Agent.eval(node, :elixir, "no_such_name")
    assert error =~ "CompileError" and error =~ ~s|undefined variable "no_such_name"|

    assert {:ok, %{value: "1"}} = Agent.eval(node, :elixir, "kept")
  end

  test "the REPL evaluates Erlang with its own bindings", %{node: node} do
    assert {:ok, %{value: "[2,4,6]", error: nil}} =
             Agent.eval(node, :erlang, "L = lists:map(fun(X) -> X * 2 end, [1, 2, 3])")

    assert {:ok, %{value: "12"}} = Agent.eval(node, :erlang, "lists:sum(L).")

    assert {:ok, %{value: "ok", output: "n=3\n"}} =
             Agent.eval(node, :erlang, ~s|io:format("n=~p~n", [length(L)])|)

    assert {:ok, %{value: nil, error: "** exception error: badarith" <> _}} =
             Agent.eval(node, :erlang, "1 / 0")

    assert {:ok, %{value: nil, error: "* syntax error" <> _}} = Agent.eval(node, :erlang, "1 +")

    assert {:ok, %{error: "** exception error: {unbound_var,'X'}" <> _}} =
             Agent.eval(node, :erlang, "X")
  end

  test "the shell process stays the same until an evaluation is stopped", %{node: node} do
    assert {:ok, %{value: pid}} = Agent.eval(node, :elixir, "kept = self()")
    assert {:ok, %{value: ^pid}} = Agent.eval(node, :elixir, "self()")

    running = Task.async(fn -> Agent.eval(node, :elixir, "Process.sleep(:infinity)") end)
    Process.sleep(300)
    assert {:ok, %{error: "An evaluation is still running"}} = Agent.eval(node, :elixir, "1")
    assert Agent.eval_stop(node) == :ok
    assert {:ok, %{value: nil, error: "Interrupted"}} = Task.await(running)

    assert {:ok, %{value: ^pid}} = Agent.eval(node, :elixir, "kept")
    assert {:ok, %{value: other}} = Agent.eval(node, :elixir, "self()")
    assert other != pid
  end

  test "names complete from the project, its libraries and OTP", %{node: node} do
    assert labels(node, :elixir, "ToyMix.Co") == {2, ["Counter"]}
    assert labels(node, :elixir, "x = ToyMix.Counter.gre") == {3, ["greet"]}
    assert labels(node, :elixir, ":lis") == {4, [":lists"]}
    assert labels(node, :elixir, "[1] |> :lists.rev") == {3, ["reverse"]}
    assert labels(node, :elixir, "defmod") == {6, ["defmodule"]}
    assert labels(node, :erlang, "X = lists:rev") == {3, ["reverse"]}
    assert labels(node, :erlang, "list_to_ex") == {10, ["list_to_existing_atom"]}

    assert {:ok, %{items: [%{label: "map_join", kind: :function, detail: "/2, /3"}]}} =
             Agent.complete(node, :elixir, "Enum.map_j")

    assert {:ok, %{items: items}} = Agent.complete(node, :elixir, "Enum.")
    assert length(items) > 50
  end

  test "names complete from what the REPL has bound, imported and aliased", %{node: node} do
    code = ~s|user = %{name: "a", address: %{city: 1}}; mod = Enum; import Bitwise; über = 1|
    assert {:ok, %{error: nil}} = Agent.eval(node, :elixir, code)
    assert {:ok, %{error: nil}} = Agent.eval(node, :elixir, "alias ToyMix.Counter, as: Cnt")
    assert {:ok, %{error: nil}} = Agent.eval(node, :erlang, "Users = 1")

    assert labels(node, :elixir, "use") == {3, ["user", "use"]}
    assert labels(node, :elixir, "user.") == {0, ["address", "name"]}
    assert labels(node, :elixir, "user.address.c") == {1, ["city"]}
    assert labels(node, :elixir, "mod.count_u") == {7, ["count_until"]}
    assert labels(node, :elixir, "ban") == {3, ["band"]}
    assert labels(node, :elixir, "Cnt.gre") == {3, ["greet"]}
    assert labels(node, :elixir, "üb") == {3, ["über"]}
    assert labels(node, :erlang, "\#{a => Us") == {2, ["Users"]}
  end

  test "nothing completes in a string, a comment or an unknown value", %{node: node} do
    assert {:ok, %{error: nil}} = Agent.eval(node, :elixir, "user = 1")

    for code <- ["", "1.", ~s|"use|, "# use", ~s|"""\nuse|, "f().use", "user.", "Nope."] do
      assert labels(node, :elixir, code) == {0, []}, code
    end

    for code <- [~s|"lis|, "% lis", "'lis", "nope:"] do
      assert labels(node, :erlang, code) == {0, []}, code
    end

    assert labels(node, :elixir, ~S|"a #{use|) == {3, ["user", "use"]}
  end

  test "names complete while an evaluation runs, and typing makes no atom", %{node: node} do
    running = Task.async(fn -> Agent.eval(node, :elixir, "Process.sleep(:infinity)") end)
    Process.sleep(300)
    assert labels(node, :elixir, "Enum.map_j") == {5, ["map_join"]}

    name = "typed_#{System.unique_integer([:positive])}"

    for {lang, code} <- [elixir: "#{name}.a", elixir: ":#{name}.a", erlang: "#{name}:a"] do
      assert {1, []} = labels(node, lang, code)
    end

    assert_raise ErlangError, fn ->
      :erpc.call(node, :erlang, :binary_to_existing_atom, [name])
    end

    assert Agent.eval_stop(node) == :ok
    assert {:ok, %{error: "Interrupted"}} = Task.await(running)
  end

  test "the REPL keeps its bindings through new loads of the agent", %{node: node} do
    assert {:ok, %{value: "7"}} = Agent.eval(node, :elixir, "kept = 7")
    assert {:ok, %{value: "8"}} = Agent.eval(node, :erlang, "Kept = 8")

    for _ <- 1..3 do
      assert Agent.reload(node) == {:ok, :compiled}
      assert {:ok, %{value: "7"}} = Agent.eval(node, :elixir, "kept")
    end

    assert {:ok, %{value: "8"}} = Agent.eval(node, :erlang, "Kept")

    refute :erpc.call(node, :erlang, :check_process_code, [
             :erpc.call(node, :erlang, :whereis, [:beamarium_repl]),
             :beamarium_agent
           ])
  end

  test "the macro call at a place expands once and in full", %{node: node} do
    text = """
    defmodule Sample do
      require Logger
      import Bitwise, only: [band: 2]

      def run(x) do
        unless x > 1 do
          Logger.info("low")
        end

        x |> band(3)
      end
    end
    """

    # On `unless`: once leaves the call inside it, in full that is expanded too.
    assert {:ok, %{name: "unless", once: once, full: full}} = Agent.expand(node, text, 6, 7)
    assert once =~ "case x > 1 do" and once =~ ~s|Logger.info("low")|
    assert full =~ "case x > 1 do" and full =~ "__should_log__" and not (full =~ "Logger.info(")

    # Inside the body, on the macro of a module the file requires.
    assert {:ok, %{name: "info", once: once}} = Agent.expand(node, text, 7, 9)
    assert once =~ "Logger" and once =~ "low" and not (once =~ "Logger.info(")

    # After a pipe, the pipe is the innermost macro. A `def` and a `defmodule` are not expanded.
    assert {:ok, %{name: "|>", once: "band(x, 3)"}} = Agent.expand(node, text, 10, 12)
    assert {:error, "No macro call at the cursor"} = Agent.expand(node, text, 5, 7)
    assert {:error, "No macro call at the cursor"} = Agent.expand(node, text, 1, 3)

    assert {:error, "No macro call at the cursor"} = Agent.expand(node, "x = 1 + 2\n", 1, 5)
    assert {:error, error} = Agent.expand(node, "def run( do\n", 1, 1)

    assert error =~ "SyntaxError" or error =~ "TokenMissingError" or
             error =~ "MismatchedDelimiter"
  end

  test "a huge value is cut and a flood of output is bounded", %{node: node} do
    assert {:ok, %{value: value}} =
             Agent.eval(node, :elixir, ~s|String.duplicate("a", 1_000_000)|)

    assert String.length(value) < 21_000 and value =~ "cut at"

    assert {:ok, %{output: output}} =
             Agent.eval(
               node,
               :elixir,
               ~s|for _ <- 1..5000, do: IO.puts(String.duplicate("b", 100))|
             )

    assert byte_size(output) < 300_000 and output =~ "more output was dropped"
  end

  test "a process outside an OTP loop is not sent a system message", %{node: node} do
    pid = :erpc.call(node, :erlang, :spawn, [:timer, :sleep, [:infinity]])
    text = List.to_string(:erpc.call(node, :erlang, :pid_to_list, [pid]))

    assert {:ok, %{state: nil, state_note: note}} = Agent.proc_detail(node, text)
    assert note =~ "not read"

    assert {:message_queue_len, 0} =
             :erpc.call(node, :erlang, :process_info, [pid, :message_queue_len])

    :erpc.call(node, :erlang, :exit, [pid, :kill])
  end

  test "a supervised process is suspended, resumed, restarted and killed", %{node: node} do
    counter = fn ->
      pid = :erpc.call(node, :erlang, :whereis, [ToyMix.Counter])
      List.to_string(:erpc.call(node, :erlang, :pid_to_list, [pid]))
    end

    pid = counter.()
    assert {:ok, %{actions: actions, confirm: nil}} = Agent.proc_detail(node, pid)
    assert actions == ~w(kill gc suspend restart)

    assert {:ok, %{note: "Suspended." <> _}} = Agent.proc_act(node, pid, :suspend)

    assert {:ok, %{status: "suspended", state: "0", actions: ~w(kill gc resume restart)}} =
             Agent.proc_detail(node, pid)

    assert {:ok, %{note: "Resumed."}} = Agent.proc_act(node, pid, :resume)
    assert {:ok, %{note: "Garbage collected." <> _}} = Agent.proc_act(node, pid, :gc)

    assert {:ok, %{select: new}} = Agent.proc_act(node, pid, :restart)
    assert new == counter.() and new != pid
    assert Agent.proc_act(node, pid, :kill) == {:error, "The process has exited."}

    assert {:ok, %{note: "Killed.", select: nil}} = Agent.proc_act(node, new, :kill)
  end

  test "a hibernating process is suspended and resumed", %{node: node} do
    # A gen_server:start keeps no link, so the process outlives the call that started it.
    {:ok, pid} = :erpc.call(node, :gen_server, :start, [ToyMix.Counter, 0, [hibernate_after: 1]])
    pid = List.to_string(:erpc.call(node, :erlang, :pid_to_list, [pid]))
    Process.sleep(100)

    assert {:ok, %{status: "waiting", state: "0"}} = Agent.proc_detail(node, pid)
    assert {:ok, _} = Agent.proc_act(node, pid, :suspend)

    assert {:ok, %{status: "suspended", actions: actions}} = Agent.proc_detail(node, pid)
    assert "resume" in actions and "suspend" not in actions

    assert {:ok, _} = Agent.proc_act(node, pid, :resume)
    assert {:ok, %{status: "waiting", state: "0"}} = Agent.proc_detail(node, pid)
  end

  test "killing a supervisor asks twice and Beamarium's own processes are left alone",
       %{node: node} do
    text = fn pid -> List.to_string(:erpc.call(node, :erlang, :pid_to_list, [pid])) end
    sup = text.(:erpc.call(node, :erlang, :whereis, [ToyMix.Supervisor]))
    assert {:ok, %{confirm: confirm}} = Agent.proc_detail(node, sup)
    assert confirm =~ "is a supervisor"

    assert {:ok, %{value: _}} = Agent.eval(node, :elixir, "1")
    repl = text.(:erpc.call(node, :erlang, :whereis, [:beamarium_repl]))
    assert {:ok, %{actions: ["gc"]}} = Agent.proc_detail(node, repl)
    assert {:error, "Beamarium needs" <> _} = Agent.proc_act(node, repl, :kill)
  end

  test "a traced function's calls come with their arguments, results and nesting",
       %{node: node, project: project} do
    file = Path.join(project, "lib/toy_mix/counter.ex")
    rel = "lib/toy_mix/counter.ex"

    assert {:ok, [%{function: "bump", arity: 0, line: 6}]} =
             Agent.trace_toggle(node, file, rel, 6)

    assert {:ok, points} = Agent.trace_toggle(node, file, rel, 5)
    assert Enum.map(points, & &1.function) == ["bump", "increment"]

    assert :erpc.call(node, ToyMix.Counter, :bump, []) == 1
    assert {:ok, %{events: events, dropped: 0, notice: nil}} = Agent.trace_take(node, 100)

    assert [
             {:call, 0, "ToyMix.Counter.bump()"},
             {:call, 1, "ToyMix.Counter.increment()"},
             {:return, 1, "1"},
             {:return, 0, "1"}
           ] = Enum.map(events, &{&1.kind, &1.depth, &1.text})

    assert {:ok, [%{function: "increment"}]} = Agent.trace_toggle(node, file, rel, 6)
    assert {:ok, []} = Agent.trace_clear(node)
    assert {:ok, %{points: [], events: []}} = Agent.trace_take(node, 100)
  end

  test "the messages between processes that ran traced functions are traced too",
       %{node: node, project: project} do
    file = Path.join(project, "lib/toy_mix/counter.ex")
    rel = "lib/toy_mix/counter.ex"
    assert {:ok, [%{function: "increment"}]} = Agent.trace_toggle(node, file, rel, 5)
    assert {:ok, [_, %{function: "handle_call"}]} = Agent.trace_toggle(node, file, rel, 13)

    for _ <- 1..2, do: :erpc.call(node, ToyMix.Counter, :bump, [])
    assert {:ok, %{events: events, dropped: 0}} = Agent.trace_take(node, 100)
    events = Enum.sort_by(events, & &1.at_us)

    server = :erpc.call(node, :erlang, :whereis, [ToyMix.Counter])
    server = List.to_string(:erpc.call(node, :erlang, :pid_to_list, [server]))

    shape = fn event ->
      case event do
        %{kind: :send, pid: ^server} -> {:to_caller, event.text}
        %{kind: :send, to: ^server} -> {:to_server, event.text}
        %{kind: kind, function: function} -> {kind, function}
      end
    end

    once = fn n ->
      [
        {:call, "increment"},
        {:to_server, "call :increment"},
        {:call, "handle_call"},
        {:return, "handle_call"},
        {:to_caller, "reply #{n}"},
        {:return, "increment"}
      ]
    end

    assert Enum.map(events, shape) == once.(1) ++ once.(2)
    assert {:ok, []} = Agent.trace_clear(node)
  end

  test "a file the node has no module from cannot be traced", %{node: node, project: project} do
    file = Path.join(project, "lib/toy_mix/nowhere.ex")
    assert {:error, message} = Agent.trace_toggle(node, file, "lib/toy_mix/nowhere.ex", 3)
    assert message =~ "No module on the node comes from this file"
  end

  test "a process id from elsewhere is refused", %{node: node} do
    assert Agent.proc_detail(node, "not a pid") == {:error, "not a process id"}
    assert Agent.proc_detail(node, "<0.999999.0>") == {:error, "the process has exited"}
  end

  test "a restarted core reattaches to a node listed in .beamarium/nodes.json",
       %{root: root, project: project, node: node} do
    assert :erpc.call(node, ToyMix.Counter, :increment, []) == 1
    os_pid = os_pid(root, project)

    [{statem, _}] = Registry.lookup(Beamarium.ProjectNodes, project)
    :ok = DynamicSupervisor.terminate_child(Projects.Supervisor, statem)
    # A fresh core has no distribution yet, and must not need it to read the registry.
    :ok = :net_kernel.stop()

    Projects.open(root, [%{path: project, kind: :mix}], self())
    name = Atom.to_string(node)
    # The node had booted, so it shows as running out of reach until the core reconnects.
    assert %{state: :lost, node: ^name, managed: true} = await_state(project, [:lost, :booting])
    assert %{state: :up, node: ^name} = await_state(project, [:up, :exited])
    assert os_pid(root, project) == os_pid

    {:ok, %{rows: rows}} = Agent.procs(node, :memory, 100)
    %{pid: pid} = Enum.find(rows, &(&1.name == "ToyMix.Counter"))
    assert {:ok, %{state: "1"}} = Agent.proc_detail(node, pid)
    assert {:ok, ^node} = ProjectNode.target(project)
  end

  defp labels(node, lang, code) do
    assert {:ok, %{size: size, items: items}} = Agent.complete(node, lang, code)
    {size, Enum.map(items, & &1.label)}
  end
end
