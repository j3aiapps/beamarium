defmodule Beamarium.CoreProcessTest do
  # Runs the real core as an OS process against a socket this test owns.
  use ExUnit.Case, async: false

  alias Beamarium.Protocol
  alias Beamarium.Protocol.{Hello, OpenWorkspace, Workspace}

  @core_dir Path.expand("../..", __DIR__)
  @fixture Path.expand("../../../fixtures/toy_mix", __DIR__)

  @tag timeout: 120_000
  test "the core ignores a message meant for the shell and exits when the socket closes" do
    dir = Path.join(System.tmp_dir!(), "bm-core-test-#{System.unique_integer([:positive])}")
    File.mkdir_p!(dir)
    on_exit(fn -> File.rm_rf!(dir) end)
    path = Path.join(dir, "core.sock")

    {:ok, listener} =
      :gen_tcp.listen(0, [:binary, ifaddr: {:local, path}, packet: 4, active: false])

    port =
      Port.open({:spawn_executable, System.find_executable("elixir")}, [
        :exit_status,
        :stderr_to_stdout,
        cd: @core_dir,
        env: [{~c"BEAMARIUM_SOCKET", String.to_charlist(path)}, {~c"MIX_ENV", ~c"test"}],
        args: ["-S", "mix", "run", "--no-compile", "--no-deps-check", "--no-halt"]
      ])

    {:ok, socket} = :gen_tcp.accept(listener, 60_000)
    {:ok, frame} = :gen_tcp.recv(socket, 0, 5_000)
    assert {:ok, %Hello{}} = Protocol.decode(frame)

    :ok = :gen_tcp.send(socket, Protocol.encode(%Hello{os_pid: 1}))
    :ok = :gen_tcp.send(socket, Protocol.encode(%OpenWorkspace{id: 1, root: @fixture}))
    {:ok, frame} = :gen_tcp.recv(socket, 0, 5_000)
    assert {:ok, %Workspace{id: 1, root: @fixture}} = Protocol.decode(frame)

    :ok = :gen_tcp.close(socket)
    assert_receive {^port, {:exit_status, 0}}, 10_000
  end
end
