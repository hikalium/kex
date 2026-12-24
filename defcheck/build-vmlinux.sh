#!/bin/sh
# Build vmlinux with clang for one architecture's defconfig, with DWARF 5
# debug info, so that kex-defcheck can read the definitions the compiler saw.
#
#   defcheck/build-vmlinux.sh <arch> <kernel-source> <build-dir>
#
# <arch> is one of x86_64, arm64, riscv64, ppc64. Only `vmlinux` is built:
# code configured as a module (=m) is not compiled, which keeps the build
# short. The resulting <build-dir>/.config is the one the definitions are
# checked against. Needs clang, lld, llvm binutils, flex, bison, bc,
# libelf-dev and libssl-dev. Used by CI only; nothing here feeds the
# published data.
set -eu

arch=$1
src=$(cd "$2" && pwd)
out=$3

case $arch in
x86_64) karch=x86_64 defconfig=x86_64_defconfig ;;
arm64) karch=arm64 defconfig=defconfig ;;
riscv64) karch=riscv defconfig=defconfig ;;
ppc64) karch=powerpc defconfig=ppc64le_defconfig ;;
*)
	echo "unknown architecture: $arch" >&2
	exit 2
	;;
esac

mkdir -p "$out"
out=$(cd "$out" && pwd)
m() { make -C "$src" O="$out" ARCH="$karch" LLVM="${LLVM:-1}" "$@"; }

m "$defconfig"
# Debug info is the only change from the defconfig. BTF needs pahole and
# split, reduced or compressed debug info would hide what we read.
"$src/scripts/config" --file "$out/.config" \
	-d DEBUG_INFO_NONE -e DEBUG_INFO -e DEBUG_INFO_DWARF5 \
	-d DEBUG_INFO_DWARF_TOOLCHAIN_DEFAULT -d DEBUG_INFO_DWARF4 \
	-d DEBUG_INFO_BTF -d DEBUG_INFO_REDUCED -d DEBUG_INFO_SPLIT \
	-e DEBUG_INFO_COMPRESSED_NONE -d DEBUG_INFO_COMPRESSED_ZLIB \
	-d DEBUG_INFO_COMPRESSED_ZSTD -d GDB_SCRIPTS -d WERROR
m olddefconfig
grep -q '^CONFIG_DEBUG_INFO_DWARF5=y' "$out/.config"
m -j"${JOBS:-$(nproc)}" ${KCFLAGS:+KCFLAGS="$KCFLAGS"} vmlinux
