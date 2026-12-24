#!/bin/sh
# Scans Linus's master and the newest release of every maintained longterm
# series, and fails if a scan takes too long, gives up on a directory, or
# finds implausibly few rules. This catches Makefile constructs that newer
# kernels introduce and the evaluator does not handle yet.
#
# usage: scan-series.sh <linux-git-dir> [kex-kbuild binary]
#
# The git directory is created if missing; only the scanned commits are
# fetched (without history). LIMIT is the seconds allowed per scan;
# MAINLINE and STABLE override the repositories, TAGS the release list.
set -eu
git_dir=$1
bin=${2:-target/release/kex-kbuild}
limit=${LIMIT:-60}
mainline=${MAINLINE:-https://git.kernel.org/pub/scm/linux/kernel/git/torvalds/linux.git}
stable=${STABLE:-https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git}
[ -d "$git_dir" ] || git init --bare -q "$git_dir"
fetch() { git --git-dir "$git_dir" fetch -q --depth=1 --no-tags "$1" "$2" && git --git-dir "$git_dir" rev-parse FETCH_HEAD; }
# kernel.org lists the maintained series; take the longterm versions.
# TAGS overrides the list, for networks that cannot reach www.kernel.org.
tags=${TAGS:-$(curl -fsS https://www.kernel.org/releases.json | tr -d ' \n' | tr '{' '\n' |
	sed -n 's/.*"moniker":"longterm".*"version":"\([0-9.]*\)".*/v\1/p; s/.*"version":"\([0-9.]*\)".*"moniker":"longterm".*/v\1/p' | sort -u)}
[ -n "$tags" ] || { echo "no longterm releases found in releases.json" >&2; exit 2; }
status=0
scan() {
	name=$1 rev=$2
	start=$(date +%s)
	if ! timeout "$limit" "$bin" scan --git-dir "$git_dir" --rev "$rev" >"$git_dir/kbuild-scan.tsv" 2>"$git_dir/kbuild-scan.err"; then
		echo "$name: FAILED, the scan did not finish within $limit seconds"
		status=1
		return
	fi
	rules=$(wc -l <"$git_dir/kbuild-scan.tsv")
	seconds=$(($(date +%s) - start))
	if [ -s "$git_dir/kbuild-scan.err" ] || [ "$rules" -lt 20000 ]; then
		echo "$name: FAILED, $rules rules in $seconds s"
		cat "$git_dir/kbuild-scan.err"
		status=1
	else
		echo "$name: $rules rules in $seconds s"
	fi
}
scan master "$(fetch "$mainline" master)"
for tag in $tags; do
	scan "$tag" "$(fetch "$stable" "refs/tags/$tag")"
done
exit $status
