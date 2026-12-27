# Compiles the Mix project in the current folder the way `mix compile` does, and writes what
# Beamarium needs as an Erlang term to the file named by the first argument: the status, the
# diagnostics with paths relative to the project, the ebin folders of the project's own apps,
# and the error that stopped the build before it could compile, if one did. The other
# arguments are the files saved since the last build, relative to the project. Runs under the
# project's own Elixir, so it uses only Mix's public API. It defines no module, because
# compiling one would cost every build tens of milliseconds.

[out | saved] = System.argv()
saved = Enum.map(saved, &Path.expand/1)

# Mix takes a source whose size and mtime, in whole seconds, match its last compile's as
# compiled, so a same-size save within that second would be lost. Such a file gets an mtime
# one second earlier, which Mix takes as a change and then compares by content. An Erlang
# source compiles when its beam is gone.
forget = fn app_dir, build_lib, app ->
  manifest = Path.join([build_lib, Atom.to_string(app), ".mix", "compile.elixir"])
  {_, sources} = Mix.Compilers.Elixir.read_manifest(manifest)

  compiled =
    for {source, record} <- sources,
        is_tuple(record) and elem(record, 0) == :source,
        into: %{},
        do: {Path.expand(source, app_dir), elem(record, 2)}

  for path <- saved, String.starts_with?(path, app_dir <> "/") do
    last = compiled[path]

    case {Path.extname(path), File.stat(path, time: :posix)} do
      {".erl", _} ->
        beam = Path.basename(path, ".erl") <> ".beam"
        File.rm(Path.join([build_lib, Atom.to_string(app), "ebin", beam]))

      {_, {:ok, %{mtime: ^last}}} ->
        File.touch(path, last - 1)

      _ ->
        :ok
    end
  end
end

# Mix places an exception raised while compiling, such as `@impl` inside a function, at line
# 0, and the real line is in the stacktrace.
position = fn %{position: position, file: file} = d ->
  case position do
    {line, column} when line > 0 ->
      {line, column}

    line when is_integer(line) and line > 0 ->
      {line, nil}

    _ ->
      line =
        Enum.find_value(Map.get(d, :stacktrace) || [], fn
          {_, _, _, location} when is_list(location) ->
            at = location[:file]
            line = location[:line]
            if at && line && file && Path.expand(to_string(at)) == Path.expand(file), do: line

          _ ->
            nil
        end)

      {line, nil}
  end
end

compile = fn ->
  Mix.Task.run("loadconfig")
  build_lib = Path.join(Mix.Project.build_path(), "lib")

  apps =
    if Mix.Project.umbrella?(),
      do: Mix.Project.apps_paths(),
      else: %{Mix.Project.config()[:app] => "."}

  for {app, dir} <- apps, do: forget.(Path.expand(dir), build_lib, app)

  # An umbrella returns one result per app.
  results =
    case Mix.Task.run("compile", ["--return-errors"]) do
      results when is_list(results) -> results
      result -> [result]
    end

  status = if Enum.any?(results, &match?({:error, _}, &1)), do: :error, else: :ok

  diagnostics =
    for {_, ds} when is_list(ds) <- results, d <- ds do
      {line, column} = position.(d)

      %{
        file: d.file && Path.relative_to(Path.expand(d.file), File.cwd!()),
        line: line,
        column: column,
        severity: d.severity,
        message: IO.chardata_to_string(d.message)
      }
    end

  ebins =
    Enum.map(Map.keys(apps), &Path.join([build_lib, Atom.to_string(&1), "ebin"])) ++
      [Mix.Project.consolidation_path()]

  %{status: status, diagnostics: diagnostics, ebins: Enum.filter(ebins, &File.dir?/1)}
end

Mix.start()

result =
  try do
    Mix.Project.in_project(:beamarium_build, ".", fn _ -> compile.() end)
  rescue
    e -> %{status: :error, diagnostics: [], ebins: [], error: Exception.message(e)}
  catch
    kind, reason ->
      %{status: :error, diagnostics: [], ebins: [], error: Exception.format_banner(kind, reason)}
  end

File.write!(out, :erlang.term_to_binary(result))
