# The one real-mise smoke test needs mise and an Erlang that mise installed. The pin tests
# use a fake mise and run everywhere.
mise_erlang? =
  System.find_executable("mise") != nil and
    match?({out, 0} when out != "\n", System.cmd("mise", ["latest", "--installed", "erlang"]))

ExUnit.start(exclude: if(mise_erlang?, do: [], else: [:mise]))

Code.require_file("support/node_case.exs", __DIR__)
