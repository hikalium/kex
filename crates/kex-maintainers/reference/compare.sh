#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-only
#
# Checks kex-maintainers against the kernel's own scripts/get_maintainer.pl,
# for every file of a kernel tree.
#
# usage: compare.sh <kernel tree> [<work directory>]
#
# The tree must be a checkout or an unpacked archive: the script looks at the
# files. Answers are kept in the work directory, so a second run with the same
# directory only repeats the comparison. Needs perl, and cargo to build the
# comparing program. Set KEX_JOBS to change how many scripts run at once.
set -eu

tree=$(cd "$1" && pwd)
work=${2:-target/maintainers}
here=$(cd "$(dirname "$0")" && pwd)
jobs=${KEX_JOBS:-$(getconf _NPROCESSORS_ONLN)}
mkdir -p "$work"
work=$(cd "$work" && pwd)

(cd "$tree" && find . -type f -o -type l | sed 's|^\./||' | LC_ALL=C sort) > "$work/paths"

ask() {
    name=$1
    list=$2
    shift 2
    [ -s "$work/$name" ] && return
    rm -f "$work"/part.*
    split -n "l/$jobs" "$list" "$work/part."
    pids=
    for part in "$work"/part.*; do
        (cd "$tree" && perl "$here/batch.pl" scripts/get_maintainer.pl "$@" \
            < "$part" > "$part.out" 2>> "$work/stderr") &
        pids="$pids $!"
    done
    for pid in $pids; do
        wait "$pid" || { echo "$0: get_maintainer.pl failed, see $work/stderr" >&2; exit 1; }
    done
    cat "$work"/part.*.out > "$work/$name.tmp"
    rm -f "$work"/part.*
    mv "$work/$name.tmp" "$work/$name"
}

plain="--no-git --no-git-fallback --no-mailmap --no-remove-duplicates -s"
: > "$work/stderr"

# Which sections match: every path. This is the slow part, because the script
# compiles each of its patterns again for each path: about half an hour on
# four processors for the 86,618 files of v6.12.
ask sections "$work/paths" --sections -f

# Roles, trees and K: lines depend on the path only through the sections that
# match it, so they are checked on fewer paths: one path in 16, and for each
# section the first path that the script matched it to.
awk '
    /^\001/ { path = substr($0, 2); head = 1; wanted = (++n % 16 == 1); next }
    head && $0 != "" { if (!($0 in seen)) { seen[$0] = 1; wanted = 1 } }
    { head = ($0 == "") }
    wanted && path != "" { print path; path = "" }
' "$work/sections" > "$work/paths.sample"

# shellcheck disable=SC2086
ask roles "$work/paths.sample" $plain -f
ask trees "$work/paths.sample" --no-email --no-l --scm -f
# shellcheck disable=SC2086
ask keywords "$work/paths.sample" $plain --keywords-in-file -f

cargo run --release --quiet -p kex-maintainers --example compare -- "$tree" "$work"
