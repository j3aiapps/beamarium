#!/bin/sh
# Stops one node started by start.sh (cl_a, cl_b, or cl_c), or all of them. Only processes
# whose pids start.sh recorded are signalled, and an epmd only if start.sh started it.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
run="$here/run"
names=${1:-"cl_a cl_b cl_c"}

for name in $names; do
  file="$run/$name.pid"
  [ -f "$file" ] || continue
  pid=$(cat "$file")
  # A recorded pid that the OS has since given to another program is left alone.
  if ps -o command= -p "$pid" 2>/dev/null | grep -q -- "sname $name@localhost"; then
    kill "$pid"
    tries=0
    while kill -0 "$pid" 2>/dev/null && [ $tries -lt 100 ]; do
      tries=$((tries + 1))
      sleep 0.1
    done
    if kill -0 "$pid" 2>/dev/null; then kill -9 "$pid"; fi
  fi
  rm -f "$file"
  echo "Stopped $name@localhost"
done

if ! ls "$run"/cl_*.pid >/dev/null 2>&1; then
  if [ -f "$run/epmd.pid" ]; then
    pid=$(cat "$run/epmd.pid")
    if [ "$(ps -o comm= -p "$pid" 2>/dev/null | xargs basename 2>/dev/null)" = epmd ]; then
      kill "$pid"
      echo "Stopped the epmd start.sh started"
    fi
  fi
  rm -rf "$run"
fi
