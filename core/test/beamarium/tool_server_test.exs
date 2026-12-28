defmodule Beamarium.ToolServerTest do
  use ExUnit.Case, async: false

  import Beamarium.NodeCase

  alias Beamarium.{ProjectNode, ToolServer}

  @moduletag timeout: 180_000

  setup_all do
    {root, project} = compiled_copy("toy_mix")
    dir = Path.join(System.tmp_dir!(), "bm-tools-#{System.unique_integer([:positive])}")
    File.mkdir_p!(dir)
    path = Path.join(dir, "tools.sock")
    start_supervised!({ToolServer, path})

    on_exit(fn ->
      File.rm_rf!(root)
      File.rm_rf!(dir)
    end)

    %{root: root, project: project, path: path}
  end

  setup %{root: root, project: project, path: path} do
    open(root, project)
    on_exit(fn -> stop(root, project) end)

    {:ok, socket} =
      :gen_tcp.connect({:local, path}, 0, [
        :binary,
        packet: :line,
        active: false,
        buffer: 1_000_000
      ])

    %{socket: socket}
  end

  defp ask(socket, method, params) do
    id = System.unique_integer([:positive])
    message = %{jsonrpc: "2.0", id: id, method: method, params: params}
    :ok = :gen_tcp.send(socket, [JSON.encode!(message), "\n"])
    {:ok, line} = :gen_tcp.recv(socket, 0, 30_000)
    %{"id" => ^id} = reply = JSON.decode!(line)
    reply
  end

  # Other test modules leave projects open, so each call names its own.
  defp tool(socket, project, name, args \\ %{}) do
    args = Map.put_new(args, :project, project)

    %{"result" => %{"content" => [%{"text" => text}], "isError" => failed}} =
      ask(socket, "tools/call", %{name: name, arguments: args})

    {if(failed, do: :error, else: :ok), text}
  end

  test "the handshake, a split line and an unknown method", %{socket: socket} do
    assert %{"result" => %{"protocolVersion" => "2025-06-18", "serverInfo" => _}} =
             ask(socket, "initialize", %{protocolVersion: "2025-06-18"})

    :ok = :gen_tcp.send(socket, ~s|{"jsonrpc":"2.0","method":"notifications/initialized"}\n{"js|)
    Process.sleep(50)
    :ok = :gen_tcp.send(socket, ~s|onrpc":"2.0","id":7,"method":"ping"}\n|)
    {:ok, line} = :gen_tcp.recv(socket, 0, 5_000)
    assert %{"id" => 7, "result" => %{}} = JSON.decode!(line)
    assert %{"error" => %{"code" => -32601}} = ask(socket, "nope", %{})
  end

  test "only the tools that change nothing are marked as reading", %{socket: socket} do
    %{"result" => %{"tools" => tools}} = ask(socket, "tools/list", %{})
    asks = for t <- tools, not t["annotations"]["readOnlyHint"], do: t["name"]
    assert asks == ["trace_function", "evaluate"]
  end

  test "with no node up a tool says how to start one", %{socket: socket, project: project} do
    assert {:error, "The node is not up." <> _} =
             tool(socket, project, "list_processes", %{sort: "memory"})

    assert {:ok, text} = tool(socket, project, "node_status")
    assert %{"state" => "not up"} = Enum.find(JSON.decode!(text), &(&1["project"] == project))
  end

  test "the tools read, run and trace on the node", %{socket: socket, project: project} do
    start_up(project)
    assert {:ok, node} = ProjectNode.target(project)
    assert {:ok, text} = tool(socket, project, "node_status")
    shown = Enum.find(JSON.decode!(text), &(&1["project"] == project))
    assert %{"state" => "up", "node" => name} = shown
    assert name == Atom.to_string(node)

    assert {:ok, text} = tool(socket, project, "list_processes", %{sort: "memory", limit: 200})
    assert %{"rows" => rows} = JSON.decode!(text)
    assert %{"pid" => pid} = Enum.find(rows, &(&1["name"] == "ToyMix.Counter"))

    assert {:ok, text} = tool(socket, project, "process_detail", %{pid: pid})
    assert %{"state" => "0"} = JSON.decode!(text)
    html = pid |> String.replace("<", "&lt;") |> String.replace(">", "&gt;")
    assert {:ok, _} = tool(socket, project, "process_detail", %{pid: html})
    assert {:ok, text} = tool(socket, project, "supervision_tree")
    assert text =~ "ToyMix.Counter"
    assert {:ok, _} = tool(socket, project, "process_neighborhood", %{pid: pid})

    assert {:ok, text} =
             tool(socket, project, "module_docs", %{module: "Enum", function: "map_join"})

    assert text =~ "map_join(enumerable, joiner"
    assert {:ok, text} = tool(socket, project, "module_docs", %{module: "lists"})
    assert text =~ "reverse"

    assert {:error, "The node has no module Nope.Zz"} =
             tool(socket, project, "module_docs", %{module: "Nope.Zz"})

    file = Path.join(project, "lib/toy_mix/counter.ex")
    line = file |> File.read!() |> String.split("\n") |> Enum.find_index(&(&1 =~ "def increment"))
    # The shell hears of the trace too, by way of the server this process stands in for.
    Process.register(self(), Beamarium.ProtocolServer)
    assert {:ok, text} = tool(socket, project, "trace_function", %{file: file, line: line + 1})
    assert text =~ "increment"

    assert {:ok, text} =
             tool(socket, project, "evaluate", %{
               language: "elixir",
               code: "ToyMix.Counter.increment()"
             })

    assert %{"value" => "1", "error" => nil} = JSON.decode!(text)
    assert_receive {:tracing, %{events: [%{function: "increment"} | _]}}, 5_000
    assert {:ok, text} = tool(socket, project, "recent_calls")
    assert text =~ ~s|"function":"increment"|
  end

  test "bad arguments and unknown tools are refused", %{socket: socket, project: project} do
    assert {:error, "list_processes needs sort"} = tool(socket, project, "list_processes")

    assert {:error, "sort has" <> _} =
             tool(socket, project, "list_processes", %{sort: "zz_unknown"})

    assert {:error, "limit has" <> _} =
             tool(socket, project, "list_processes", %{sort: "memory", limit: 100_000})

    assert {:error, "There is no tool nope"} = tool(socket, project, "nope")

    assert {:error, "/nope is not an open project"} =
             tool(socket, project, "list_processes", %{sort: "memory", project: "/nope"})
  end
end
