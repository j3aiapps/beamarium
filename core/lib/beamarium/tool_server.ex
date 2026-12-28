defmodule Beamarium.ToolServer do
  @moduledoc """
  Serves `Beamarium.AssistantTools` over MCP, one JSON-RPC message a line, on a Unix socket
  beside the shell's. That folder is open to this user alone. `beamarium --tools <socket>`
  joins the socket to the standard input and output that an assistant speaks MCP on.
  """
  require Logger

  alias Beamarium.AssistantTools

  @versions ~w(2025-11-25 2025-06-18 2025-03-26 2024-11-05)

  # Without the tools the core still has all its other work, so this never restarts and
  # never counts against the supervisor.
  def child_spec(path) do
    %{id: __MODULE__, start: {__MODULE__, :start_link, [path]}, restart: :temporary}
  end

  def start_link(path) do
    _ = File.rm(path)

    case :gen_tcp.listen(0, [:binary, active: false, packet: :raw, ifaddr: {:local, path}]) do
      {:ok, listener} ->
        pid = spawn_link(fn -> receive(do: (:go -> accept(listener))) end)
        :ok = :gen_tcp.controlling_process(listener, pid)
        send(pid, :go)
        {:ok, pid}

      {:error, reason} ->
        Logger.error("the assistant has no node tools: #{inspect(reason)}")
        :ignore
    end
  end

  defp accept(listener) do
    {:ok, socket} = :gen_tcp.accept(listener)
    pid = spawn(fn -> receive(do: (:go -> serve(socket, []))) end)
    :ok = :gen_tcp.controlling_process(socket, pid)
    send(pid, :go)
    accept(listener)
  end

  defp serve(socket, held) do
    case :gen_tcp.recv(socket, 0) do
      {:ok, data} ->
        case :binary.split(data, "\n", [:global]) do
          [part] ->
            serve(socket, [held, part])

          [first | rest] ->
            {lines, [last]} = Enum.split(rest, -1)
            Enum.each([IO.iodata_to_binary([held, first]) | lines], &line(socket, &1))
            serve(socket, [last])
        end

      {:error, _} ->
        :ok
    end
  end

  # Each request has its own process, since an evaluation runs as long as its code does.
  defp line(socket, line) do
    spawn(fn ->
      with {:ok, message} <- JSON.decode(line), %{} = reply <- answer(message) do
        :gen_tcp.send(socket, [JSON.encode!(reply), "\n"])
      end
    end)
  end

  @doc "The reply to one JSON-RPC message, or nil for one that takes none."
  def answer(%{"id" => id, "method" => method} = message) do
    case result(method, Map.get(message, "params", %{})) do
      {:ok, result} -> %{jsonrpc: "2.0", id: id, result: result}
      {:error, code, text} -> %{jsonrpc: "2.0", id: id, error: %{code: code, message: text}}
    end
  end

  def answer(_), do: nil

  defp result("initialize", params) do
    asked = params["protocolVersion"]

    {:ok,
     %{
       protocolVersion: if(asked in @versions, do: asked, else: hd(@versions)),
       capabilities: %{tools: %{}},
       serverInfo: %{name: "beamarium", version: version()}
     }}
  end

  defp result("ping", _), do: {:ok, %{}}
  defp result("tools/list", _), do: {:ok, %{tools: AssistantTools.list()}}

  defp result("tools/call", %{"name" => name} = params) do
    {text, failed} =
      try do
        case AssistantTools.call(name, params["arguments"] || %{}) do
          {:ok, text} -> {text, false}
          {:error, text} -> {text, true}
        end
      rescue
        e -> {"#{name} failed: #{Exception.message(e)}", true}
      end

    {:ok, %{content: [%{type: "text", text: text}], isError: failed}}
  end

  defp result(method, _), do: {:error, -32601, "no method #{method}"}

  defp version, do: :beamarium_core |> Application.spec(:vsn) |> to_string()
end
