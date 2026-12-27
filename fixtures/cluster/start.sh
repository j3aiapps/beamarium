#!/bin/sh
# Starts cl_a, cl_b, and cl_c @localhost running the cluster app, with b and c connected to a.
# Every node listens on loopback only and shares one random cookie. Pids, logs, and the
# cookie go to run/. Stop them with stop.sh.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
run="$here/run"
nodes="cl_a cl_b cl_c"

if [ -d "$run" ] && ls "$run"/*.pid >/dev/null 2>&1; then
  echo "The cluster is already running. Stop it with $here/stop.sh first." >&2
  exit 1
fi

mkdir -p "$run"
(cd "$here" && MIX_ENV=dev mix compile >/dev/null)

cookie=$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')
(umask 077 && printf '%s\n' "$cookie" >"$run/cookie")

# `erl` starts an epmd when none runs. Bound to loopback only when no epmd answers, since
# a second one on loopback would hide the nodes of an epmd already listening everywhere.
if ! epmd -names >/dev/null 2>&1; then
  ERL_EPMD_ADDRESS=127.0.0.1
  export ERL_EPMD_ADDRESS
fi
epmd_before=$(pgrep -x epmd || true)

connect='Enum.any?(1..100, fn _ -> Node.connect(:"cl_a@localhost") || (Process.sleep(100); false) end) || System.halt(1)'

for name in $nodes; do
  eval_code='true'
  [ "$name" = cl_a ] || eval_code=$connect
  (
    cd "$here"
    MIX_ENV=dev nohup elixir --sname "$name@localhost" --cookie "$cookie" \
      --erl "-kernel inet_dist_use_interface {127,0,0,1}" \
      -S mix run --no-halt -e "$eval_code" </dev/null >"$run/$name.log" 2>&1 &
    echo $! >"$run/$name.pid"
  )
done

for name in $nodes; do
  tries=0
  until epmd -names 2>/dev/null | grep -q "^name $name at"; do
    tries=$((tries + 1))
    if [ $tries -gt 300 ]; then
      echo "$name did not register with epmd. Its log is $run/$name.log." >&2
      exit 1
    fi
    sleep 0.1
  done
done

for pid in $(pgrep -x epmd || true); do
  case " $(echo $epmd_before) " in
    *" $pid "*) ;;
    *) echo "$pid" >"$run/epmd.pid" ;;
  esac
done

echo "Run dir: $run"
echo "Cookie:  $cookie (also in $run/cookie)"
for name in $nodes; do echo "Node:    $name@localhost (pid $(cat "$run/$name.pid"))"; done
