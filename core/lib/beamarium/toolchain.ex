defmodule Beamarium.Toolchain do
  @moduledoc """
  The project's own toolchain: the environment its tools run in and its OTP major.

  The environment comes from `mise env --json` in the project root, so a `mise.toml` or
  `.tool-versions` pin applies. Without mise, or when mise fails, it is the core's `PATH`.

  mise points `MIX_HOME` and `MIX_ARCHIVES` into the Elixir install, where Hex is missing
  unless it was installed again for that version, and without Hex no project with Hex
  dependencies builds. When that install has no Hex, the environment uses the `MIX_HOME`
  where the user's Mix keeps it: the core's own, or `~/.mix`.
  """

  require Logger

  @mise_timeout 10_000
  @erl_timeout 10_000
  @otp_release ~S{io:format("~s", [erlang:system_info(otp_release)]), halt().}

  @type t :: %{env: %{String.t() => String.t()}, otp_major: pos_integer() | nil}

  @doc """
  Options, for tests: `:mise` is the mise executable or `false` for none, `:path` is the
  `PATH` to fall back to, and `:mix_homes` are the `MIX_HOME`s to look for Hex in when the
  install has none.
  """
  @spec resolve(Path.t(), keyword()) :: t()
  def resolve(root, opts \\ []) do
    mise = Keyword.get_lazy(opts, :mise, &find_mise/0)
    fallback = %{"PATH" => Keyword.get_lazy(opts, :path, fn -> System.get_env("PATH", "") end)}
    env = (mise && mise_env(mise, root)) || fallback
    env = with_hex(env, Keyword.get_lazy(opts, :mix_homes, &user_mix_homes/0))
    %{env: env, otp_major: otp_major(env)}
  end

  defp user_mix_homes do
    Enum.reject([System.get_env("MIX_HOME"), Path.expand("~/.mix")], &is_nil/1)
  end

  defp with_hex(%{"MIX_HOME" => _} = env, homes), do: pick_hex(env, homes)
  defp with_hex(%{"MIX_ARCHIVES" => _} = env, homes), do: pick_hex(env, homes)
  defp with_hex(env, _homes), do: env

  defp pick_hex(env, homes) do
    archives = env["MIX_ARCHIVES"] || Path.join(env["MIX_HOME"] || "", "archives")

    with false <- hex?(archives),
         home when is_binary(home) <- Enum.find(homes, &hex?(Path.join(&1, "archives"))) do
      Map.merge(env, %{"MIX_HOME" => home, "MIX_ARCHIVES" => Path.join(home, "archives")})
    else
      _ -> env
    end
  end

  defp hex?(archives), do: Path.wildcard(Path.join(archives, "hex-*")) != []

  # A shell launched from the Dock has no login PATH, so look where mise installs itself too.
  defp find_mise do
    System.find_executable("mise") ||
      Enum.find(
        ["/opt/homebrew/bin/mise", "/usr/local/bin/mise", Path.expand("~/.local/bin/mise")],
        &File.exists?/1
      ) || false
  end

  defp mise_env(mise, root) do
    case run(mise, ["env", "--json"], [cd: root], @mise_timeout) do
      {:ok, out} ->
        case JSON.decode(out) do
          {:ok, %{} = env} -> Map.filter(env, fn {k, v} -> is_binary(k) and is_binary(v) end)
          _ -> log_fallback(root, "mise printed no JSON object")
        end

      {:error, reason} ->
        log_fallback(root, reason)
    end
  end

  defp log_fallback(root, reason) do
    Logger.warning("mise env in #{root} failed, using PATH: #{inspect(reason)}")
    nil
  end

  defp otp_major(env) do
    with erl when is_binary(erl) <- find_in_path("erl", Map.get(env, "PATH", "")),
         {:ok, out} <-
           run(erl, ["-noshell", "-eval", @otp_release], [env: Map.to_list(env)], @erl_timeout),
         {major, ""} <- Integer.parse(String.trim(out)) do
      major
    else
      _ -> nil
    end
  end

  defp find_in_path(name, path) do
    path
    |> String.split(":", trim: true)
    |> Enum.map(&Path.join(&1, name))
    |> Enum.find(&executable?/1)
  end

  defp executable?(file) do
    case File.stat(file) do
      {:ok, %File.Stat{type: :regular, mode: mode}} -> Bitwise.band(mode, 0o111) != 0
      _ -> false
    end
  end

  defp run(cmd, args, opts, timeout) do
    task =
      Task.async(fn ->
        try do
          System.cmd(cmd, args, opts)
        rescue
          e -> {:raised, Exception.message(e)}
        end
      end)

    case Task.yield(task, timeout) || Task.shutdown(task, :brutal_kill) do
      {:ok, {:raised, message}} -> {:error, message}
      {:ok, {out, 0}} -> {:ok, out}
      {:ok, {out, status}} -> {:error, {:exit, status, out}}
      nil -> {:error, :timeout}
    end
  end
end
