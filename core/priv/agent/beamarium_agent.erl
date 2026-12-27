%% Runs on the project node. The core sends this file as source and compiles it there with
%% the node's own compiler, so it must build on every OTP release Beamarium supports.
%% Every function renders user terms to strings here, with a size limit, so the core never
%% holds a term it cannot decode and never copies an unbounded one. The core parses the
%% file form by form without the preprocessor, so it uses no macros or includes.
-module(beamarium_agent).

-export([info/0, procs/1, proc_detail/2, cluster/1, tree/2, tree_page/3, neighborhood/2,
         sync_code/1, kill_old_code/2, expand/1, eval/1, eval_stop/0, complete/1, upgraded/0,
         repl_keeper/0, repl_keep/1, repl_worker/0, repl_io/2, trace_toggle/1, trace_clear/0, trace_take/1,
         tracer/0, trace_keep/1, proc_act/2]).

info() ->
    #{otp_release => list_to_binary(erlang:system_info(otp_release)),
      os_pid => list_to_integer(os:getpid())}.

%% The top `limit` processes by `sort`. Only the sort key is read for every process; the
%% names and current functions only for the rows returned.
procs(#{sort := Sort, limit := Limit}) ->
    Item = sort_item(Sort),
    %% Keeps only the top `Limit` while folding, so a node with a million processes costs
    %% memory for `Limit` entries, not a million.
    {Total, Top} = lists:foldl(
        fun(Pid, {N, Set}) ->
            case erlang:process_info(Pid, Item) of
                {Item, Value} -> {N + 1, keep_top({Value, Pid}, Set, Limit)};
                undefined -> {N, Set}
            end
        end,
        {0, gb_sets:empty()},
        erlang:processes()),
    %% A row reads its process again, so the rows sort by what they show.
    Key = sort_key(Sort),
    Rows = lists:keysort(1, [{maps:get(Key, R), R} || {_, Pid} <- gb_sets:to_list(Top),
                                                      R <- [row(Pid)], R =/= gone]),
    #{total => Total, rows => [R || {_, R} <- lists:reverse(Rows)]}.

keep_top(_Entry, Set, 0) ->
    Set;
keep_top(Entry, Set, Limit) ->
    Added = gb_sets:add(Entry, Set),
    case gb_sets:size(Added) > Limit of
        true -> gb_sets:delete(gb_sets:smallest(Added), Added);
        false -> Added
    end.

sort_key(memory) -> memory;
sort_key(mailbox) -> mailbox;
sort_key(reductions) -> reductions.

sort_item(memory) -> memory;
sort_item(mailbox) -> message_queue_len;
sort_item(reductions) -> reductions.

row(Pid) ->
    case erlang:process_info(Pid, [registered_name, initial_call, current_function, memory,
                                   message_queue_len, reductions]) of
        undefined ->
            gone;
        Info ->
            #{pid => pid_text(Pid),
              name => name(Pid, Info),
              current => mfa_text(proplists:get_value(current_function, Info)),
              memory => proplists:get_value(memory, Info),
              mailbox => proplists:get_value(message_queue_len, Info),
              reductions => proplists:get_value(reductions, Info)}
    end.

%% `Limit` caps the rendered state in characters.
proc_detail(PidText, #{limit := Limit}) ->
    case parse_pid(PidText) of
        error ->
            {error, <<"not a process id">>};
        Pid ->
            Items = [registered_name, status, memory, message_queue_len, reductions,
                     current_function, initial_call, links, monitors],
            case erlang:process_info(Pid, Items) of
                undefined ->
                    {error, <<"the process has exited">>};
                Info ->
                    Get = fun(K) -> proplists:get_value(K, Info) end,
                    Current = waits_in(Pid, Get(current_function)),
                    {State, Note} = state(Pid, Current, Limit),
                    Status = case suspended(Current) of
                        true -> <<"suspended">>;
                        false -> atom_to_binary(Get(status), utf8)
                    end,
                    {ok, #{pid => pid_text(Pid),
                           name => name(Pid, Info),
                           status => Status,
                           actions => proc_actions(Pid, Current),
                           confirm => kill_confirm(Pid, name(Pid, Info)),
                           memory => Get(memory),
                           mailbox => Get(message_queue_len),
                           reductions => Get(reductions),
                           current => mfa_text(Get(current_function)),
                           initial_call => mfa_text(initial_call(Pid, Get(initial_call))),
                           links => pids_text(Get(links)),
                           monitors => pids_text([P || {process, P} <- Get(monitors)]),
                           state => State,
                           state_note => Note}}
            end
    end.

%% What the IDE may do to a process. Suspending goes through sys, so a suspended process
%% still answers system messages and the IDE can read and resume it.
proc_actions(Pid, Current) ->
    case own(Pid) of
        true ->
            [<<"gc">>];
        false ->
            Pause = case {otp_loop(Current), suspended(Current)} of
                {_, true} -> [<<"resume">>];
                {true, false} -> [<<"suspend">>];
                _ -> []
            end,
            Restart = case supervisor_of(Pid) of
                {ok, _} -> [<<"restart">>];
                none -> []
            end,
            [<<"kill">>, <<"gc">>] ++ Pause ++ Restart
    end.

otp_loop({M, _, _}) -> lists:member(M, [gen_server, gen_statem, gen_event]);
otp_loop(_) -> false.

%% The loop a process waits in. A hibernating process shows only the hibernation, whether it
%% is idle or suspended, so one that is known to be an OTP process is asked.
waits_in(Pid, {erlang, hibernate, 3} = Current) ->
    case is_supervisor(Pid) orelse is_behaviour(initial_call(Pid, undefined)) of
        true ->
            try sys:get_status(Pid, 1000) of
                {status, _, _, [_, suspended | _]} -> {sys, suspend_loop_hib, 6};
                _ -> {gen_server, loop, 7}
            catch
                _:_ -> Current
            end;
        false ->
            Current
    end;
waits_in(_Pid, Current) ->
    Current.

is_behaviour({M, init, 1}) ->
    try M:module_info(attributes) of
        Attributes ->
            Declared = [B || {K, Bs} <- Attributes, K =:= behaviour orelse K =:= behavior, B <- Bs],
            lists:any(fun(B) ->
                lists:member(B, [gen_server, gen_statem, gen_event, 'Elixir.GenServer'])
            end, Declared)
    catch
        error:undef -> false
    end;
is_behaviour(_) ->
    false.

suspended({sys, F, _}) -> F =:= suspend_loop orelse F =:= suspend_loop_hib;
suspended(_) -> false.

%% Why a kill needs a second press, or nil when it does not.
kill_confirm(Pid, Name) ->
    Vital = [whereis(init), whereis(erts_code_purger), whereis(application_controller),
             whereis(code_server)],
    App = try application:get_application(Pid) catch _:_ -> undefined end,
    case {lists:member(Pid, Vital), is_supervisor(Pid), App} of
        {true, _, _} ->
            iolist_to_binary([Name, <<" runs the node itself. Killing it stops the node.">>]);
        {_, true, _} ->
            iolist_to_binary([Name, <<" is a supervisor. Killing it also stops every ">>,
                              <<"process under it.">>]);
        {_, _, {ok, A}} when A =:= kernel; A =:= stdlib ->
            iolist_to_binary([Name, <<" belongs to ">>, atom_to_binary(A, utf8),
                              <<". Killing it can stop the node.">>]);
        _ ->
            nil
    end.

own(Pid) ->
    case erlang:process_info(Pid, initial_call) of
        {initial_call, {beamarium_agent, _, _}} -> true;
        _ -> false
    end.

is_supervisor(Pid) ->
    case initial_call(Pid, undefined) of
        {supervisor, _, 1} -> true;
        _ -> false
    end.

supervisor_of(Pid) ->
    Parent = case dictionary(Pid, '$ancestors') of
        [P | _] when is_pid(P) -> P;
        [N | _] when is_atom(N) -> whereis(N);
        _ -> undefined
    end,
    case is_pid(Parent) andalso is_supervisor(Parent) of
        true -> {ok, Parent};
        false -> none
    end.

%% Does `Action` to the process and returns `{ok, Note, Select}`, where `Select` is the
%% process to show next, or nil to keep this one.
proc_act(PidText, Action) ->
    case parse_pid(PidText) of
        error ->
            {error, <<"not a process id">>};
        Pid ->
            case erlang:is_process_alive(Pid) of
                false -> {error, <<"The process has exited.">>};
                true -> act(Action, Pid)
            end
    end.

act(gc, Pid) ->
    Before = memory_of(Pid),
    erlang:garbage_collect(Pid),
    After = memory_of(Pid),
    {ok, iolist_to_binary([<<"Garbage collected. Memory went from ">>, size_text(Before),
                           <<" to ">>, size_text(After), <<".">>]), nil};
act(Action, Pid) ->
    case own(Pid) of
        true -> {error, <<"Beamarium needs this process, so it is left alone.">>};
        false -> act_on(Action, Pid)
    end.

act_on(kill, Pid) ->
    Ref = erlang:monitor(process, Pid),
    exit(Pid, kill),
    receive
        {'DOWN', Ref, process, _, _} -> {ok, <<"Killed.">>, nil}
    after 2000 ->
        erlang:demonitor(Ref, [flush]),
        {ok, <<"Sent the kill signal. The process has not exited yet.">>, nil}
    end;
act_on(suspend, Pid) ->
    Current = waits_in(Pid, element(2, erlang:process_info(Pid, current_function))),
    case otp_loop(Current) of
        false ->
            {error, <<"Only a process that waits in an OTP behaviour can be suspended.">>};
        true ->
            sys_step(fun() -> sys:suspend(Pid, 2000) end,
                     <<"Suspended. It handles no calls or messages until you resume it.">>)
    end;
act_on(resume, Pid) ->
    sys_step(fun() -> sys:resume(Pid, 2000) end, <<"Resumed.">>);
act_on(restart, Pid) ->
    case supervisor_of(Pid) of
        none ->
            {error, <<"No supervisor started this process.">>};
        {ok, Sup} ->
            Children = try supervisor:which_children(Sup) catch _:_ -> [] end,
            case [Id || {Id, P, _, _} <- Children, P =:= Pid] of
                [Id] when Id =/= undefined -> restart_child(Sup, Id);
                _ -> {error, <<"Its supervisor starts children on demand, so it cannot ",
                               "restart this one. Kill it, and the child's restart ",
                               "setting decides.">>}
            end
    end.

sys_step(Fun, Note) ->
    try Fun() of
        ok -> {ok, Note, nil}
    catch
        exit:{timeout, _} -> {error, <<"The process did not answer within 2 s.">>};
        _:_ -> {error, <<"The process did not answer the request.">>}
    end.

restart_child(Sup, Id) ->
    case supervisor:terminate_child(Sup, Id) of
        ok ->
            case supervisor:restart_child(Sup, Id) of
                {ok, New} when is_pid(New) -> restarted(New);
                {ok, New, _} when is_pid(New) -> restarted(New);
                {ok, _} -> {ok, <<"Stopped. Its child spec starts nothing.">>, nil};
                {error, Reason} -> {error, short(iolist_to_binary(
                                       [<<"The supervisor could not start it again: ">>,
                                        value_text(Reason)]))}
            end;
        {error, Reason} ->
            {error, short(iolist_to_binary([<<"The supervisor could not stop it: ">>,
                                            value_text(Reason)]))}
    end.

