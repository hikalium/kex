#!/bin/sh
# Run every comparison and write the reports.
#
#   defcheck/run-compare.sh <truth-dir> <out-dir> [<scanner-defs.tsv> [<kernel-source>]]
#
# <truth-dir> holds ctags/defs.tsv and, for each architecture that was
# built, dwarf-<arch>/defs.tsv and dwarf-<arch>/config. Without a scanner
# list only the two truths are compared with each other, which checks the
# checking itself. Exits with 1 when a limit in defcheck/baseline.tsv is
# broken, after running all comparisons, and with 2 when a comparison could
# not be made or no architecture was built.
set -eu
truth=$1
out=$2
scan=${3:-}
src=${4:-}
here=$(dirname "$0")
defcheck=${KEX_DEFCHECK:-kex-defcheck}
mkdir -p "$out"
: > "$out/report.md"
: > "$out/summary.jsonl"
status=0
found=

# What clang records with a file and line. Enumerators have no line in
# DWARF and macros are not in .debug_info.
dwarf_kinds=function,variable,struct,union,enum,typedef
ctags_kinds=function,variable,struct,union,enum,enumerator,typedef,macro

compare() {
	label=$1
	shift
	rm -f "$out/$label.json"
	"$defcheck" compare --label "$label" --baseline "$here/baseline.tsv" \
		--diff-out "$out/$label.diff.tsv" --summary-out "$out/$label.json" \
		${src:+--source "$src"} \
		"$@" >> "$out/report.md" || status=1
	# A comparison that could not run leaves no summary.
	if [ -f "$out/$label.json" ]; then
		cat "$out/$label.json" >> "$out/summary.jsonl"
	else
		echo "$label: no comparison was made" >&2
		status=2
	fi
	echo >> "$out/report.md"
}

for dir in "$truth"/dwarf-*; do
	[ -f "$dir/defs.tsv" ] || continue
	found=1
	arch=${dir##*/dwarf-}
	compare "ctags-vs-dwarf-$arch" --truth "$dir/defs.tsv" \
		--candidate "$truth/ctags/defs.tsv" --partial-truth \
		--kinds "$dwarf_kinds" --known "$here/known-ctags-vs-dwarf.tsv"
	if [ -n "$scan" ]; then
		compare "scan-vs-dwarf-$arch" --truth "$dir/defs.tsv" \
			--candidate "$scan" --partial-truth --config "$dir/config" \
			--kinds "$dwarf_kinds,label" --known "$here/known-scan-vs-dwarf.tsv"
	fi
done
if [ -n "$scan" ]; then
	compare scan-vs-ctags --truth "$truth/ctags/defs.tsv" --candidate "$scan" \
		--kinds "$ctags_kinds" --known "$here/known-scan-vs-ctags.tsv"
fi
if [ -z "$found" ]; then
	echo "no dwarf-*/defs.tsv in $truth" >&2
	exit 2
fi
exit $status
