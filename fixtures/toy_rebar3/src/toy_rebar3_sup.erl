-module(toy_rebar3_sup).
-behaviour(supervisor).

-export([start_link/0, init/1]).

start_link() ->
    supervisor:start_link({local, ?MODULE}, ?MODULE, []).

init([]) ->
    Counter = #{id => toy_rebar3_counter, start => {toy_rebar3_counter, start_link, []}},
    {ok, {#{strategy => one_for_one}, [Counter]}}.
