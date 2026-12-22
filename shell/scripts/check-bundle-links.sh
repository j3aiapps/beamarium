#!/bin/sh
# Fails when a program or library in the app links to a library outside macOS itself, such
# as one Homebrew installed, since a Mac without it could not run the app. Every Mach-O file
# must also be built for this Mac's architecture.
set -eu
app=$1
arch=$(uname -m)
bad=0
files=$(find "$app" -type f -perm -u+x -o -type f -name '*.so' -o -type f -name '*.dylib')
for file in $files; do
  file -b "$file" | grep -q Mach-O || continue
  if ! lipo -archs "$file" 2>/dev/null | tr ' ' '\n' | grep -qx "$arch"; then
    echo "not built for $arch: ${file#"$app"/}"
    bad=1
  fi
  for lib in $(otool -L "$file" | tail -n +2 | awk '{print $1}'); do
    case $lib in
      /usr/lib/* | /System/Library/*) ;;
      *)
        echo "${file#"$app"/} links to $lib"
        bad=1
        ;;
    esac
  done
done
[ "$bad" = 0 ] && echo "every program in $(basename "$app") links only to macOS"
exit "$bad"
