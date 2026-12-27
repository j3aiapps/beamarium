defmodule Beamarium.NodeRegistry do
  @moduledoc """
  Reads and writes `.beamarium/nodes.json` in a workspace: each managed node's name, cookie,
  OS pid, and state folder, by project. A core that starts later reattaches to these nodes.

  One process does every write, through a temp file and a rename, so two projects' nodes in
  one workspace never lose each other's entry. The folder holds a cookie, so only this user
  can read it, and it ignores itself in git.
  """
  use GenServer

  @type entry :: %{
          node: String.t(),
          cookie: String.t(),
          os_pid: pos_integer() | nil,
          dir: String.t(),
          spawned_at: integer()
        }

  def start_link(_), do: GenServer.start_link(__MODULE__, nil, name: __MODULE__)

  @spec lookup(Path.t(), Path.t()) :: entry() | nil
  def lookup(root, project), do: Map.get(read(root), project)

  @spec put(Path.t(), Path.t(), entry()) :: :ok
  def put(root, project, entry), do: GenServer.call(__MODULE__, {:put, root, project, entry})

  @spec delete(Path.t(), Path.t()) :: :ok
  def delete(root, project), do: GenServer.call(__MODULE__, {:delete, root, project})

  @doc """
  The folder for Beamarium's files in `root`, created on first use. Its mode is set on every
  call, so a folder another tool opened up is closed again before a cookie goes in.
  """
  @spec dir(Path.t()) :: Path.t()
  def dir(root) do
    dir = Path.join(root, ".beamarium")
    File.mkdir_p!(dir)
    File.chmod!(dir, 0o700)
    ignore = Path.join(dir, ".gitignore")
    unless File.exists?(ignore), do: File.write!(ignore, "*\n")
    dir
  end

  @impl true
  def init(nil), do: {:ok, nil}

  @impl true
  def handle_call({:put, root, project, entry}, _from, nil) do
    write(root, Map.put(read(root), project, entry))
    {:reply, :ok, nil}
  end

  def handle_call({:delete, root, project}, _from, nil) do
    nodes = read(root)
    if Map.has_key?(nodes, project), do: write(root, Map.delete(nodes, project))
    {:reply, :ok, nil}
  end

  defp file(root), do: Path.join([root, ".beamarium", "nodes.json"])

  # A file that does not parse, or an entry missing a field, counts as absent: the node it
  # named is then not reattached, which is what happens when the file is gone.
  defp read(root) do
    with {:ok, text} <- File.read(file(root)),
         {:ok, %{} = nodes} <- JSON.decode(text) do
      for {project, raw} <- nodes, entry <- List.wrap(entry(raw)), into: %{}, do: {project, entry}
    else
      _ -> %{}
    end
  end

  defp entry(%{"node" => n, "cookie" => c, "dir" => d, "spawned_at" => t} = e)
       when is_binary(n) and is_binary(c) and is_binary(d) and is_integer(t) do
    pid = e["os_pid"]
    %{node: n, cookie: c, dir: d, spawned_at: t, os_pid: if(is_integer(pid), do: pid)}
  end

  defp entry(_), do: nil

  defp write(root, nodes) do
    path = Path.join(dir(root), "nodes.json")
    tmp = "#{path}.#{System.unique_integer([:positive])}.tmp"
    File.write!(tmp, JSON.encode!(nodes))
    File.chmod!(tmp, 0o600)
    File.rename!(tmp, path)
  end
end