restarted(New) ->
    {ok, iolist_to_binary([<<"Restarted as ">>, pid_text(New), <<".">>]), pid_text(New)}.

memory_of(Pid) ->
    case erlang:process_info(Pid, memory) of
        {memory, M} -> M;
        undefined -> 0
    end.

size_text(N) when N < 1024 -> [integer_to_binary(N), <<" B">>];
size_text(N) when N < 1048576 -> io_lib:format("~.1f KB", [N / 1024]);
size_text(N) -> io_lib:format("~.1f MB", [N / 1048576]).

%% The diagram functions return `#{cost_us, vertices, edges}` with every vertex and edge in
%% the protocol's shape, or `{error, Reason}` when the subscription cannot go on.

%% This node and every visible peer, without the nodes in `exclude`. Peers lack this module,
%% so their numbers come from plain MFAs sent to every peer at once under one 500 ms deadline,
%% and a peer that misses it keeps its card without numbers.
cluster(#{exclude := Exclude}) ->
    timed(fun() -> cluster_graph(Exclude) end).

cluster_graph(Exclude) ->
    Peers = lists:sort([N || N <- nodes(), not lists:member(N, Exclude)]),
    Calls = [{erlang, system_info, [otp_release]}, {erlang, system_info, [process_count]},
             {erlang, memory, [total]}, {erlang, nodes, []}],
    Requests = [{P, [erpc:send_request(P, M, F, A) || {M, F, A} <- Calls]} || P <- Peers],
    Deadline = erlang:monotonic_time(millisecond) + 500,
    Answers = [{P, peer, [answer(R, Deadline) || R <- Rs]} || {P, Rs} <- Requests],
    Mine = [erlang:system_info(otp_release), erlang:system_info(process_count),
            erlang:memory(total), nodes()],
    All = [{node(), target, Mine} | Answers],
    Known = [N || {N, _, _} <- All],
    Vertices = [node_vertex(N, Role, Stats, Rank)
                || {{N, Role, Stats}, Rank} <- lists:zip(All, lists:seq(0, length(All) - 1))],
    Edges = lists:usort([undirected(atom_to_binary(N, utf8), atom_to_binary(C, utf8), distribution)
                         || {N, _, [_, _, _, Connected]} <- All, is_list(Connected),
                            C <- Connected, C =/= N, lists:member(C, Known)]),
    #{vertices => Vertices, edges => Edges}.

answer(Request, Deadline) ->
    Left = erlang:max(0, Deadline - erlang:monotonic_time(millisecond)),
    try erpc:receive_response(Request, Left)
    catch _:_ -> undefined
    end.

node_vertex(Node, Role, [Release, Procs, Memory, _], Rank) ->
    Id = atom_to_binary(Node, utf8),
    #{id => Id, label => Id, rank => Rank, pid => nil,
      info => #{kind => node, role => Role,
                otp_release => case is_list(Release) of
                                   true -> list_to_binary(Release);
                                   false -> nil
                               end,
                procs => int_or_nil(Procs), memory => int_or_nil(Memory)}}.

int_or_nil(N) when is_integer(N) -> N;
int_or_nil(_) -> nil.

