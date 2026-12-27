defmodule Beamarium.ToolchainTest do
  # The smoke test sets MISE_TRUSTED_CONFIG_PATHS, which every mise run inherits.
  use ExUnit.Case, async: false

  alias Beamarium.Toolchain

  @moduletag :tmp_dir

  # OTP majors no real machine is likely to run, so a test that ignored the fake mise and
  # found the real erl would fail.
  @pinned_toml 21
  @pinned_tool_versions 22
  @mise_default 23
  @path_erl 24

  setup %{tmp_dir: tmp} do
    root = Path.join(tmp, "project")
    File.mkdir_p!(root)
    erlangs = Path.join(tmp, "erlangs")

    fake_erl(Path.join(erlangs, "21.3.8/bin"), @pinned_toml)
    fake_erl(Path.join(erlangs, "22.3.4/bin"), @pinned_tool_versions)
    fake_erl(Path.join(erlangs, "default/bin"), @mise_default)
    path_bin = fake_erl(Path.join(tmp, "path-bin"), @path_erl)

    %{root: root, mise: fake_mise(tmp, erlangs), path: "#{path_bin}:/usr/bin:/bin"}
  end

  test "a mise.toml pin sets the PATH and the OTP major", ctx do
    File.write!(Path.join(ctx.root, "mise.toml"), ~s([tools]\nerlang = "21.3.8"\n))

    assert %{env: env, otp_major: @pinned_toml} =
             Toolchain.resolve(ctx.root, mise: ctx.mise, path: ctx.path)

    assert env["PATH"] =~ "/erlangs/21.3.8/bin:"
    assert env["FAKE_MISE_ERLANG"] == "21.3.8"
  end

  test "a .tool-versions pin sets the PATH and the OTP major", ctx do
    File.write!(Path.join(ctx.root, ".tool-versions"), "erlang 22.3.4\n")

    assert %{env: env, otp_major: @pinned_tool_versions} =
             Toolchain.resolve(ctx.root, mise: ctx.mise, path: ctx.path)

    assert env["PATH"] =~ "/erlangs/22.3.4/bin:"
  end

  test "mise with no pin gives mise's default Erlang, not the core's PATH", ctx do
    assert %{env: env, otp_major: @mise_default} =
             Toolchain.resolve(ctx.root, mise: ctx.mise, path: ctx.path)

    assert env["FAKE_MISE_ERLANG"] == "default"
  end

  test "a mise that fails falls back to PATH", ctx do
    failing = Path.join(Path.dirname(ctx.mise), "failing-mise")
    File.write!(failing, "#!/bin/sh\necho 'mise: broken' >&2\nexit 1\n")
    File.chmod!(failing, 0o755)
    File.write!(Path.join(ctx.root, "mise.toml"), ~s([tools]\nerlang = "21.3.8"\n))

    assert Toolchain.resolve(ctx.root, mise: failing, path: ctx.path) ==
             %{env: %{"PATH" => ctx.path}, otp_major: @path_erl}
  end

  test "a mise that is not there falls back to PATH", ctx do
    assert Toolchain.resolve(ctx.root, mise: Path.join(ctx.root, "no-mise"), path: ctx.path) ==
             %{env: %{"PATH" => ctx.path}, otp_major: @path_erl}
  end

  test "no mise falls back to PATH", ctx do
    File.write!(Path.join(ctx.root, "mise.toml"), ~s([tools]\nerlang = "21.3.8"\n))

    assert Toolchain.resolve(ctx.root, mise: false, path: ctx.path) ==
             %{env: %{"PATH" => ctx.path}, otp_major: @path_erl}
  end

  test "a mise MIX_HOME without Hex gives way to a MIX_HOME of the user that has it", ctx do
    install = Path.join(ctx.root, "elixir/.mix")
    user = Path.join(ctx.root, "home/.mix")
    File.mkdir_p!(Path.join(user, "archives/hex-2.7.0"))
    mise = Path.join(ctx.root, "mix-mise")

    File.write!(mise, """
    #!/bin/sh
    printf '{"PATH":"/usr/bin:/bin","MIX_HOME":"#{install}","MIX_ARCHIVES":"#{install}/archives"}'
    """)

    File.chmod!(mise, 0o755)
    resolve = fn -> Toolchain.resolve(ctx.root, mise: mise, mix_homes: [user]).env end

    assert %{"MIX_HOME" => ^user, "MIX_ARCHIVES" => archives} = resolve.()
    assert archives == Path.join(user, "archives")

    File.mkdir_p!(Path.join(install, "archives/hex-2.6.0"))
    assert %{"MIX_HOME" => ^install} = resolve.()
  end

  test "no erl at all has no OTP major", ctx do
    assert %{otp_major: nil} = Toolchain.resolve(ctx.root, mise: false, path: ctx.root)
  end

  # Needs mise and an Erlang it installed; test_helper.exs excludes it elsewhere.
  @tag :mise
  test "smoke: the real mise applies a mise.toml pin", %{root: root} do
    previous = System.get_env("MISE_TRUSTED_CONFIG_PATHS")
    System.put_env("MISE_TRUSTED_CONFIG_PATHS", root)

    on_exit(fn ->
      if previous,
        do: System.put_env("MISE_TRUSTED_CONFIG_PATHS", previous),
        else: System.delete_env("MISE_TRUSTED_CONFIG_PATHS")
    end)

    {out, 0} = System.cmd("mise", ["latest", "--installed", "erlang"])
    version = String.trim(out)
    {major, _} = Integer.parse(version)
    File.write!(Path.join(root, "mise.toml"), ~s([tools]\nerlang = "#{version}"\n))

    assert %{env: env, otp_major: ^major} = Toolchain.resolve(root)
    assert env["PATH"] |> String.split(":") |> Enum.any?(&(&1 =~ "/erlang/#{version}/"))
  end

  defp fake_erl(bin, major) do
    File.mkdir_p!(bin)
    erl = Path.join(bin, "erl")
    File.write!(erl, "#!/bin/sh\nprintf #{major}\n")
    File.chmod!(erl, 0o755)
    bin
  end

  # Reads the pin in its working directory the way mise does, and prints an `env --json`
  # whose PATH starts with that Erlang's bin.
  defp fake_mise(tmp, erlangs) do
    mise = Path.join(tmp, "mise")

    File.write!(mise, """
    #!/bin/sh
    [ "$1 $2" = "env --json" ] || exit 2
    if [ -f mise.toml ]; then
      v=$(sed -n 's/^erlang = "\\(.*\\)"$/\\1/p' mise.toml)
    elif [ -f .tool-versions ]; then
      v=$(sed -n 's/^erlang //p' .tool-versions)
    else
      v=default
    fi
    printf '{"PATH":"%s/%s/bin:/usr/bin:/bin","FAKE_MISE_ERLANG":"%s","N":1}' "#{erlangs}" "$v" "$v"
    """)

    File.chmod!(mise, 0o755)
    mise
  end
end
