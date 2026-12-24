#!/bin/sh
# Compares the index with the recorded defconfig builds of Linux v6.12.
#
# usage: check.sh <linux-git-dir> [kex-kbuild binary]
#
# The recorded builds are verify/v6.12/<arch>.config and <arch>.built,
# written by verify/build.sh. Fails if the index and a build differ in a way
# that verify/known.tsv does not explain.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
git_dir=$1
bin=${2:-target/release/kex-kbuild}
rev=adc218676eef25575469234709c2d87185ca223a
status=0
for config in "$here"/v6.12/*.config; do
	arch=$(basename "$config" .config)
	"$bin" check --git-dir "$git_dir" --rev "$rev" --arch "$arch" \
		--config "$here/v6.12/$arch.config" --built "$here/v6.12/$arch.built" \
		--known "$here/known.tsv" --min-recall 0.99 --min-precision 0.99 || status=1
done
exit $status
