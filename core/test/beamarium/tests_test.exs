defmodule Beamarium.TestsTest do
  use ExUnit.Case, async: true

  alias Beamarium.Tests

  @moduletag :tmp_dir

  defp write(root, path, text) do
    file = Path.join(root, path)
    File.mkdir_p!(Path.dirname(file))
    File.write!(file, text)
    file
  end

  test "a Mix project runs all its tests, a test file, or the test at a line", %{tmp_dir: root} do
    file = write(root, "test/cart_test.exs", "")
    assert Tests.command(:mix, root, nil, nil) == {:ok, ~w(mix test)}
    assert Tests.command(:mix, root, file, nil) == {:ok, ~w(mix test test/cart_test.exs)}
    assert Tests.command(:mix, root, file, 7) == {:ok, ~w(mix test test/cart_test.exs:7)}
  end

  test "a source file runs its test file, at the top and in an umbrella's app", %{tmp_dir: root} do
    write(root, "test/shop/cart_test.exs", "")
    write(root, "apps/pay/test/pay_test.exs", "")
    source = Path.join(root, "lib/shop/cart.ex")
    assert Tests.command(:mix, root, source, 3) == {:ok, ~w(mix test test/shop/cart_test.exs)}

    assert Tests.command(:umbrella, root, Path.join(root, "apps/pay/lib/pay.ex"), nil) ==
             {:ok, ~w(mix test apps/pay/test/pay_test.exs)}
  end

  test "a file with no tests says which file would hold them", %{tmp_dir: root} do
    assert {:error, message} = Tests.command(:mix, root, Path.join(root, "lib/cart.ex"), nil)
    assert message == "lib/cart.ex has no test file. It would be test/cart_test.exs."

    assert {:error, "mix.exs is not a test file."} =
             Tests.command(:mix, root, Path.join(root, "mix.exs"), nil)
  end

  test "an Erlang module runs its tests, or the test function a line is in", %{tmp_dir: root} do
    file =
      write(root, "test/cart_tests.erl", """
      -module(cart_tests).

      add_test() ->
          ok.

      all_test_() ->
          [].

      helper() ->
          ok.
      """)

    assert Tests.command(:rebar3, root, nil, nil) == {:ok, ~w(rebar3 eunit)}
    assert Tests.command(:rebar3, root, file, nil) == {:ok, ~w(rebar3 eunit --module=cart_tests)}

    assert Tests.command(:rebar3, root, file, 4) ==
             {:ok, ~w(rebar3 eunit --test=cart_tests:add_test)}

    assert Tests.command(:rebar3, root, file, 7) ==
             {:ok, ~w(rebar3 eunit --generator=cart_tests:all_test_)}

    assert Tests.command(:rebar3, root, file, 10) == {:ok, ~w(rebar3 eunit --module=cart_tests)}
    assert Tests.command(:rebar3, root, file, 1) == {:ok, ~w(rebar3 eunit --module=cart_tests)}

    assert {:error, "rebar.config is not an Erlang module."} =
             Tests.command(:rebar3, root, Path.join(root, "rebar.config"), nil)
  end

  test "output goes on in whole lines, without colour codes" do
    sink = %Tests.Sink{id: 4, notify: self()}
    {acc, collect} = Collectable.into(sink)
    acc = collect.(acc, {:cont, "one\ntw"})
    acc = collect.(acc, {:cont, "o \e[32mgreen\e[0m\nthr"})
    collect.(acc, :done)

    texts =
      for _ <- 1..3 do
        assert_receive {:tests, %Beamarium.Protocol.TestOutput{id: 4, text: text}}
        text
      end

    assert texts == ["one\n", "two green\n", "thr"]
  end
end