%% The supervision tree of `App`, or, with `undefined`, of the project's own applications:
%% those whose code lives outside OTP and is not Elixir's tooling. With more than one, the
%% node is the root and each application's top supervisor sits under it. Each supervisor
%% lists `page_size` children, or the count `shown` gives its vertex id.
%%
%% Listing a large supervisor's children costs milliseconds, so the reply carries `pages`,
%% what was listed for each large supervisor by vertex id. Pass it to the next call, which
%% then reads only the children shown and lists a supervisor again only when it has worked.
tree(App, #{page_size := PageSize, shown := Shown} = Opts) ->
    Pages = case Opts of
        #{pages := Kept} when is_map(Kept) -> Kept;
        _ -> #{}
    end,
    timed(fun() ->
        tree_graph(App, #{page_size => PageSize, shown => Shown, pages => Pages})
    end).

tree_graph(App, Opts) ->
    Node = atom_to_binary(node(), utf8),
    case tops(App) of
        {error, _} = Error ->
            Error;
        [] ->
            #{vertices => [], edges => [], pages => #{}};
        [Top] ->
            graph(supervisor(Top, top_id(Node, Top), 0, Opts, {[], [], #{}}));
        Tops ->
            Mine = [erlang:system_info(otp_release), erlang:system_info(process_count),
                    erlang:memory(total), []],
            Root = node_vertex(node(), target, Mine, 0),
            {Acc, _} = lists:foldl(
                fun(Top, {Acc0, Rank}) ->
                    Id = top_id(Node, Top),
                    {supervisor(Top, Id, Rank, Opts, edge(Node, Id, supervises, Acc0)), Rank + 1}
                end,
                {{[Root], [], #{}}, 0},
                Tops),
            graph(Acc)
    end.

graph({Vertices, Edges, Pages}) ->
    #{vertices => lists:reverse(Vertices), edges => lists:reverse(Edges), pages => Pages}.

tops(undefined) ->
    Root = code:root_dir() ++ "/",
    Tooling = [elixir, logger, iex, mix, eex, ex_unit, hex],
    Apps = [A || {A, _, _} <- lists:reverse(application:which_applications()),
                 not lists:member(A, Tooling),
                 Dir <- [code:lib_dir(A)], is_list(Dir), not lists:prefix(Root, Dir)],
    [Pid || A <- Apps, Pid <- [top_supervisor(A)], is_pid(Pid)];
tops(App) when is_binary(App) ->
    case [A || {A, _, _} <- application:which_applications(), atom_to_binary(A, utf8) =:= App] of
        [] ->
            {error, <<"The application is not running">>};
        [A] ->
            case top_supervisor(A) of
                Pid when is_pid(Pid) -> [Pid];
                _ -> {error, <<"The application has no supervision tree">>}
            end
    end.

top_supervisor(App) ->
    case application_controller:get_master(App) of
        Master when is_pid(Master) ->
            try application_master:get_child(Master) of
                {Pid, _} when is_pid(Pid) -> Pid;
                _ -> undefined
            catch
                _:_ -> undefined
            end;
        _ ->
            undefined
    end.

top_id(Node, Pid) ->
    <<Node/binary, $/, (segment(label(Pid, undefined, [])))/binary>>.

supervisor(Pid, Id, Rank, #{page_size := PageSize, shown := Shown, pages := Pages} = Opts,
           Acc0) ->
    #{count := Count, strategy := Strategy, children := Page} = Listing =
        listing(Pid, maps:get(Id, Shown, PageSize), maps:get(Id, Pages, undefined)),
    Vertex = #{id => Id, label => label(Pid, undefined, []), rank => Rank,
               pid => pid_text(Pid),
               info => #{kind => supervisor, strategy => Strategy, children => Count}},
    {Acc1, Next} = lists:foldl(
        fun(Child, {A, R}) -> {child(Id, R, Child, Opts, A), R + 1} end,
        {vertex(Vertex, keep(Id, Listing, Acc0)), 0},
        [C || {CId, CPid, _, _} = C <- Page, CId =/= undefined orelse is_pid(CPid)]),
    case Count - length(Page) of
        Hidden when Hidden > 0 ->
            GroupId = <<Id/binary, "/+more">>,
            Group = #{id => GroupId, rank => Next, pid => nil,
                      label => iolist_to_binary(["+", thousands(Hidden), " more"]),
                      info => #{kind => group, supervisor => Id, shown => length(Page),
                                hidden => Hidden}},
            edge(Id, GroupId, supervises, vertex(Group, Acc1));
        _ ->
            Acc1
    end.

child(Parent, Rank, {ChildId, Child, Type, Modules}, Opts, Acc0) ->
    Segment = case ChildId of
        undefined -> pid_text(Child);
        _ -> segment(term_text(ChildId))
    end,
    Id = <<Parent/binary, $/, Segment/binary>>,
    Acc = edge(Parent, Id, supervises, Acc0),
    Label = label(Child, ChildId, Modules),
    case {Type, is_pid(Child)} of
        {supervisor, true} ->
            supervisor(Child, Id, Rank, Opts, Acc);
        {supervisor, false} ->
            vertex(#{id => Id, label => Label, rank => Rank, pid => nil,
                     info => #{kind => supervisor, strategy => nil, children => 0}}, Acc);
        {_, IsPid} ->
            vertex(#{id => Id, label => Label, rank => Rank,
                     pid => case IsPid of true -> pid_text(Child); false -> nil end,
                     info => #{kind => worker, mailbox => mailbox(Child)}}, Acc)
    end.

vertex(Vertex, {Vertices, Edges, Pages}) -> {[Vertex | Vertices], Edges, Pages}.

edge(From, To, Kind, {Vertices, Edges, Pages}) ->
    {Vertices, [#{from => From, to => To, kind => Kind} | Edges], Pages}.

%% A supervisor with this many children or more is listed again only when it has worked.
large() -> 100.

%% Reading a waiting process from outside adds a few reductions to its count. Handling a
%% message, such as a child's start or exit, adds dozens.
read_only() -> 8.

%% A kept listing is used for at most this many calls, so a change this reasoning misses
%% still shows within half a minute.
max_age() -> 30.

keep(Id, #{count := Count, children := Page} = Listing, {Vertices, Edges, Pages})
->
    case Count >= large() orelse Count > length(Page) of
        true -> {Vertices, Edges, Pages#{Id => Listing}};
        false -> {Vertices, Edges, Pages}
    end.

%% `Sup`'s child count, strategy, and first `Size` children. `Kept` is what an earlier call
%% listed. It still holds when the supervisor has not worked since and every child it shows
%% is alive, and then nothing here costs more with more children.
listing(Sup, Size, #{sup := Sup, size := Size, age := Age, reductions := Before,
                     children := Page} = Kept) when is_integer(Age), is_integer(Before) ->
    Alive = Age < max_age() andalso
        lists:all(fun({_, P, _, _}) -> not is_pid(P) orelse is_process_alive(P) end, Page),
    Most = Before + read_only(),
    case Alive andalso idle_reductions(Sup, 1) of
        Now when is_integer(Now), Now >= Before, Now =< Most ->
            Kept#{age := Age + 1, reductions := Now};
        _ ->
            listing(Sup, Size, undefined)
    end;
listing(Sup, Size, _Kept) ->
    #{count := Count, dynamic := Dynamic, children := Page} = tree_page(Sup, 0, Size),
    #{sup => Sup, size => Size, age => 0, count => Count, children => Page,
      strategy => strategy(Sup, Count, Dynamic), reductions => idle_reductions(Sup, 5)}.

%% `Sup`'s reductions once it waits with an empty mailbox, or `undefined` while it works.
idle_reductions(_Sup, 0) ->
    undefined;
idle_reductions(Sup, Tries) ->
    case erlang:process_info(Sup, [status, message_queue_len, reductions]) of
        [{status, waiting}, {message_queue_len, 0}, {reductions, Reductions}] ->
            Reductions;
        undefined ->
            undefined;
        _ ->
            erlang:yield(),
            idle_reductions(Sup, Tries - 1)
    end.

%% One page of `Sup`'s children, from 0. Children without an id are in pid order, so a page
%% keeps its members between polls.
tree_page(Sup, Page, PageSize) ->
    All = try gen_server:call(Sup, which_children, 1000) of
        List when is_list(List) -> [C || {_, _, _, _} = C <- List];
        _ -> []
    catch
        _:_ -> []
    end,
    Dynamic = All =/= [] andalso lists:all(fun({Id, _, _, _}) -> Id =:= undefined end, All),
    Count = length(All),
    Skip = erlang:min(Count, Page * PageSize),
    %% A supervisor lists static children newest first.
    Ordered = case Dynamic of
        true -> first_by_pid(All, Count, Skip + PageSize);
        false -> lists:reverse(All)
    end,
    Rest = lists:nthtail(erlang:min(Skip, length(Ordered)), Ordered),
    #{count => Count, dynamic => Dynamic, children => lists:sublist(Rest, PageSize)}.

%% At least the first `N` children in pid order. Sorting 10,000 pids takes over a millisecond,
%% so a sorted sample picks a pivot that keeps about twice `N`, and only those are sorted.
first_by_pid(Children, Count, N) when N * 4 >= Count ->
    lists:keysort(2, Children);
first_by_pid(Children, Count, N) ->
    Sample = lists:sort(sample(Children, Count div 512 + 1, 0, [])),
    Pivot = lists:nth(erlang:min(length(Sample), 2 * N * length(Sample) div Count + 2), Sample),
    Kept = [C || {_, P, _, _} = C <- Children, P =< Pivot],
    case length(Kept) >= N of
        true -> lists:keysort(2, Kept);
        false -> lists:keysort(2, Children)
    end.

sample([], _Step, _Skip, Acc) -> Acc;
sample([{_, P, _, _} | Rest], Step, 0, Acc) -> sample(Rest, Step, Step - 1, [P | Acc]);
sample([_ | Rest], Step, Skip, Acc) -> sample(Rest, Step, Skip - 1, Acc).

%% OTP exposes a supervisor's strategy only through its state, which for a large dynamic
%% supervisor is large to copy. Children without ids mean simple_one_for_one or Elixir's
%% DynamicSupervisor, always one_for_one, which poses as an OTP supervisor in its initial
%% call. It counts one spec per child, where simple_one_for_one counts one in all, so the
%% count tells them apart unless there is a single child.
strategy(Sup, Count, true) ->
    Specs = try gen_server:call(Sup, count_children, 1000) of
        #{specs := S} -> S;
        Counts when is_list(Counts) -> proplists:get_value(specs, Counts);
        _ -> undefined
    catch
        _:_ -> undefined
    end,
    case Specs of
        1 when Count =:= 1 -> state_strategy(Sup);
        1 -> <<"simple_one_for_one">>;
        N when is_integer(N) -> <<"one_for_one">>;
        _ -> nil
    end;
strategy(Sup, _Count, false) ->
    state_strategy(Sup).

state_strategy(Sup) ->
    try sys:get_state(Sup, 100) of
        State when is_tuple(State), tuple_size(State) >= 3, element(1, State) =:= state ->
            atom_or_nil(element(3, State));
        #{strategy := Strategy} ->
            atom_or_nil(Strategy);
        _ ->
            nil
    catch
        _:_ -> nil
    end.

atom_or_nil(A) when is_atom(A) -> atom_to_binary(A, utf8);
atom_or_nil(_) -> nil.

label(Pid, ChildId, Modules) ->
    Registered = case is_pid(Pid) andalso erlang:process_info(Pid, registered_name) of
        {registered_name, Name} -> atom_text(Name);
        _ -> nil
    end,
    if
        Registered =/= nil -> Registered;
        ChildId =/= undefined -> term_text(ChildId);
        true ->
            case Modules of
                [M] when is_atom(M) -> atom_text(M);
                _ when is_pid(Pid) -> pid_text(Pid);
                _ -> <<"unknown">>
            end
    end.

mailbox(Pid) when is_pid(Pid) ->
    case erlang:process_info(Pid, message_queue_len) of
        {message_queue_len, N} -> N;
        undefined -> 0
    end;
mailbox(_) ->
    0.

term_text(Atom) when is_atom(Atom) ->
    atom_text(Atom);
term_text(Term) ->
    case erlang:module_loaded('Elixir.Kernel') of
        true -> 'Elixir.Kernel':inspect(Term, [{limit, 8}, {printable_limit, 80}]);
        false -> unicode:characters_to_binary(io_lib:format("~0tP", [Term, 8]))
    end.

%% A vertex id joins segments with "/", so a segment escapes "/" and "%".
segment(Text) ->
    binary:replace(binary:replace(Text, <<"%">>, <<"%25">>, [global]),
                   <<"/">>, <<"%2F">>, [global]).

thousands(N) when N < 1000 ->
    integer_to_list(N);
thousands(N) ->
    [thousands(N div 1000), $,, io_lib:format("~3..0B", [N rem 1000])].

%% `Pid` and the processes linked to it, monitoring it, or monitored by it, to `depth`. Each
%% process lists at most 50 neighbors, in pid order, and the whole graph at most 300
%% processes; a process counts the neighbors it lost to either cap in `hidden`.
neighborhood(PidText, #{depth := Depth}) ->
    case parse_pid(PidText) of
        error ->
            {error, <<"not a process id">>};
        Pid ->
            case is_process_alive(Pid) of
                false -> {error, <<"the process has exited">>};
                true -> timed(fun() -> neighborhood_graph(Pid, Depth) end)
            end
    end.

neighborhood_graph(Center, Depth) ->
    {Order, Hidden, Ties} = expand([Center], Depth, {[Center], #{}, []}),
    Members = maps:from_list([{P, true} || P <- Order]),
    Vertices = [process_vertex(P, Rank, maps:get(P, Hidden, 0))
                || {P, Rank} <- lists:zip(Order, lists:seq(0, length(Order) - 1))],
    Edges = lists:usort([tie_edge(Tie) || {_, A, B} = Tie <- Ties,
                                          maps:is_key(A, Members), maps:is_key(B, Members)]),
    #{vertices => Vertices, edges => Edges}.

expand(Frontier, Depth, Acc) when Depth =< 0; Frontier =:= [] ->
    reversed(Acc);
expand(Frontier, Depth, Acc0) ->
    {Next, Acc} = lists:foldl(fun visit/2, {[], Acc0}, Frontier),
    expand(lists:reverse(Next), Depth - 1, Acc).

reversed({Order, Hidden, Ties}) -> {lists:reverse(Order), Hidden, Ties}.

visit(Pid, {Next, {Order, Hidden, Ties}}) when node(Pid) =:= node() ->
    {Neighbors, PidTies} = ties(Pid),
    Kept = lists:sublist(Neighbors, 50),
    {Added, Order1} = lists:foldl(
        fun(N, {New, Seen}) ->
            case lists:member(N, Seen) of
                true -> {New, Seen};
                false when length(Seen) >= 300 -> {New, Seen};
                false -> {[N | New], [N | Seen]}
            end
        end,
        {[], Order},
        Kept),
    Dropped = length(Neighbors) - length([N || N <- Kept, lists:member(N, Order1)]),
    {lists:reverse(Added, Next), {Order1, Hidden#{Pid => Dropped}, PidTies ++ Ties}};
visit(_Remote, Acc) ->
    Acc.

ties(Pid) ->
    case erlang:process_info(Pid, [links, monitors, monitored_by]) of
        undefined ->
            {[], []};
        [{links, Links0}, {monitors, Monitors0}, {monitored_by, By0}] ->
            Links = [P || P <- Links0, is_pid(P)],
            Monitors = [P || {process, M} <- Monitors0, P <- [monitored(M)], is_pid(P),
                             not probe(P)],
            By = [P || P <- By0, is_pid(P), not probe(P)],
            Ties = [{link, Pid, P} || P <- Links] ++ [{monitor, Pid, P} || P <- Monitors]
                ++ [{monitor, P, Pid} || P <- By],
            {lists:usort(Links ++ Monitors ++ By) -- [Pid], Ties}
    end.

%% Whether `Pid` is one of this agent's own calls. Reading a process's state monitors it
%% until it answers, and that is the tool's doing, not the application's.
probe(Pid) when Pid =:= self() ->
    true;
probe(Pid) when node(Pid) =:= node() ->
    case erlang:process_info(Pid, current_stacktrace) of
        {current_stacktrace, Stack} -> lists:keymember(beamarium_agent, 1, Stack);
        undefined -> false
    end;
probe(_Remote) ->
    false.

monitored({Name, Node}) when Node =:= node() -> whereis(Name);
monitored(Target) -> Target.

tie_edge({link, A, B}) -> undirected(pid_text(A), pid_text(B), link);
tie_edge({monitor, From, To}) -> #{from => pid_text(From), to => pid_text(To), kind => monitor}.

process_vertex(Pid, Rank, Hidden) ->
    Id = pid_text(Pid),
    Info = case node(Pid) =:= node() of
        true -> erlang:process_info(Pid, [registered_name, initial_call, message_queue_len]);
        false -> undefined
    end,
    {Label, Mailbox} = case Info of
        undefined -> {Id, nil};
        _ -> {name(Pid, Info), proplists:get_value(message_queue_len, Info)}
    end,
    #{id => Id, label => Label, rank => Rank, pid => Id,
      info => #{kind => process, mailbox => Mailbox, hidden => Hidden}}.

undirected(A, B, Kind) when A > B -> undirected(B, A, Kind);
undirected(A, B, Kind) -> #{from => A, to => B, kind => Kind}.

%% Loads each beam in `Dirs` whose code differs from the loaded module's, and a module that is
%% in none of the code path's folders, which a code path cache would never find. A module
%% not loaded yet is left to load on its first call. Returns `{Module, Result}` per beam:
%% `unchanged`, `loaded`, `{blocked, Procs, Loaded}` when this sync's code meets processes
%% that still run the old code, `{still_blocked, Procs}` when the code an earlier sync loaded
%% still waits on them, or `{error, Reason}`. Nothing is killed here.
sync_code(Dirs) ->
    [sync_beam(File) || Dir <- Dirs,
                        File <- filelib:wildcard(filename:join(unicode:characters_to_list(Dir), "*.beam"))].

sync_beam(File) ->
    Module = list_to_atom(filename:basename(File, ".beam")),
    Result = case erlang:module_loaded(Module) of
        true -> sync_loaded(Module, File);
        false ->
            case code:which(Module) of
                non_existing -> load(Module, File);
                _ -> unchanged
            end
    end,
    {atom_text(Module), Result}.

sync_loaded(Module, File) ->
    case file:read_file(File) of
        {ok, Beam} ->
            case {beam_lib:md5(Beam), erlang:get_module_info(Module, md5)} of
                {{ok, {Module, Md5}}, Md5} -> still_blocked(Module);
                {{ok, {Module, _}}, _} -> load(Module, File, Beam);
                _ -> {error, <<"the beam file does not hold this module">>}
            end;
        {error, Reason} ->
            {error, iolist_to_binary(io_lib:format("cannot read the beam file: ~p", [Reason]))}
    end.

load(Module, File) ->
    case file:read_file(File) of
        {ok, Beam} -> load(Module, File, Beam);
        {error, _} -> unchanged
    end.

%% Old code still in use cannot be dropped without killing its processes, so the new code
%% waits until the user says so.
load(Module, File, Beam) ->
    case code:soft_purge(Module) of
        false ->
            {blocked, old_code_procs(Module), false};
        true ->
            case code:load_binary(Module, File, Beam) of
                {module, Module} ->
                    case old_code_procs(Module) of
                        [] ->
                            _ = code:soft_purge(Module),
                            loaded;
                        Procs ->
                            {blocked, Procs, true}
                    end;
                {error, Reason} ->
                    {error, iolist_to_binary(io_lib:format("cannot load: ~p", [Reason]))}
            end
    end.

%% New code loaded by an earlier sync stays blocked while processes still run the old code,
%% and is reported until they end or the user kills them.
still_blocked(Module) ->
    case old_code_procs(Module) of
        [] ->
            _ = code:soft_purge(Module),
            unchanged;
        Procs ->
            {still_blocked, Procs}
    end.

old_code_procs(Module) ->
    case erlang:check_old_code(Module) of
        false ->
            [];
        true ->
            Pids = [P || P <- erlang:processes(), erlang:check_process_code(P, Module)],
            [#{pid => pid_text(P), name => name(P, Info)}
             || P <- lists:sublist(Pids, 50),
                Info <- [erlang:process_info(P, [registered_name, initial_call])],
                Info =/= undefined]
    end.

%% Kills those of `PidTexts` that still run `Module`'s old code, once they are gone drops the
%% old code, and returns `ok` or the processes that still hold it.
kill_old_code(ModuleText, PidTexts) ->
    Module = binary_to_existing_atom(module_atom(ModuleText), utf8),
    Pids = [P || T <- PidTexts, P <- [parse_pid(T)], is_pid(P),
                 erlang:check_process_code(P, Module)],
    Refs = [erlang:monitor(process, P) || P <- Pids],
    [exit(P, kill) || P <- Pids],
    [receive {'DOWN', R, process, _, _} -> ok after 2000 -> ok end || R <- Refs],
    case code:soft_purge(Module) of
        true -> ok;
        false -> {blocked, old_code_procs(Module)}
    end.

module_atom(<<C, _/binary>> = Text) when C >= $A, C =< $Z -> <<"Elixir.", Text/binary>>;
module_atom(Text) -> Text.

timed(Fun) ->
    case timer:tc(Fun) of
        {_, {error, _} = Error} -> Error;
        {Micros, Graph} -> Graph#{cost_us => Micros}
    end.

parse_pid(Text) when is_binary(Text) ->
    try list_to_pid(binary_to_list(Text)) of
        Pid when node(Pid) =:= node() -> Pid;
        _ -> error
    catch
        error:badarg -> error
    end.

%% Asks only a process that waits in an OTP behaviour loop. A system message sent to any
%% other process would sit in its mailbox for good.
state(Pid, {M, _, _}, Limit) when M =:= gen_server; M =:= gen_statem; M =:= gen_event;
                                  M =:= sys ->
    try sys:get_state(Pid, 1000) of
        State -> render(State, Limit)
    catch
        exit:{timeout, _} -> {nil, <<"No answer within 1 s">>};
        _:_ -> {nil, <<"The process did not report a state">>}
    end;
state(_Pid, _Current, _Limit) ->
    {nil, <<"Not waiting in an OTP behaviour, so the state is not read">>}.

render(Term, Limit) ->
    Text = case erlang:module_loaded('Elixir.Kernel') of
        true ->
            'Elixir.Kernel':inspect(Term, [{limit, 50}, {printable_limit, Limit},
                                           {pretty, true}, {width, 60}]);
        false ->
            unicode:characters_to_binary(
                io_lib:format("~tP", [Term, 30], [{chars_limit, Limit}]))
    end,
    case string:length(Text) > Limit of
        true ->
            Cut = unicode:characters_to_binary(string:slice(Text, 0, Limit)),
            {Cut, iolist_to_binary(io_lib:format("Cut at ~b characters", [Limit]))};
        false ->
            {Text, nil}
    end.

name(Pid, Info) ->
    case proplists:get_value(registered_name, Info) of
        [] -> mfa_text(initial_call(Pid, proplists:get_value(initial_call, Info)));
        Name -> atom_text(Name)
    end.

%% proc_lib and Elixir record the real entry point in the dictionary, since every such
%% process starts in proc_lib:init_p/5.
initial_call(Pid, Default) ->
    case dictionary(Pid, '$initial_call') of
        {M, F, A} -> {M, F, A};
        _ -> Default
    end.

%% One value of a process's dictionary. Reading a single key came with OTP 26.2. An older
%% node raises badarg for it, and the whole dictionary is read there.
dictionary(Pid, Key) ->
    try erlang:process_info(Pid, {dictionary, Key}) of
        {{dictionary, Key}, Value} -> Value;
        undefined -> undefined
    catch
        error:badarg ->
            try erlang:process_info(Pid, dictionary) of
                {dictionary, All} -> proplists:get_value(Key, All);
                undefined -> undefined
            catch
                error:badarg -> undefined
            end
    end.

pids_text(Pids) ->
    [pid_text(P) || P <- lists:sublist(Pids, 100), is_pid(P)].

pid_text(Pid) -> list_to_binary(pid_to_list(Pid)).

mfa_text({M, F, A}) when is_atom(M), is_atom(F), is_integer(A) ->
    Sep = case is_elixir(M) of true -> <<".">>; false -> <<":">> end,
    iolist_to_binary([atom_text(M), Sep, atom_to_binary(F, utf8), $/, integer_to_binary(A)]);
mfa_text(_) ->
    <<"unknown">>.

atom_text(Atom) ->
    case atom_to_binary(Atom, utf8) of
        <<"Elixir.", Rest/binary>> -> Rest;
        Text -> Text
    end.

is_elixir(M) ->
    case atom_to_binary(M, utf8) of
        <<"Elixir.", _/binary>> -> true;
        _ -> false
    end.

%% The REPL. One keeper process per node, named `beamarium_repl`, holds what the
%% evaluations so far bound, for Erlang and for Elixir apart. A worker runs the code, so
%% `self()` stays the same from one evaluation to the next, as in a shell. Its group leader
%% collects what the code prints. A worker that an evaluation killed, or that `eval_stop`
%% ended, is replaced and the bindings from before that evaluation stay.

%% Expands the Elixir macro call at `line` and `column` of a file's `text`, both counted
%% from 1. The call is the innermost one that starts at or before that place, reaches its
%% line, and is a macro. The reply is its `name`, the call expanded `once`, and expanded
%% `full`, with every call inside it expanded too, each cut at `limit` characters; or an
%% `error`.
expand(#{text := Text, line := Line, column := Column, limit := Limit})
  when is_binary(Text), is_integer(Line), is_integer(Column), is_integer(Limit) ->
    None = #{name => <<>>, once => <<>>, full => <<>>, error => nil},
    try
        File = 'Elixir.Code':'string_to_quoted!'(
                 Text, [{columns, true}, {token_metadata, true}, {file, <<"expand">>}]),
        Env = expand_env(File, Line),
        At = {Line, Column},
        {_, Calls} = 'Elixir.Macro':prewalk(File, [], fun(Node, Calls) ->
            case expand_span(Node) of
                {Start, End} when Start =< At, Line =< End -> {Node, [{Start, Node} | Calls]};
                _ -> {Node, Calls}
            end
        end),
        Inner = lists:reverse(lists:keysort(1, Calls)),
        case expand_first([Node || {_, Node} <- Inner], Env) of
            none ->
                None#{error => <<"No macro call at the cursor">>};
            {Node, Once} ->
                %% `__ENV__` stays a name: expanded, it is the whole environment as a map.
                Full = 'Elixir.Macro':prewalk(Node, fun
                    ({'__ENV__', _, _} = Part) -> Part;
                    (Part) -> try 'Elixir.Macro':expand(Part, Env) catch _:_ -> Part end
                end),
                Shown = fun(Ast) -> cut('Elixir.Macro':to_string(Ast), Limit) end,
                None#{name => expand_name(Node), once => Shown(Once), full => Shown(Full)}
        end
    catch
        Class:Reason:Stack ->
            None#{error => cut('Elixir.Exception':format_banner(Class, Reason, Stack), Limit)}
    end.

%% Where a call starts, as `{Line, Column}`, and the line it ends on. A call through a
%% module starts at the module's name. The macros that define a module or a function are
%% no calls here: they expand to calls into the compiler, which show nothing of the code.
expand_span({Name, _, _}) when Name =:= '__block__'; Name =:= '__aliases__';
                               Name =:= defmodule; Name =:= def; Name =:= defp;
                               Name =:= defmacro; Name =:= defmacrop ->
    none;
expand_span({Name, Meta, Args}) when is_list(Meta), is_list(Args) ->
    From = case Name of
        {'.', _, [{_, Left, _} | _]} when is_list(Left) -> Left;
        _ -> Meta
    end,
    case {lists:keyfind(line, 1, From), lists:keyfind(column, 1, From)} of
        {{line, Line}, {column, Column}} ->
            Ends = [L || Key <- ['end', closing, end_of_expression],
                         {_, Where} <- [lists:keyfind(Key, 1, Meta)], is_list(Where),
                         {line, L} <- [lists:keyfind(line, 1, Where)]],
            {{Line, Column}, lists:max([Line | Ends])};
        _ ->
            none
    end;
expand_span(_) ->
    none.

%% The first of `Nodes` that a macro changes, with what it becomes.
expand_first([], _) ->
    none;
expand_first([Node | Rest], Env) ->
    try 'Elixir.Macro':expand_once(Node, Env) of
        Node -> expand_first(Rest, Env);
        Once -> {Node, Once}
    catch
        _:_ -> expand_first(Rest, Env)
    end.

expand_name({{'.', _, [_, Name]}, _, _}) when is_atom(Name) -> atom_to_binary(Name, utf8);
expand_name({Name, _, _}) when is_atom(Name) -> atom_to_binary(Name, utf8);
expand_name(_) -> <<"macro">>.

%% The environment a macro at `Line` of `File` expands in: the modules the file aliases,
%% imports and requires above that line, inside the module that holds the line. A `use`
%% counts as a `require`, since what it adds can only be made inside a module's body.
expand_env(File, Line) ->
    {_, {Modules, Directives}} = 'Elixir.Macro':prewalk(File, {[], []}, fun
        ({defmodule, Meta, [{'__aliases__', _, Parts} | _]} = Node, {Modules, Directives} = Acc)
          when is_list(Meta) ->
            Holds = case {lists:keyfind(line, 1, Meta), lists:keyfind('end', 1, Meta)} of
                {{line, Start}, {'end', End}} ->
                    Start =< Line andalso {line, Line} =< lists:keyfind(line, 1, End);
                _ ->
                    false
            end,
            case Holds andalso lists:all(fun erlang:is_atom/1, Parts) of
                true -> {Node, {Modules ++ Parts, Directives}};
                false -> {Node, Acc}
            end;
        ({Kind, Meta, [First | Rest]} = Node, {Modules, Directives} = Acc)
          when is_list(Meta), (Kind =:= alias orelse Kind =:= import orelse
                               Kind =:= require orelse Kind =:= use) ->
            Directive = case Kind of
                use -> {require, Meta, [First]};
                _ -> {Kind, Meta, [First | Rest]}
            end,
            case lists:keyfind(line, 1, Meta) of
                {line, Above} when Above < Line -> {Node, {Modules, [Directive | Directives]}};
                _ -> {Node, Acc}
            end;
        (Node, Acc) ->
            {Node, Acc}
    end),
    Base = 'Elixir.Code':env_for_eval([{file, <<"expand">>}, {line, Line}]),
    Env = lists:foldl(fun(Directive, Env) ->
        try 'Elixir.Code':eval_quoted_with_env(Directive, [], Env) of
            {_, _, Next} -> Next
        catch
            _:_ -> Env
        end
    end, Base, lists:reverse(Directives)),
    case Modules of
        [] -> Env;
        _ -> Env#{module => 'Elixir.Module':concat(Modules)}
    end.

%% Evaluates `code` and waits for it. The reply is `output`, what the code printed; then
%% `value`, the result rendered and cut at `limit` characters, or `error`.
eval(#{lang := Lang, code := Code, limit := Limit})
  when (Lang =:= erlang orelse Lang =:= elixir), is_binary(Code), is_integer(Limit) ->
    Keeper = repl(),
    Ref = erlang:monitor(process, Keeper),
    Keeper ! {eval, self(), Ref, Lang, Code, Limit},
    receive
        {Ref, Reply} ->
            erlang:demonitor(Ref, [flush]),
            Reply;
        {'DOWN', Ref, process, _, _} ->
            #{output => <<>>, value => nil, error => <<"The REPL stopped">>}
    end.

%% Ends the evaluation that is running, if one is.
eval_stop() ->
    case erlang:whereis(beamarium_repl) of
        undefined -> ok;
        Keeper -> Keeper ! stop, ok
    end.

%% Completes the name that `code`, the input up to the cursor, ends in. The reply is `size`,
%% the bytes at the end of `code` that an item replaces, and at most `limit` items: the
%% `label` to write, its `kind` and a `detail`. It runs none of the code, and makes no atom
%% from what was typed.
complete(#{lang := Lang, code := Code, limit := Limit})
  when (Lang =:= erlang orelse Lang =:= elixir), is_binary(Code), is_integer(Limit) ->
    {Word, Items} = case in_text(Lang, Code, []) of
        true -> {<<>>, []};
        false -> complete(Lang, Code)
    end,
    #{size => byte_size(Word), items => lists:sublist(Items, Limit)}.

complete(erlang, Code) ->
    %% A module and a colon before the word, or neither.
    Pattern = <<"(?<![\\p{L}\\p{N}_@:.#?$'])(?:([a-z][\\p{L}\\p{N}_@]*):)?"
                "((?:[\\p{L}_][\\p{L}\\p{N}_@]*)?)$">>,
    case re:run(Code, Pattern, [unicode, {capture, all_but_first, binary}]) of
        {match, [<<>>, <<>>]} ->
            {<<>>, []};
        {match, [<<>>, <<C, _/binary>> = Word]} when C >= $a, C =< $z ->
            {Word, functions(Word, bifs(), function) ++ erlang_modules(Word, <<>>)};
        {match, [<<>>, Word]} ->
            {Word, items(Word, maps:get(names, known(erlang, [])), variable)};
        {match, [Module, Word]} ->
            {Word, module_functions(Word, Module)};
        _ ->
            {<<>>, []}
    end;
complete(elixir, Code) ->
    %% Names with a dot after each, then the word.
    Pattern = <<"(?<![\\p{L}\\p{N}_?!@:.\"')\\]}])((?::?[\\p{L}_][\\p{L}\\p{N}_@]*\\.)*)"
                "((?::?[\\p{L}_][\\p{L}\\p{N}_@]*[?!]?)?)$">>,
    case re:run(Code, Pattern, [unicode, {capture, all_but_first, binary}]) of
        {match, [<<>>, <<>>]} ->
            {<<>>, []};
        {match, [<<>>, <<":", Word/binary>> = Whole]} ->
            {Whole, erlang_modules(Word, <<":">>)};
        {match, [<<>>, Word]} ->
            Known = known(elixir, []),
            case is_alias(Word) of
                true ->
                    Aliases = [Name || {Name, _} <- maps:get(aliases, Known)],
                    {Word, elixir_modules(Word, <<"Elixir.">>, Aliases)};
                false ->
                    {Word, items(Word, maps:get(names, Known), variable) ++
                           functions(Word, maps:get(functions, Known), function) ++
                           functions(Word, maps:get(macros, Known), macro)}
            end;
        {match, [Before, Word]} ->
            {Word, elixir_member(binary:split(Before, <<".">>, [global, trim_all]), Word)};
        _ ->
            {<<>>, []}
    end.

%% What can follow the names in `Path` and a dot.
elixir_member([<<":", Module/binary>>], Word) ->
    module_functions(Word, Module);
elixir_member([First | Rest] = Path, Word) ->
    case is_alias(First) of
        true ->
            Aliases = maps:get(aliases, known(elixir, [])),
            Base = case lists:keyfind(First, 1, Aliases) of
                {_, Full} -> Full;
                false -> <<"Elixir.", First/binary>>
            end,
            Module = iolist_to_binary(lists:join(<<".">>, [Base | Rest])),
            Modules = case Word =:= <<>> orelse is_alias(Word) of
                true -> elixir_modules(Word, <<Module/binary, ".">>, []);
                false -> []
            end,
            module_functions(Word, Module) ++ Modules;
        false ->
            case known(elixir, Path) of
                #{module := Module} -> module_functions(Word, Module);
                #{names := Names} -> items(Word, Names, field)
            end
    end.

is_alias(<<C, _/binary>>) -> C >= $A andalso C =< $Z;
is_alias(_) -> false.

%% What the REPL has bound. For an empty `Path`, `names` are its variables, and for Elixir
%% also the `functions` and `macros` it imports and its `aliases`. For the names of a
%% variable and of keys under it, `names` are the keys there, or `module` is the module.
known(Lang, Path) ->
    case erlang:whereis(beamarium_repl) of
        undefined ->
            known(Lang, unbound(Lang), Path);
        Keeper ->
            Ref = erlang:monitor(process, Keeper),
            Keeper ! {known, self(), Ref, Lang, Path},
            receive
                {Ref, Reply} -> erlang:demonitor(Ref, [flush]), Reply;
                {'DOWN', Ref, process, _, _} -> known(Lang, unbound(Lang), Path)
            after 1000 ->
                erlang:demonitor(Ref, [flush]),
                known(Lang, unbound(Lang), Path)
            end
    end.

unbound(erlang) -> erl_eval:new_bindings();
unbound(elixir) -> undefined.

%% The keeper runs this, so the values stay with it and only names leave.
known(erlang, Bindings, _) ->
    #{names => [atom_to_binary(Name, utf8) || {Name, _} <- erl_eval:bindings(Bindings),
                                              is_atom(Name)]};
known(elixir, undefined, Path) ->
    case code:ensure_loaded('Elixir.Code') of
        {module, _} ->
            known(elixir, {[], 'Elixir.Code':env_for_eval([{file, <<"repl">>}])}, Path);
        _ ->
            #{names => [], functions => [], macros => [], aliases => []}
    end;
known(elixir, {Binding, Env}, []) ->
    Imported = fun(Key) -> lists:append([L || {_, L} <- maps:get(Key, Env)]) end,
    #{names => [atom_to_binary(Name, utf8) || {Name, _} <- Binding, is_atom(Name)],
      functions => Imported(functions),
      macros => Imported(macros) ++ 'Elixir.Kernel.SpecialForms':'__info__'(macros),
      aliases => [{elixir_name(atom_to_binary(As, utf8)), atom_to_binary(Module, utf8)}
                  || {As, Module} <- maps:get(aliases, Env)]};
known(elixir, {Binding, _}, [Name | Keys]) ->
    Bound = case atom(Name) of
        {ok, Variable} ->
            case lists:keyfind(Variable, 1, Binding) of
                {_, Value} -> {ok, Value};
                false -> error
            end;
        error ->
            error
    end,
    Found = lists:foldl(fun
        (Key, {ok, Map}) when is_map(Map) ->
            case atom(Key) of
                {ok, Atom} -> maps:find(Atom, Map);
                error -> error
            end;
        (_, _) ->
            error
    end, Bound, Keys),
    case Found of
        %% A map this large is data by key, and reading its keys would hold up the REPL.
        {ok, Map} when is_map(Map), map_size(Map) =< 1000 ->
            #{names => [atom_to_binary(Key, utf8)
                        || Key <- maps:keys(Map), is_atom(Key),
                           Key =/= '__struct__', Key =/= '__exception__']};
        {ok, Module} when is_atom(Module) ->
            #{module => atom_to_binary(Module, utf8)};
        _ ->
            #{names => []}
    end.

atom(Name) ->
    try {ok, binary_to_existing_atom(Name, utf8)}
    catch error:_ -> error
    end.

elixir_name(<<"Elixir.", Name/binary>>) -> Name;
elixir_name(Name) -> Name.

items(Word, Names, Kind) ->
    [#{label => Name, kind => Kind, detail => <<>>}
     || Name <- lists:usort(Names), starts(Name, Word), is_word(Name)].

%% One item for each name, with every arity it has. A name with an underscore first is
%% private by custom, so it shows only once the underscore is typed.
functions(Word, Functions, Kind) ->
    Named = lists:foldl(fun({Name, Arity}, Acc) ->
        Text = atom_to_binary(Name, utf8),
        case starts(Text, Word) andalso is_word(Text)
             andalso (Word =/= <<>> orelse binary:first(Text) =/= $_) of
            true -> maps:update_with(Text, fun(L) -> [Arity | L] end, [Arity], Acc);
            false -> Acc
        end
    end, #{}, Functions),
    [#{label => Name, kind => Kind,
       detail => iolist_to_binary(lists:join(<<", ">>,
           [[$/, integer_to_list(Arity)] || Arity <- lists:usort(Arities)]))}
     || {Name, Arities} <- lists:sort(maps:to_list(Named))].

%% Whether a name is written as it is, without quotes, and is no operator.
is_word(Name) ->
    re:run(Name, <<"^[\\p{L}_][\\p{L}\\p{N}_@]*[?!]?$">>, [unicode, {capture, none}]) =:= match.

module_functions(Word, Name) ->
    %% The atom of a module that is on disk but not loaded may not exist yet.
    Module = case atom(Name) of
        {ok, Atom} ->
            Atom;
        error ->
            case lists:member(Name, module_names()) of
                true -> binary_to_atom(Name, utf8);
                false -> undefined
            end
    end,
    case Module =/= undefined andalso code:ensure_loaded(Module) of
        {module, _} ->
            case erlang:function_exported(Module, '__info__', 1) of
                true ->
                    functions(Word, Module:'__info__'(functions), function) ++
                    functions(Word, Module:'__info__'(macros), macro);
                false ->
                    Own = [{module_info, 0}, {module_info, 1}],
                    functions(Word, Module:module_info(exports) -- Own, function)
            end;
        _ ->
            []
    end.

bifs() ->
    [{Name, Arity} || {Name, Arity} <- erlang:module_info(exports),
                      erl_internal:bif(Name, Arity)].

erlang_modules(Word, Colon) ->
    [Item#{label := <<Colon/binary, Name/binary>>}
     || #{label := Name} = Item <- items(Word, module_names(), module)].

%% The next name of each module under `Base`: `Supervisor` under `Elixir.Task.` for the
%% module `Task.Supervisor`.
elixir_modules(Word, Base, Aliases) ->
    Size = byte_size(Base),
    Next = [hd(binary:split(Rest, <<".">>))
            || <<Start:Size/binary, Rest/binary>> <- module_names(), Start =:= Base],
    items(Word, [Name || Name <- Aliases ++ Next, is_alias(Name)], module).

%% Every module the node has loaded or could load.
module_names() ->
    [case Module of
         _ when is_list(Module) -> unicode:characters_to_binary(Module);
         _ -> atom_to_binary(Module, utf8)
     end || {Module, _, _} <- code:all_available()].

starts(Name, Word) ->
    Size = byte_size(Word),
    case Name of
        <<Word:Size/binary, _/binary>> -> true;
        _ -> false
    end.

%% Whether `Code` ends inside a string, a quoted atom or a comment, where no name is
%% completed. `Open` holds the quotes and the braces that are open, the innermost first.
in_text(_, <<>>, [Quote | _]) when is_binary(Quote) ->
    true;
in_text(_, <<>>, _) ->
    false;
in_text(Lang, <<$\\, _, Rest/binary>>, Open) ->
    in_text(Lang, Rest, Open);
in_text(Lang, Code, [Quote | Outer] = Open) when is_binary(Quote) ->
    Size = byte_size(Quote),
    case Code of
        <<Quote:Size/binary, Rest/binary>> -> in_text(Lang, Rest, Outer);
        <<"#{", Rest/binary>> when Lang =:= elixir -> in_text(Lang, Rest, [brace | Open]);
        <<_, Rest/binary>> -> in_text(Lang, Rest, Open)
    end;
in_text(Lang, <<C, C, C, Rest/binary>>, Open) when C =:= $"; C =:= $', Lang =:= elixir ->
    in_text(Lang, Rest, [<<C, C, C>> | Open]);
in_text(Lang, <<C, Rest/binary>>, Open) when C =:= $"; C =:= $' ->
    in_text(Lang, Rest, [<<C>> | Open]);
in_text(elixir, <<$?, C, Rest/binary>>, Open) when C =:= $"; C =:= $'; C =:= $# ->
    in_text(elixir, Rest, Open);
in_text(erlang, <<$$, C, Rest/binary>>, Open) when C =:= $"; C =:= $'; C =:= $% ->
    in_text(erlang, Rest, Open);
in_text(Lang, <<C, Rest/binary>>, Open)
  when C =:= $#, Lang =:= elixir; C =:= $%, Lang =:= erlang ->
    case binary:split(Rest, <<"\n">>) of
        [_, Next] -> in_text(Lang, Next, Open);
        [_] -> true
    end;
in_text(Lang, <<${, Rest/binary>>, Open) ->
    in_text(Lang, Rest, [brace | Open]);
in_text(Lang, <<$}, Rest/binary>>, [brace | Open]) ->
    in_text(Lang, Rest, Open);
in_text(Lang, <<_, Rest/binary>>, Open) ->
    in_text(Lang, Rest, Open).

%% A new version of this module was loaded: the REPL's waiting processes move to it.
upgraded() ->
    [Pid ! upgrade || Name <- [beamarium_repl, beamarium_tracer],
                      Pid <- [erlang:whereis(Name)], is_pid(Pid)],
    ok.

repl() ->
    case erlang:whereis(beamarium_repl) of
        undefined ->
            Pid = erlang:spawn(beamarium_agent, repl_keeper, []),
            try erlang:register(beamarium_repl, Pid) of
                true -> Pid
            catch
                %% Another call registered its keeper first.
                error:badarg -> erlang:exit(Pid, kill), repl()
            end;
        Pid ->
            Pid
    end.

repl_keeper() ->
    Io = erlang:spawn_link(beamarium_agent, repl_io, [[], 0]),
    beamarium_agent:repl_keep(#{io => Io, worker => undefined, running => undefined,
             erlang => erl_eval:new_bindings(), elixir => undefined}).

%% `running` is `{From, Ref, Monitor}` while the worker evaluates. Every turn of the loop
%% is a call by the module's name, so the keeper moves to a new version of this module at
%% its next message and the old version can be purged. For that the state keeps its keys
%% from one version to the next.
repl_keep(#{io := Io, worker := Worker, running := Running} = State) ->
    receive
        {eval, From, Ref, _Lang, _Code, _Limit} when Running =/= undefined ->
            From ! {Ref, #{output => <<>>, value => nil,
                           error => <<"An evaluation is still running">>}},
            beamarium_agent:repl_keep(State);
        {eval, From, Ref, Lang, Code, Limit} ->
            Pid = case is_pid(Worker) andalso erlang:is_process_alive(Worker) of
                true -> Worker;
                false -> erlang:spawn(beamarium_agent, repl_worker, [])
            end,
            erlang:group_leader(Io, Pid),
            Monitor = erlang:monitor(process, Pid),
            Pid ! {run, self(), Lang, Code, Limit, maps:get(Lang, State)},
            beamarium_agent:repl_keep(State#{worker := Pid, running := {From, Ref, Monitor}});
        {done, Worker, Result, Bound} when Running =/= undefined ->
            {From, Ref, Monitor} = Running,
            erlang:demonitor(Monitor, [flush]),
            From ! {Ref, Result#{output => printed(Io)}},
            beamarium_agent:repl_keep(maps:merge(State#{running := undefined}, Bound));
        {'DOWN', Monitor, process, _, Reason} when Running =/= undefined,
                                                   Monitor =:= element(3, Running) ->
            {From, Ref, _} = Running,
            Error = case Reason of
                beamarium_stop -> <<"Interrupted">>;
                _ -> text("** the shell process exited: ~tP", [Reason, 20])
            end,
            From ! {Ref, #{output => printed(Io), value => nil, error => Error}},
            beamarium_agent:repl_keep(State#{worker := undefined, running := undefined});
        {known, From, Ref, Lang, Path} ->
            From ! {Ref, known(Lang, maps:get(Lang, State), Path)},
            beamarium_agent:repl_keep(State);
        stop when Running =/= undefined ->
            erlang:exit(Worker, beamarium_stop),
            %% A worker that traps exits needs more.
            erlang:send_after(500, self(), {kill, Worker}),
            beamarium_agent:repl_keep(State);
        {kill, Pid} when Pid =:= Worker, Running =/= undefined ->
            erlang:exit(Pid, kill),
            beamarium_agent:repl_keep(State);
        upgrade ->
            Io ! upgrade,
            is_pid(Worker) andalso (Worker ! upgrade),
            beamarium_agent:repl_keep(State);
        _ ->
            beamarium_agent:repl_keep(State)
    end.

printed(Io) ->
    Ref = erlang:make_ref(),
    Io ! {take, self(), Ref},
    receive
        {Ref, Text} -> Text
    after 2000 ->
        <<>>
    end.

repl_worker() ->
    receive
        upgrade ->
            beamarium_agent:repl_worker();
        {run, Keeper, Lang, Code, Limit, Bound} ->
            {Result, Bound1} = evaluate(Lang, Code, Limit, Bound),
            Keeper ! {done, self(), Result, #{Lang => Bound1}},
            beamarium_agent:repl_worker()
    end.

evaluate(erlang, Code, Limit, Bindings) ->
    try
        Exprs = erlang_exprs(Code),
        {value, Value, Bindings1} = erl_eval:exprs(Exprs, Bindings),
        {#{value => erlang_text(Value, Limit), error => nil}, Bindings1}
    catch
        throw:{beamarium_syntax, Message} ->
            {#{value => nil, error => Message}, Bindings};
        Class:Reason:Stack ->
            {#{value => nil, error => erlang_error(Class, Reason, Stack)}, Bindings}
    end;
evaluate(elixir, Code, Limit, Bound) ->
    case erlang:function_exported('Elixir.Code', module_info, 0) orelse
         code:ensure_loaded('Elixir.Code') =:= {module, 'Elixir.Code'} of
        false ->
            {#{value => nil, error => <<"Elixir is not loaded on this node">>}, Bound};
        true ->
            {Binding, Env} = case Bound of
                undefined -> {[], 'Elixir.Code':env_for_eval([{file, <<"repl">>}])};
                _ -> Bound
            end,
            Run = fun() ->
                try
                    Quoted = 'Elixir.Code':'string_to_quoted!'(Code, [{file, <<"repl">>}]),
                    {ok, 'Elixir.Code':eval_quoted_with_env(Quoted, Binding, Env)}
                catch
                    Class:Reason:Stack ->
                        {error, 'Elixir.Exception':format_banner(Class, Reason, Stack)}
                end
            end,
            %% The compiler says what is wrong with the code in diagnostics, which it
            %% would else write to the node's own output.
            {Ran, Notes} = case erlang:function_exported('Elixir.Code', with_diagnostics, 1) of
                true -> 'Elixir.Code':with_diagnostics(Run);
                false -> {Run(), []}
            end,
            Said = [iolist_to_binary([atom_to_binary(Severity, utf8), <<": ">>, Message])
                    || #{severity := Severity, message := Message} <- Notes,
                       is_binary(Message)],
            case Ran of
                {ok, {Value, Binding1, Env1}} ->
                    [io:put_chars([Note, $\n]) || Note <- Said],
                    Text = 'Elixir.Kernel':inspect(Value, [{limit, 50}, {printable_limit, Limit},
                                                           {pretty, true}, {width, 80}]),
                    {#{value => cut(Text, Limit), error => nil}, {Binding1, Env1}};
                {error, Banner} ->
                    Whole = iolist_to_binary(lists:join($\n, [Banner | Said])),
                    {#{value => nil, error => cut(Whole, Limit)}, {Binding, Env}}
            end
    end.

%% The expressions in `Code`, which need no full stop at the end.
erlang_exprs(Code) ->
    Chars = case unicode:characters_to_list(Code) of
        List when is_list(List) -> List;
        _ -> erlang:throw({beamarium_syntax, <<"The code is not valid UTF-8">>})
    end,
    Tokens = case erl_scan:string(Chars) of
        {ok, Scanned, _} -> Scanned;
        {error, {_, Scanner, Why}, _} -> erlang:throw({beamarium_syntax, syntax(Scanner, Why)})
    end,
    Ended = case lists:reverse(Tokens) of
        [{dot, _} | _] -> Tokens;
        _ -> Tokens ++ [{dot, 1}]
    end,
    case erl_parse:parse_exprs(Ended) of
        {ok, Exprs} -> Exprs;
        {error, {_, Parser, Why1}} -> erlang:throw({beamarium_syntax, syntax(Parser, Why1)})
    end.

syntax(Module, Why) ->
    text("* ~ts", [Module:format_error(Why)]).

erlang_text(Value, Limit) ->
    cut(unicode:characters_to_binary(io_lib:format("~tP", [Value, 50], [{chars_limit, Limit}])),
        Limit).

%% The error without the frames of the evaluator and of this module under it.
erlang_error(Class, Reason, Stack) ->
    Own = fun({M, _, _, _}) -> M =:= erl_eval orelse M =:= beamarium_agent end,
    Shown = lists:takewhile(fun(Frame) -> not Own(Frame) end, Stack),
    Frames = [text("~n    in ~ts", [mfa_text({M, F, arity(A)})]) || {M, F, A, _} <- Shown],
    iolist_to_binary([text("** exception ~ts: ~tP", [Class, Reason, 30]) | Frames]).

arity(Args) when is_list(Args) -> length(Args);
arity(Arity) -> Arity.

text(Format, Args) ->
    unicode:characters_to_binary(io_lib:format(Format, Args)).

cut(Text, Limit) ->
    case string:length(Text) > Limit of
        true ->
            Kept = unicode:characters_to_binary(string:slice(Text, 0, Limit)),
            <<Kept/binary, "\n... cut at ", (integer_to_binary(Limit))/binary, " characters">>;
        false ->
            Text
    end.

%% The group leader of the code a REPL runs: it keeps what is written, up to a size, until
%% the keeper takes it. It has nothing to read.
repl_io(Kept, Size) ->
    receive
        {io_request, From, ReplyAs, Request} ->
            {Reply, Chars} = io_request(Request),
            From ! {io_reply, ReplyAs, Reply},
            Bytes = erlang:iolist_size(Chars),
            case Size > 200000 of
                true -> beamarium_agent:repl_io(Kept, Size);
                false -> beamarium_agent:repl_io([Chars | Kept], Size + Bytes)
            end;
        {take, From, Ref} ->
            Text = iolist_to_binary(lists:reverse(Kept)),
            Note = case Size > 200000 of
                true -> <<"\n... more output was dropped">>;
                false -> <<>>
            end,
            From ! {Ref, <<Text/binary, Note/binary>>},
            beamarium_agent:repl_io([], 0);
        _ ->
            beamarium_agent:repl_io(Kept, Size)
    end.

io_request({put_chars, Chars}) ->
    {ok, written(Chars)};
io_request({put_chars, Module, Function, Args}) ->
    io_request({put_chars, unicode, Module, Function, Args});
io_request({put_chars, _Encoding, Chars}) ->
    {ok, written(Chars)};
io_request({put_chars, _Encoding, Module, Function, Args}) ->
    try {ok, written(erlang:apply(Module, Function, Args))}
    catch _:_ -> {{error, Function}, <<>>}
    end;
io_request({requests, Requests}) ->
    lists:foldl(fun(Request, {_, Chars}) ->
                    {Reply, More} = io_request(Request),
                    {Reply, [Chars, More]}
                end, {ok, <<>>}, Requests);
io_request(getopts) ->
    {[{binary, true}, {encoding, unicode}], <<>>};
io_request({get_geometry, _}) ->
    {{error, enotsup}, <<>>};
io_request({setopts, _}) ->
    {ok, <<>>};
io_request(Request) when is_tuple(Request), tuple_size(Request) > 0 ->
    case erlang:atom_to_list(element(1, Request)) of
        "get_" ++ _ -> {eof, <<>>};
        _ -> {{error, request}, <<>>}
    end;
io_request(_) ->
    {{error, request}, <<>>}.

written(Chars) ->
    case unicode:characters_to_binary(Chars) of
        Text when is_binary(Text) -> Text;
        _ -> <<>>
    end.

%% Tracing. One process per node, registered as beamarium_tracer, owns the trace session,
%% so the session lives as long as it does. It writes each event to text as it comes, so
%% the node never keeps a traced term, and it ends every trace when calls come faster than
%% a person can read them.

%% Traces the function at `line` of `file`, or ends its trace when it has one. `rel` is the
%% file's path inside the project, which finds the module when the node names the file by
%% another path to it.
trace_toggle(#{file := File, rel := Rel, line := Line})
  when is_binary(File), is_binary(Rel), is_integer(Line) ->
    trace_call({toggle, File, Rel, Line}).

trace_clear() ->
    case erlang:whereis(beamarium_tracer) of
        undefined -> #{points => []};
        _ -> trace_call(clear)
    end.

%% The traced functions and the events since the last take.
trace_take(#{limit := Limit}) when is_integer(Limit) ->
    case erlang:whereis(beamarium_tracer) of
        undefined -> #{points => [], events => [], dropped => 0, notice => nil};
        _ -> trace_call({take, Limit})
    end.

trace_call(Request) ->
    Tracer = tracer_pid(),
    Ref = erlang:monitor(process, Tracer),
    Tracer ! {call, self(), Ref, Request},
    receive
        {Ref, Reply} ->
            erlang:demonitor(Ref, [flush]),
            Reply;
        {'DOWN', Ref, process, _, Reason} ->
            {error, text("The tracer stopped: ~tP", [Reason, 10])}
    after 10000 ->
        erlang:demonitor(Ref, [flush]),
        {error, <<"The tracer did not answer">>}
    end.

tracer_pid() ->
    case erlang:whereis(beamarium_tracer) of
        undefined ->
            Pid = erlang:spawn(beamarium_agent, tracer, []),
            try erlang:register(beamarium_tracer, Pid) of
                true -> Pid
            catch
                error:badarg ->
                    erlang:exit(Pid, kill),
                    tracer_pid()
            end;
        Pid ->
            Pid
    end.

tracer() ->
    beamarium_agent:trace_keep(#{session => undefined, points => [], events => [], count => 0,
                                 dropped => 0, depth => #{}, second => 0, calls => 0,
                                 notice => nil}).

%% Every turn of the loop is a call by the module's name, so the tracer moves to a new
%% version of this module at its next message, and its state keeps its keys.
trace_keep(State) ->
    Wait = case maps:get(session, State) of
        undefined -> infinity;
        _ -> 5000
    end,
    receive
        {call, From, Ref, Request} ->
            {Reply, Next} = trace_handle(Request, State),
            From ! {Ref, Reply},
            beamarium_agent:trace_keep(Next);
        Event when element(1, Event) =:= trace_ts; element(1, Event) =:= trace ->
            beamarium_agent:trace_keep(trace_event(Event, State));
        _ ->
            beamarium_agent:trace_keep(State)
    after Wait ->
        beamarium_agent:trace_keep(trace_unread(State))
    end.

%% Beamarium reads the calls a few times a second. When it has not for 10 seconds it has
%% gone, and a trace nobody reads only slows the node, so every trace ends.
trace_read(State) ->
    State#{taken => erlang:monotonic_time(millisecond)}.

trace_unread(#{session := undefined} = State) ->
    State;
trace_unread(State) ->
    Since = erlang:monotonic_time(millisecond) - maps:get(taken, State, 0),
    case Since > 10000 of
        true -> trace_off(State, <<"Tracing ended: Beamarium stopped reading the calls.">>);
        false -> State
    end.

trace_handle({toggle, File, Rel, Line}, State0) ->
    #{points := Points} = State = trace_rearm(trace_read(State0)),
    case trace_find(File, Rel, Line) of
        {error, Message} ->
            {{error, Message}, State};
        {ok, Module, Found} ->
            Here = [P || P = #{module := M, function := F, arity := A} <- Points, M =:= Module,
                         lists:member({F, A}, [{FF, FA} || {FF, FA, _} <- Found])],
            case Here of
                [] ->
                    State1 = trace_session(State),
                    Md5 = Module:module_info(md5),
                    Stamp = beam_stamp(Module),
                    New = [#{module => Module, function => F, arity => A, file => File,
                             line => L, md5 => Md5, stamp => Stamp} || {F, A, L} <- Found],
                    [trace_pattern(maps:get(session, State1), P, true) || P <- New],
                    Next = State1#{points := Points ++ New},
                    {#{points => points_out(Next)}, Next};
                _ ->
                    [trace_pattern(maps:get(session, State), P, false) || P <- Here],
                    Next = trace_ended(State#{points := Points -- Here}),
                    {#{points => points_out(Next)}, Next}
            end
    end;
trace_handle(clear, State) ->
    Next = trace_off(State, nil),
    {#{points => []}, Next};
trace_handle({take, Limit}, State) ->
    State1 = trace_rearm(trace_read(State)),
    #{events := Events, count := Count, dropped := Dropped, notice := Notice} = State1,
    All = lists:reverse(Events),
    {Taken, Kept} = case Count > Limit of
        true -> lists:split(Limit, All);
        false -> {All, []}
    end,
    Reply = #{points => points_out(State1), events => Taken, dropped => Dropped,
              notice => Notice},
    %% A burst leaves a large heap behind, which an idle tracer would keep.
    _ = Kept =:= [] andalso erlang:garbage_collect(),
    {Reply, State1#{events := lists:reverse(Kept), count := length(Kept), dropped := 0,
                    notice := nil}}.

points_out(#{points := Points}) ->
    [#{module => atom_text(M), function => atom_to_binary(F, utf8), arity => A, file => File,
       line => L} || #{module := M, function := F, arity := A, file := File, line := L} <- Points].

%% The session starts with the first trace and ends with the last, so a node with nothing
%% traced pays nothing.
trace_session(#{session := undefined} = State) ->
    Session = case trace_sessions() of
        true ->
            S = trace:session_create(beamarium, self(), []),
            _ = trace:process(S, all, true, [call, timestamp]),
            _ = trace:process(S, self(), false, [call]),
            S;
        false ->
            _ = erlang:trace(all, true, [call, {tracer, self()}, timestamp]),
            _ = erlang:trace(self(), false, [call]),
            legacy
    end,
    State#{session := Session, notice := nil};
trace_session(State) ->
    State.

%% Trace sessions came in OTP 27. Before them the node has one call tracer for each
%% process, which Beamarium then shares with dbg and its like.
trace_sessions() ->
    _ = code:ensure_loaded(trace),
    erlang:function_exported(trace, session_create, 3).

trace_pattern(Session, #{module := M, function := F, arity := A}, On) ->
    Spec = case On of
        true -> [{'_', [], [{exception_trace}, {enable_trace, send}]}];
        false -> false
    end,
    try
        case Session of
            legacy -> erlang:trace_pattern({M, F, A}, Spec, [local]);
            undefined -> 0;
            S -> trace:function(S, {M, F, A}, Spec, [local])
        end
    catch
        _:_ -> 0
    end.

trace_ended(#{points := []} = State) -> trace_off(State, nil);
trace_ended(State) -> State.

trace_off(#{session := Session, points := Points} = State, Notice) ->
    [trace_pattern(Session, P, false) || P <- Points],
    case Session of
        undefined -> ok;
        legacy -> quietly(fun() -> erlang:trace(all, false, [call, send]) end);
        S -> quietly(fun() -> trace:session_destroy(S) end)
    end,
    State#{session := undefined, points := [], depth := #{}, notice := Notice,
           senders => #{}, unseen => [], aliases => #{}}.

%% A new version of a traced module drops its trace, so each take sets it again. A build
%% that changes only where functions sit leaves the loaded code as it was, so each take also
%% reads the lines again when the module's beam file changed.
trace_rearm(#{session := Session, points := Points} = State) ->
    {Kept, Gone} = lists:foldr(
        fun(P, {K, G}) ->
            case trace_moved(P) of
                {same, P1} ->
                    {[P1 | K], G};
                {moved, P1} ->
                    trace_pattern(Session, P1, true),
                    {[P1 | K], G};
                gone ->
                    {K, [P | G]}
            end
        end,
        {[], []},
        Points),
    State1 = State#{points := Kept},
    case Gone of
        [] ->
            State1;
        _ ->
            Names = lists:join(<<", ">>, [mfa_text({M, F, A}) || #{module := M, function := F, arity := A} <- Gone]),
            Notice = iolist_to_binary([Names, <<" is gone from the code, so its trace ended.">>]),
            (trace_ended(State1))#{notice := Notice}
    end.

%% `same` with the point's line read again when only the beam file changed, `moved` when
%% a new version is loaded and the trace must be set on it, `gone` when that version has no
%% such function.
trace_moved(#{module := M, function := F, arity := A, md5 := Md5} = P) ->
    Stamp = beam_stamp(M),
    case erlang:module_loaded(M) of
        false ->
            {same, P};
        true ->
            Now = M:module_info(md5),
            case {Now =:= Md5, Stamp =:= maps:get(stamp, P, undefined)} of
                {true, true} ->
                    {same, P};
                {SameCode, _} ->
                    Line = [L || {Fn, Ar, L} <- trace_functions(M), Fn =:= F, Ar =:= A],
                    case {SameCode, Line} of
                        {true, [L | _]} -> {same, P#{stamp => Stamp, line := L}};
                        {true, []} -> {same, P#{stamp => Stamp}};
                        {false, [L | _]} -> {moved, P#{stamp => Stamp, md5 := Now, line := L}};
                        {false, []} -> gone
                    end
            end
    end.

beam_stamp(M) ->
    case code:which(M) of
        Path when is_list(Path) ->
            case file:read_file_info(Path, [{time, posix}]) of
                {ok, Info} -> {element(2, Info), element(6, Info), element(12, Info)};
                _ -> undefined
            end;
        _ ->
            undefined
    end.

quietly(Fun) ->
    try Fun() catch _:_ -> ok end.

%% The module that `file` built, and the functions that start on the line of the one
%% `line` is in: one, or several when default arguments make more than one arity.
trace_find(File, Rel, Line) ->
    Path = binary_to_list(File),
    Tail = "/" ++ binary_to_list(Rel),
    Sources = [{M, S} || {M, _} <- code:all_loaded(), S <- [module_source(M)], S =/= undefined],
    Exact = [M || {M, S} <- Sources, S =:= Path],
    Near = [M || {M, S} <- Sources, lists:suffix(Tail, S), string:find(S, "/deps/") =:= nomatch],
    case Exact ++ Near of
        [] ->
            {error, <<"No module on the node comes from this file. Save the file so it builds, "
                      "and start the node if it is not up.">>};
        Modules ->
            trace_in(lists:usort(Modules), Line)
    end.

trace_in([], _Line) ->
    {error, <<"No function starts at or above this line.">>};
trace_in([Module | Rest], Line) ->
    Functions = trace_functions(Module),
    Above = [L || {_, _, L} <- Functions, L =< Line],
    case Above of
        [] ->
            trace_in(Rest, Line);
        _ ->
            Start = lists:max(Above),
            {ok, Module, [F || F = {_, _, L} <- Functions, L =:= Start]}
    end.

module_source(M) ->
    try proplists:get_value(source, M:module_info(compile)) of
        Source when is_list(Source) -> Source;
        _ -> undefined
    catch
        _:_ -> undefined
    end.

%% Each function the user wrote, with the line it starts on, from the module's debug info.
trace_functions(M) ->
    try
        Beam = code:which(M),
        {ok, {M, [{debug_info, {debug_info_v1, Backend, Data}}]}} =
            beam_lib:chunks(Beam, [debug_info]),
        {ok, Forms} = Backend:debug_info(erlang_v1, M, Data, []),
        [{F, A, erl_anno:line(Anno)} || {function, Anno, F, A, _} <- Forms,
                                        not erl_anno:generated(Anno),
                                        user_written(F), is_integer(erl_anno:line(Anno)),
                                        erl_anno:line(Anno) > 0]
    catch
        _:_ -> []
    end.

user_written(module_info) -> false;
user_written(F) ->
    case atom_to_list(F) of
        "__" ++ _ -> false;
        "-" ++ _ -> false;
        _ -> true
    end.

trace_event(Event, #{count := Count, dropped := Dropped} = State) ->
    State1 = trace_counted(State),
    case maps:get(session, State1) of
        undefined ->
            State1;
        _ when Count >= 2000 ->
            State1#{dropped := Dropped + 1};
        _ ->
            case trace_row(Event, State1) of
                {Row, Depth} ->
                    State2 = trace_sender(maps:get(pid, Row), State1),
                    #{events := Events, count := Count2} = State2,
                    State2#{events := [Row | Events], count := Count2 + 1, depth := Depth};
                {send, To, Msg, Row} ->
                    trace_send(To, Msg, Row, State1);
                skip ->
                    State1
            end
    end.

%% A traced call turns on tracing of what its process sends, in the call's match spec so no
%% message after it is missed. The sequence diagram draws the messages between processes
%% that ran a traced function, so a message is kept when its receiver ran one too. One sent
%% before the receiver's first traced call waits in `unseen` until that call.
trace_sender(PidText, State) ->
    Senders = maps:get(senders, State, #{}),
    case maps:is_key(PidText, Senders) of
        true ->
            State;
        false ->
            Unseen = maps:get(unseen, State, []),
            {Mine, Others} = lists:partition(fun({To, _}) -> To =:= PidText end, Unseen),
            #{events := Events, count := Count} = State,
            Waiting = [Row || {_, Row} <- lists:reverse(Mine)],
            State#{senders => Senders#{PidText => true}, unseen => Others,
                   events := lists:reverse(Waiting) ++ Events,
                   count := Count + length(Waiting)}
    end.

%% A gen call's reply goes to an alias of the caller, which the call's request names.
trace_send(To, Msg, Row, State) ->
    Aliases0 = maps:get(aliases, State, #{}),
    Aliases = case Msg of
        {'$gen_call', {Caller, [alias | Alias]}, _} when is_pid(Caller) ->
            case maps:size(Aliases0) > 1000 of
                true -> #{Alias => Caller};
                false -> Aliases0#{Alias => Caller}
            end;
        _ ->
            Aliases0
    end,
    Receiver = case To of
        _ when is_pid(To) -> To;
        _ -> maps:get(To, Aliases, undefined)
    end,
    State1 = State#{aliases => maps:remove(To, Aliases)},
    case is_pid(Receiver) andalso node(Receiver) =:= node() of
        true ->
            ToText = pid_text(Receiver),
            Text = short(message_text(Msg, not is_pid(To))),
            trace_message(ToText, Row#{to := ToText, text := Text}, State1);
        false ->
            State1
    end.

%% How the diagram labels a message: an OTP call, cast or reply by what it carries.
message_text({'$gen_call', {_, _}, Request}, _) ->
    iolist_to_binary([<<"call ">>, value_text(Request)]);
message_text({'$gen_cast', Request}, _) ->
    iolist_to_binary([<<"cast ">>, value_text(Request)]);
message_text({_Tag, Reply}, true) ->
    iolist_to_binary([<<"reply ">>, value_text(Reply)]);
message_text(Msg, _) ->
    value_text(Msg).

trace_message(To, Row, #{events := Events, count := Count} = State) ->
    case maps:is_key(To, maps:get(senders, State, #{})) of
        true ->
            State#{events := [Row | Events], count := Count + 1};
        false ->
            Unseen = lists:sublist([{To, Row} | maps:get(unseen, State, [])], 100),
            State#{unseen => Unseen}
    end.

%% Ends every trace once calls come faster than 2000 a second.
trace_counted(#{second := Second, calls := Calls} = State) ->
    Now = erlang:monotonic_time(second),
    case Now =:= Second of
        false ->
            trace_unread(State#{second := Now, calls := 1});
        true when Calls + 1 > 2000 ->
            trace_off(State, <<"Tracing ended: more than 2000 calls a second. "
                               "Trace a function that is called less often.">>);
        true ->
            State#{calls := Calls + 1}
    end.

trace_row({trace_ts, Pid, call, {M, F, Args}, Ts}, #{depth := Depth}) ->
    D = maps:get(Pid, Depth, 0),
    Row = row_of(Pid, call, M, F, length(Args), D, Ts, call_text(M, F, Args)),
    {Row, maps:put(Pid, D + 1, Depth)};
trace_row({trace_ts, Pid, return_from, {M, F, A}, Value, Ts}, #{depth := Depth}) ->
    D = max(maps:get(Pid, Depth, 1) - 1, 0),
    {row_of(Pid, return, M, F, A, D, Ts, value_text(Value)), maps:put(Pid, D, Depth)};
trace_row({trace_ts, Pid, exception_from, {M, F, A}, {Class, Reason}, Ts}, #{depth := Depth}) ->
    D = max(maps:get(Pid, Depth, 1) - 1, 0),
    Text = iolist_to_binary([atom_to_binary(Class, utf8), <<": ">>, value_text(Reason)]),
    {row_of(Pid, exception, M, F, A, D, Ts, Text), maps:put(Pid, D, Depth)};
trace_row({trace_ts, Pid, send, Msg, To, Ts}, #{depth := Depth}) ->
    {send, To, Msg, row_of(Pid, send, erlang, send, 2, maps:get(Pid, Depth, 0), Ts,
                           value_text(Msg))};
trace_row(_, _) ->
    skip.

row_of(Pid, Kind, M, F, A, Depth, {Mega, Sec, Micro}, Text) ->
    Name = case erlang:process_info(Pid, registered_name) of
        {registered_name, N} when is_atom(N) -> atom_text(N);
        _ -> <<>>
    end,
    #{pid => pid_text(Pid), name => Name, kind => Kind, module => atom_text(M),
      function => atom_to_binary(F, utf8), arity => A, depth => Depth,
      at_us => (Mega * 1000000 + Sec) * 1000000 + Micro, text => short(Text), to => nil}.

call_text(M, F, Args) ->
    Sep = case is_elixir(M) of true -> <<".">>; false -> <<":">> end,
    iolist_to_binary([atom_text(M), Sep, atom_to_binary(F, utf8), <<"(">>,
                      lists:join(<<", ">>, [value_text(A) || A <- Args]), <<")">>]).

value_text(Term) ->
    try
        case erlang:module_loaded('Elixir.Kernel') of
            true -> 'Elixir.Kernel':inspect(Term, [{limit, 8}, {printable_limit, 80}]);
            false -> text("~0tP", [Term, 8])
        end
    catch
        _:_ -> text("~0tP", [Term, 8])
    end.

short(Text) ->
    case string:length(Text) > 300 of
        true -> unicode:characters_to_binary([string:slice(Text, 0, 300), <<"...">>]);
        false -> Text
    end.
