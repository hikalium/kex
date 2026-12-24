#!/bin/sh
# Fetch one commit of Linux, without history, into a directory.
#
#   defcheck/fetch-linux.sh <commit> <directory>
set -eu
rev=$1
dir=$2
mkdir -p "$dir"
cd "$dir"
if [ "$(git rev-parse -q --verify HEAD 2>/dev/null || true)" = "$rev" ]; then
	exit 0
fi
git init -q .
git fetch -q --depth 1 https://github.com/torvalds/linux.git "$rev"
git checkout -q --detach FETCH_HEAD
test "$(git rev-parse HEAD)" = "$rev"
