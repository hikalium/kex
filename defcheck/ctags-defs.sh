#!/bin/sh
# List every definition universal-ctags finds in a kernel tree, in all
# branches of #if and in files no configuration builds.
#
#   defcheck/ctags-defs.sh <kernel-source> > ctags.raw
#
# The output is name, kind, language, path and line, separated by tabs;
# `kex-defcheck ctags-defs` turns it into a definition list. Headers are read
# as C, as the kernel's own scripts/tags.sh does. Used by CI only.
set -eu
cd "$1"
# Attribute macros that ctags would otherwise take for the name being
# defined; the list is the one in the kernel's scripts/tags.sh.
ignore=__initdata,__exitdata,__initconst,__ro_after_init,__initdata_memblock
ignore=$ignore,__refdata,__attribute,__maybe_unused,__always_unused
ignore=$ignore,__acquires,__releases,__deprecated,__always_inline
ignore=$ignore,__read_mostly,__aligned,____cacheline_aligned
ignore=$ignore,____cacheline_aligned_in_smp,__cacheline_aligned
ignore=$ignore,__cacheline_aligned_in_smp,____cacheline_internodealigned_in_smp
ignore=$ignore,__used,__packed,__packed2__,__must_check,__must_hold
ignore=$ignore,EXPORT_SYMBOL,EXPORT_SYMBOL_GPL,ACPI_EXPORT_SYMBOL
ignore=$ignore,DEFINE_TRACE,EXPORT_TRACEPOINT_SYMBOL,EXPORT_TRACEPOINT_SYMBOL_GPL
exec ctags -R --links=no -x --sort=no --languages=C,Asm --langmap=C:+.h -I "$ignore" \
	--_xformat='%N	%K	%l	%F	%n' .
