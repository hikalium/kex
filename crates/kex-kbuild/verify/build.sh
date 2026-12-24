#!/bin/sh
# Builds one architecture's defconfig with clang and records what was
# compiled, as the ground truth for `kex-kbuild check`.
#
# usage: build.sh <linux-source-dir> <arch> <out-dir>
#
# Writes <out-dir>/<arch>.config (the .config) and <out-dir>/<arch>.built
# (the source files Kbuild compiled, relative to the source directory, taken
# from the `source_<object> := <path>` line of each object's .cmd file).
# Needs clang, lld, llvm binutils, make, flex, bison, bc, libelf and libssl
# headers. Nothing from the kernel build goes into the kex index.
set -eu
src=$(cd "$1" && pwd)
arch=$2
out=$3
case $arch in
x86_64) karch=x86_64 defconfig=defconfig ;;
arm64) karch=arm64 defconfig=defconfig ;;
riscv64) karch=riscv defconfig=defconfig ;;
ppc64) karch=powerpc defconfig=ppc64_defconfig ;;
*)
	echo "unknown architecture: $arch" >&2
	exit 2
	;;
esac
build=$out/build-$arch
mkdir -p "$build"
make -C "$src" O="$(cd "$build" && pwd)" ARCH=$karch LLVM=1 $defconfig >"$out/$arch.log" 2>&1
# -k: keep compiling after an error so one broken driver or a failed final
# link does not hide the rest. The exit status is recorded, not fatal.
status=0
make -C "$src" O="$(cd "$build" && pwd)" ARCH=$karch LLVM=1 -k -j"$(nproc)" >>"$out/$arch.log" 2>&1 || status=$?
echo "make exited with $status" >>"$out/$arch.log"
cp "$build/.config" "$out/$arch.config"
find "$build" -name '.*.o.cmd' -exec grep -h '^source_' {} + |
	sed -n "s|^source_[^ ]* := $src/||p" | LC_ALL=C sort -u >"$out/$arch.built"
echo "$arch: make exited with $status, $(wc -l <"$out/$arch.built") sources compiled"
