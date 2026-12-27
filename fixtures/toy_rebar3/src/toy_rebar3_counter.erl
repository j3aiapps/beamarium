-module(toy_rebar3_counter).
-behaviour(gen_server).

-export([start_link/0, increment/0]).
-export([init/1, handle_call/3, handle_cast/2]).

start_link() ->
    gen_server:start_link({local, ?MODULE}, ?MODULE, 0, []).

increment() ->
    gen_server:call(?MODULE, increment).

init(Count) ->
    {ok, Count}.

handle_call(increment, _From, Count) ->
    {reply, Count + 1, Count + 1}.

handle_cast(_Msg, Count) ->
    {noreply, Count}.
