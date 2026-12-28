defmodule Beamarium.Agent do
  @moduledoc """
  Puts `beamarium_agent` on a project node and calls it.

  The agent travels as source and compiles with the node's own compiler, because the core's
  OTP release often differs from the project's. A hash of the source rides along as a module
  attribute, so a node that already runs this version is not compiled again.
  """

  alias Beamarium.Protocol

  @source_path Path.expand("../../priv/agent/beamarium_agent.erl", __DIR__)
  @external_resource @source_path
  @source File.read!(@source_path)
  @hash Base.encode16(:erlang.md5(@source), case: :lower)

  @timeout 5_000
  @state_limit 4_096
  @max_limit 1_000
  # The most characters of a value the REPL shows.
  @eval_limit 20_000
  @completion_limit 100
  # A macro is the project's own code, so expanding gets longer than other calls.
  @expand_timeout 15_000

  @doc "Loads the agent on `node` unless this version is already loaded."
  @spec inject(node()) :: {:ok, :compiled | :skipped} | {:error, term()}
  def inject(node) do
    if loaded_hash(node) == @hash, do: {:ok, :skipped}, else: compile(node)
  catch
    kind, reason -> {:error, {kind, reason}}
  end

  @doc "Loads the agent on `node` again, as a new version of it would be."
  @spec reload(node()) :: {:ok, :compiled} | {:error, term()}
  def reload(node) do
    compile(node)
  catch
    kind, reason -> {:error, {kind, reason}}
  end

  @doc """
  Unloads the agent from `node` and ends any process still running its code, so a node
  Beamarium detaches from keeps nothing of it.
  """
  @spec remove(node()) :: :ok | {:error, term()}
  def remove(node) do
    for step <- [:purge, :delete, :purge],
        do: :erpc.call(node, :code, step, [:beamarium_agent], @timeout)

    :ok
  catch
    kind, reason -> {:error, {kind, reason}}
  end

  @doc "The node's OTP release and OS pid."
  @spec info(node()) ::
          {:ok, %{otp_release: String.t(), os_pid: pos_integer()}} | {:error, term()}
  def info(node) do
    case call(node, :info, []) do
      {:ok, %{otp_release: release, os_pid: pid}} = ok
      when is_binary(release) and is_integer(pid) ->
        ok

      {:ok, other} ->
        {:error, {:bad_reply, other}}

      error ->
        error
    end
  end

  @doc "The top `limit` processes by `sort`, and how many processes the node runs."
  @spec procs(node(), :memory | :mailbox | :reductions, non_neg_integer()) ::
          {:ok, %{total: non_neg_integer(), rows: [map()]}} | {:error, term()}
  def procs(node, sort, limit) when sort in [:memory, :mailbox, :reductions] do
    with {:ok, %{total: total, rows: rows}} when is_integer(total) and is_list(rows) <-
           call(node, :procs, [%{sort: sort, limit: min(limit, @max_limit)}]),
         {:ok, rows} <- all(rows, &row/1) do
      {:ok, %{total: total, rows: rows}}
    else
      {:ok, other} -> {:error, {:bad_reply, other}}
      {:error, _} = error -> error
    end
  end

  @doc """
  Evaluates `code` in the node's REPL and waits for it, however long it runs. The reply's
  `output` is what the code printed. Then it has a `value` or an `error`.
  """
  @spec eval(node(), :elixir | :erlang, String.t()) ::
          {:ok, %{output: String.t(), value: String.t() | nil, error: String.t() | nil}}
          | {:error, term()}
  def eval(node, lang, code) when lang in [:elixir, :erlang] and is_binary(code) do
    case call(node, :eval, [%{lang: lang, code: code, limit: @eval_limit}], :infinity) do
      {:ok, %{output: output, value: value, error: error} = reply}
      when is_binary(output) and (is_binary(value) or is_nil(value)) and
             (is_binary(error) or is_nil(error)) ->
        {:ok, Map.take(reply, [:output, :value, :error])}

      {:ok, other} ->
        {:error, {:bad_reply, other}}

      error ->
        error
    end
  end

  @completion_kinds [:variable, :function, :macro, :module, :field]

  @doc """
  The names that `code`, the REPL's input up to the cursor, can end in. An item's `label`
  replaces the last `size` bytes of `code`.
  """
  @spec complete(node(), :elixir | :erlang, String.t()) ::
          {:ok, %{size: non_neg_integer(), items: [map()]}} | {:error, term()}
  def complete(node, lang, code) when lang in [:elixir, :erlang] and is_binary(code) do
    request = %{lang: lang, code: code, limit: @completion_limit}

    with {:ok, %{size: size, items: items}} when is_integer(size) and is_list(items) <-
           call(node, :complete, [request]),
         true <- Enum.all?(items, &completion?/1) do
      {:ok, %{size: size, items: items}}
    else
      {:error, _} = error -> error
      other -> {:error, {:bad_reply, other}}
    end
  end

  defp completion?(%{label: label, kind: kind, detail: detail} = item),
    do:
      map_size(item) == 3 and is_binary(label) and is_binary(detail) and
        kind in @completion_kinds

  defp completion?(_), do: false

  @doc """
  Expands the Elixir macro call at `line` and `column` of `text`, both counted from 1. The
  reply has the macro's `name`, the call expanded `once`, and expanded in `full`.
  """
  @spec expand(node(), String.t(), pos_integer(), pos_integer()) ::
          {:ok, %{name: String.t(), once: String.t(), full: String.t()}} | {:error, term()}
  def expand(node, text, line, column)
      when is_binary(text) and is_integer(line) and is_integer(column) do
    request = %{text: text, line: line, column: column, limit: @eval_limit}

    case call(node, :expand, [request], @expand_timeout) do
      {:ok, %{error: error}} when is_binary(error) ->
        {:error, error}

      {:ok, %{name: name, once: once, full: full}}
      when is_binary(name) and is_binary(once) and is_binary(full) ->
        {:ok, %{name: name, once: once, full: full}}

      {:ok, other} ->
        {:error, {:bad_reply, other}}

      error ->
        error
    end
  end

  @point_keys [:module, :function, :arity, :file, :line]
  @event_keys [:pid, :name, :kind, :module, :function, :arity, :depth, :at_us, :text, :to]

  @doc """
  Traces the function at `line` of `file` on the node, or ends its trace when it has one.
  `rel` is the file's path inside the project. The reply lists every traced function.
  """
  @spec trace_toggle(node(), String.t(), String.t(), pos_integer()) ::
          {:ok, [map()]} | {:error, term()}
  def trace_toggle(node, file, rel, line) do
    points(call(node, :trace_toggle, [%{file: file, rel: rel, line: line}]))
  end

  @doc "Ends every trace on the node."
  @spec trace_clear(node()) :: {:ok, [map()]} | {:error, term()}
  def trace_clear(node), do: points(call(node, :trace_clear, []))

  @doc """
  The traced functions and at most `limit` of the calls they saw since the last take, with
  the number of calls dropped because they came faster than they were taken, and why
  tracing ended, if it did.
  """
  @spec trace_take(node(), pos_integer()) ::
          {:ok, %{points: [map()], events: [map()], dropped: integer(), notice: String.t() | nil}}
          | {:error, term()}
  def trace_take(node, limit) do
    case call(node, :trace_take, [%{limit: limit}]) do
      {:ok, %{points: points, events: events, dropped: dropped, notice: notice}}
      when is_list(points) and is_list(events) and is_integer(dropped) ->
        with {:ok, points} <- all_shaped(points, @point_keys),
             {:ok, events} <- all_shaped(events, @event_keys) do
          notice = if is_binary(notice), do: notice
          {:ok, %{points: points, events: events, dropped: dropped, notice: notice}}
        end

      {:ok, {:error, message}} when is_binary(message) ->
        {:error, message}

      {:ok, other} ->
        {:error, {:bad_reply, other}}

      error ->
        error
    end
  end

  defp points({:ok, %{points: points}}) when is_list(points), do: all_shaped(points, @point_keys)
  defp points({:ok, {:error, message}}) when is_binary(message), do: {:error, message}
  defp points({:ok, other}), do: {:error, {:bad_reply, other}}
  defp points(error), do: error

  defp all_shaped(list, keys) do
    Enum.reduce_while(list, {:ok, []}, fn
      %{} = map, {:ok, acc} ->
        case shaped(map, keys) do
          {:ok, map} -> {:cont, {:ok, [map | acc]}}
          :error -> {:halt, {:error, {:bad_reply, map}}}
        end

      other, _ ->
        {:halt, {:error, {:bad_reply, other}}}
    end)
    |> case do
      {:ok, acc} -> {:ok, Enum.reverse(acc)}
      error -> error
    end
  end

  @doc """
  The documentation of `module`, or of its functions and macros named `function`, as Markdown,
  from the module the node runs. A name the node does not know makes no atom there.
  """
  @spec docs(node(), String.t(), String.t() | nil) :: {:ok, String.t()} | {:error, term()}
  def docs(node, module, function) do
    with {:ok, atom} <- remote_module(node, module),
         {:docs_v1, _, _, _, doc, _, docs} <-
           :erpc.call(node, Code, :fetch_docs, [atom], @timeout) do
      {:ok, docs_text(module, function, doc, docs)}
    else
      {:error, reason} when is_binary(reason) -> {:error, reason}
      {:error, _} -> {:error, "#{module} has no documentation on this node"}
    end
  catch
    :error, {:exception, :undef, _} ->
      {:error, "The node has no Elixir to read documentation with"}

    kind, reason ->
      {:error, {kind, reason}}
  end

  # The node's atom for a module it has loaded or could load.
  defp remote_module(node, name) do
    full = if name =~ ~r/^[A-Z]/, do: "Elixir." <> name, else: String.trim_leading(name, ":")
    known = :erpc.call(node, :code, :where_is_file, [~c"#{full}.beam"], @timeout) != :non_existing

    convert = if known, do: :binary_to_atom, else: :binary_to_existing_atom
    {:ok, :erpc.call(node, :erlang, convert, [full], @timeout)}
  catch
    :error, {:exception, :badarg, _} -> {:error, "The node has no module #{name}"}
  end

  defp docs_text(module, nil, doc, docs) do
    listed =
      for {{kind, _, _} = id, _, signature, doc, _} <- docs,
          kind in [:function, :macro],
          doc != :hidden,
          do: "- `#{signature(id, signature)}` #{doc |> doc_text() |> first_line()}"

    Enum.join(["# #{module}", doc_text(doc), "## Functions", Enum.join(listed, "\n")], "\n\n")
  end

  defp docs_text(module, function, _, docs) do
    found =
      for {{kind, name, _} = id, _, signature, doc, _} <- docs,
          kind in [:function, :macro],
          Atom.to_string(name) == function,
          do: "## `#{signature(id, signature)}`\n\n#{doc_text(doc)}"

    case found do
      [] -> "#{module} documents no function named #{function}"
      _ -> Enum.join(["# #{module}.#{function}" | found], "\n\n")
    end
  end

  defp signature({_, name, arity}, []), do: "#{name}/#{arity}"
  defp signature(_, signature), do: Enum.join(signature, " ")

  # Erlang's documentation is Markdown since OTP 27, and a term before that.
  defp doc_text(%{"en" => text}) when is_binary(text), do: text
  defp doc_text(%{"en" => other}), do: inspect(other, limit: 200, printable_limit: 4_000)
  defp doc_text(_), do: "(no documentation)"

  defp first_line(text), do: text |> String.split("\n", parts: 2) |> hd() |> String.slice(0, 160)

  @doc "Ends the evaluation running in the node's REPL, if one is."
  @spec eval_stop(node()) :: :ok | {:error, term()}
  def eval_stop(node) do
    with {:ok, _} <- call(node, :eval_stop, []), do: :ok
  end

  @doc "One process in detail, its state rendered on the node and cut to a size limit."
  @spec proc_detail(node(), String.t()) :: {:ok, map()} | {:error, term()}
  def proc_detail(node, pid) when is_binary(pid) do
    case call(node, :proc_detail, [pid, %{limit: @state_limit}]) do
      {:ok, {:ok, detail}} -> info_struct(detail)
      {:ok, {:error, reason}} when is_binary(reason) -> {:error, reason}
      {:ok, other} -> {:error, {:bad_reply, other}}
      error -> error
    end
  end

  def state_limit, do: @state_limit

  @doc """
  Kills, garbage-collects, suspends, resumes, or restarts one process. The result says what
  happened and, after a restart, which process to show next.
  """
  @spec proc_act(node(), String.t(), :kill | :gc | :suspend | :resume | :restart) ::
          {:ok, %{note: String.t(), select: String.t() | nil}} | {:error, term()}
  def proc_act(node, pid, action) when is_binary(pid) do
    case call(node, :proc_act, [pid, action]) do
      {:ok, {:ok, note, select}} when is_binary(note) and (is_nil(select) or is_binary(select)) ->
        {:ok, %{note: note, select: select}}

      {:ok, {:error, reason}} when is_binary(reason) ->
        {:error, reason}

      {:ok, other} ->
        {:error, {:bad_reply, other}}

      error ->
        error
    end
  end

  @sync_timeout 30_000

  @type old_code_proc :: %{pid: String.t(), name: String.t()}

  @typedoc """
  What loading one module did. `:blocked` is this sync's code meeting processes on the old
  code, and `:still_blocked` is code an earlier sync loaded that still waits on them.
  """
  @type reload ::
          :loaded
          | %{result: :blocked, procs: [old_code_proc()], loaded: boolean()}
          | %{result: :still_blocked, procs: [old_code_proc()]}
          | %{result: :failed, reason: String.t()}

  @doc """
  Loads every beam in `ebins` whose code differs from what `node` runs, and returns what
  happened to each module that changed. Processes that still run old code are named, never
  killed.
  """
  @spec sync_code(node(), [String.t()]) :: {:ok, [{String.t(), reload()}]} | {:error, term()}
  def sync_code(node, ebins) do
    case call(node, :sync_code, [ebins], @sync_timeout) do
      {:ok, results} when is_list(results) ->
        with {:ok, changed} <- all(results, &synced/1), do: {:ok, Enum.reject(changed, &is_nil/1)}

      {:ok, other} ->
        {:error, {:bad_reply, other}}

      error ->
        error
    end
  end

  @doc "Kills those of `pids` that still run `module`'s old code, then drops that code."
  @spec kill_old_code(node(), String.t(), [String.t()]) ::
          :ok | {:blocked, [map()]} | {:error, term()}
  def kill_old_code(node, module, pids) do
    case call(node, :kill_old_code, [module, pids], @sync_timeout) do
      {:ok, :ok} -> :ok
      {:ok, {:blocked, procs}} when is_list(procs) -> {:blocked, procs}
      {:ok, other} -> {:error, {:bad_reply, other}}
      error -> error
    end
  end

  defp synced({module, :unchanged}) when is_binary(module), do: {:ok, nil}
  defp synced({module, :loaded}) when is_binary(module), do: {:ok, {module, :loaded}}

  defp synced({module, {:blocked, procs, loaded}})
       when is_binary(module) and is_boolean(loaded) do
    if procs?(procs),
      do: {:ok, {module, %{result: :blocked, procs: procs, loaded: loaded}}},
      else: :error
  end

  defp synced({module, {:still_blocked, procs}}) when is_binary(module) do
    if procs?(procs), do: {:ok, {module, %{result: :still_blocked, procs: procs}}}, else: :error
  end

  defp synced({module, {:error, reason}}) when is_binary(module) and is_binary(reason),
    do: {:ok, {module, %{result: :failed, reason: reason}}}

  defp synced(_), do: :error

  defp procs?(procs),
    do:
      is_list(procs) and
        Enum.all?(procs, &match?(%{pid: p, name: n} when is_binary(p) and is_binary(n), &1))

  @typedoc "A diagram graph in the protocol's shape, and the agent's time on the node."
  @type polled :: %{
          graph: %{vertices: [map()], edges: [map()]},
          cost_us: non_neg_integer(),
          pages: map()
        }

  @doc """
  The node, its visible peers without `exclude`, and their connections. A binary error
  means the view cannot go on; any other error is worth another try.
  """
  @spec cluster(node(), [node()]) :: {:ok, polled()} | {:error, term()}
  def cluster(node, exclude), do: graph(call(node, :cluster, [%{exclude: exclude}]))

  @doc """
  The supervision tree of `app`, or of the project's own applications when `nil`.

  `pages` is the `pages` of the last reply for the same tree. With it the agent reads only
  the children shown, and lists a large supervisor again only when it has worked.
  """
  @spec tree(node(), String.t() | nil, pos_integer(), %{String.t() => pos_integer()}, map()) ::
          {:ok, polled()} | {:error, term()}
  def tree(node, app, page_size, shown, pages \\ %{}) do
    options = %{page_size: page_size, shown: shown, pages: pages}
    graph(call(node, :tree, [app || :undefined, options]))
  end

  @doc "`pid` and the processes linked to it or monitoring it either way, to `depth`."
  @spec neighborhood(node(), String.t(), 1 | 2) :: {:ok, polled()} | {:error, term()}
  def neighborhood(node, pid, depth),
    do: graph(call(node, :neighborhood, [pid, %{depth: depth}]))

  defp graph({:ok, %{cost_us: cost_us, vertices: vertices, edges: edges} = reply})
       when is_integer(cost_us) and cost_us >= 0 do
    graph = %{vertices: vertices, edges: edges}

    if Protocol.graph?(graph),
      do: {:ok, %{graph: graph, cost_us: cost_us, pages: pages(reply)}},
      else: {:error, {:bad_reply, reply}}
  end

  defp graph({:ok, {:error, reason}}) when is_binary(reason), do: {:error, reason}
  defp graph({:ok, other}), do: {:error, {:bad_reply, other}}
  defp graph(error), do: error

  defp pages(%{pages: pages}) when is_map(pages), do: pages
  defp pages(_reply), do: %{}

  defp call(node, function, args, timeout \\ @timeout) do
    {:ok, :erpc.call(node, :beamarium_agent, function, args, timeout)}
  catch
    :error, {:erpc, reason} -> {:error, reason}
    :error, {:exception, reason, _stack} -> {:error, {:agent_crashed, reason}}
    :exit, reason -> {:error, {:exit, reason}}
    :throw, value -> {:error, {:throw, value}}
  end

  @row_keys [:pid, :name, :current, :memory, :mailbox, :reductions]
  @info_keys @row_keys ++
               [
                 :status,
                 :initial_call,
                 :links,
                 :monitors,
                 :state,
                 :state_note,
                 :actions,
                 :confirm
               ]
  @actions ~w(kill gc suspend resume restart)

  defp row(%{} = map), do: shaped(map, @row_keys)
  defp row(_), do: :error

  defp info_struct(%{} = map) do
    case shaped(map, @info_keys) do
      {:ok, info} -> {:ok, info}
      :error -> {:error, {:bad_reply, map}}
    end
  end

  defp info_struct(other), do: {:error, {:bad_reply, other}}

  # Every field must be present with the type the protocol says.
  defp shaped(map, keys) do
    if Enum.all?(keys, &field?(&1, Map.get(map, &1, :missing))),
      do: {:ok, Map.take(map, keys)},
      else: :error
  end

  defp field?(key, v) when key in [:memory, :mailbox, :reductions], do: is_integer(v) and v >= 0

  defp field?(key, v) when key in [:links, :monitors],
    do: is_list(v) and Enum.all?(v, &is_binary/1)

  defp field?(key, v) when key in [:state, :state_note, :confirm, :to],
    do: is_nil(v) or is_binary(v)

  defp field?(:actions, v), do: is_list(v) and Enum.all?(v, &(&1 in @actions))
  defp field?(key, v) when key in [:arity, :line, :depth, :at_us], do: is_integer(v) and v >= 0
  defp field?(:kind, v), do: v in [:call, :return, :exception, :send]
  defp field?(_key, v), do: is_binary(v)

  defp all(items, parse) do
    Enum.reduce_while(Enum.reverse(items), {:ok, []}, fn item, {:ok, acc} ->
      case parse.(item) do
        {:ok, v} -> {:cont, {:ok, [v | acc]}}
        :error -> {:halt, {:error, {:bad_reply, item}}}
      end
    end)
  end

  defp loaded_hash(node) do
    if :erpc.call(node, :erlang, :module_loaded, [:beamarium_agent], @timeout) do
      attributes =
        :erpc.call(node, :erlang, :get_module_info, [:beamarium_agent, :attributes], @timeout)

      with [hash] <- Keyword.get(attributes, :beamarium_source_hash), do: hash
    end
  end

  defp compile(node) do
    rpc = fn m, f, a -> :erpc.call(node, m, f, a, @timeout) end
    {:ok, tokens, _} = rpc.(:erl_scan, :string, [String.to_charlist(@source)])

    forms =
      for form_tokens <- split_forms(tokens) do
        {:ok, form} = rpc.(:erl_parse, :parse_form, [form_tokens])
        form
      end

    [{:attribute, anno, :module, _} = module | rest] = forms
    forms = [module, {:attribute, anno, :beamarium_source_hash, [@hash]} | rest]

    case rpc.(:compile, :forms, [forms, [:binary, :return_errors]]) do
      {:ok, mod, beam} ->
        # A REPL evaluation that has run since two versions ago still holds the oldest
        # code, and loading fails while it does. Purging ends that evaluation.
        rpc.(:code, :soft_purge, [mod]) || rpc.(:code, :purge, [mod])
        {:module, ^mod} = rpc.(:code, :load_binary, [mod, ~c"beamarium_agent.erl", beam])
        # The REPL's waiting processes move to the new code, so the next load can purge.
        _ = rpc.(mod, :upgraded, [])
        {:ok, :compiled}

      error ->
        {:error, {:compile, error}}
    end
  end

  defp split_forms(tokens) do
    {forms, last} =
      Enum.reduce(tokens, {[], []}, fn
        {:dot, _} = dot, {forms, current} -> {[Enum.reverse([dot | current]) | forms], []}
        token, {forms, current} -> {forms, [token | current]}
      end)

    [] = last
    Enum.reverse(forms)
  end
end
