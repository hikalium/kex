# kex-kbuild

Linux の Makefile と Kbuild ファイルを読み、各ソースファイルがどの `CONFIG_` の条件でコンパイルされるかを求めます。
kex が定義の候補に付ける 3 層の条件（`arch/<arch>/` のパス、Kbuild、ファイル内の `#if`）のうち 2 層目で、相互参照の種別 `built-when` の根拠になります。
依存クレートはありません。カーネルのビルドは検証にだけ使い、索引の生成には使いません。

## 使い方

```sh
cargo run --release -p kex-kbuild -- scan --git-dir target/linux.git --rev v6.12
```

1 行が 1 つのルールで、パス、アーキテクチャ、条件、根拠の `Makefile:行` をタブで区切ります。

```text
kernel/kexec.c	*	CONFIG_KEXEC	kernel/Makefile:75
net/ipv4/tcp.c	*	CONFIG_INET && CONFIG_NET	net/ipv4/Makefile:6
arch/x86/entry/entry_64.S	x86_64	!CONFIG_X86_32	arch/x86/entry/Makefile:14
```

- 1 つのファイルに複数のルールがあれば、いずれかが成り立つときにコンパイルされます。ルールのないファイル（ヘッダ、`#include` される `.c`、ホスト用のツール）は Kbuild の条件を持ちません。
- アーキテクチャは `x86_64`、`arm64`、`riscv64`、`ppc64` のいずれかです。走査した全アーキテクチャで同じルールは `*` として 1 回だけ出します。`--arch x86_64,arm64` で対象を絞れます。
- 条件には、ファイルを挙げた行の条件と、そこへ至る全ディレクトリの条件を含みます。
- チェックアウト済みのツリーは `--tree DIR` で読めます。

ライブラリからは `scan(&tree, &arches)` が `Index` を返し、`index.rules(path)` でルールを、`index.built(path, arch, &config)` で `.config` に対する真偽を得ます。

## 条件式

| 表記 | 意味 |
| --- | --- |
| `CONFIG_X` | `y` か `m`。文字列や数値のシンボルでは、空でない値を持つ |
| `CONFIG_X=y`、`CONFIG_X=m` | その値である |
| `CONFIG_X!=y`、`CONFIG_X!=m` | その値でない |
| `CONFIG_X="64"` | 文字列や数値がその値である |
| `!`、`&&`、`\|\|`、括弧 | 否定、かつ、または |
| `1` | 常にコンパイルされる |
| `?(…)` | `cc-option` や `$(shell …)` のように、Makefile だけでは決まらない条件 |

`.config` に対する評価は真、偽、不明の三値です。`?(…)` を含んでいても、ほかの項で決まる場合は真か偽になります。
`#if` の層の `defined(CONFIG_X)` は `=y` のときだけ真ですが、この層の `CONFIG_X` は `y` か `m` です。2 つの層の式は別の欄として扱い、文字列として連結しないでください。

## 読み取る内容

GNU make を実行する代わりに、Makefile の全分岐を同時に評価します。変数の各語に「その語が存在する条件」を持たせ、`$(CONFIG_X)` を `y`、`m`、その他の値の 3 通りに展開します。

- `obj-y`、`obj-m`、`lib-y`、`lib-m`、`extra-y`、`always-y`、`subdir-y`、`subdir-m`、`targets` に入るオブジェクトとディレクトリ
- `foo-objs`、`foo-y`、`foo-m` による複数ファイルのオブジェクト
- `ifeq`、`ifneq`、`ifdef`、`ifndef`、`else`、`include`、`export`、4 種類の代入（`=`、`:=`、`+=`、`?=`）
- `subst`、`patsubst`、`filter`、`filter-out`、`if`、`or`、`and`、`foreach`、`call`、`addprefix`、`addsuffix`、`wildcard`、`sort`、`firstword` などの関数と `$(var:.o=.c)`
- アーキテクチャの Makefile が足すディレクトリ（`core-y`、`libs-y`、`drivers-y`）と、`export` する変数（`BITS` など）
- ルールの中の `$(build)=dir`（ブートイメージや vDSO）と、`%-64.o: %.S` のように別名のソースを指すパターンルール
- Kconfig のシンボルの型。`bool` は `m` にならず、`string` は `y` にならないので、起こらない場合を条件から除きます

読み取らないものは次のとおりです。

- `hostprogs` と `userprogs`（ビルドする機械やユーザー空間で動くプログラム）
- `scripts/link-vmlinux.sh` がコンパイルする `init/version-timestamp.c`
- ビルド中に生成されるソース（ツリーにないため）
- `targets` に載るオブジェクトが既定のビルドで作られるかどうか。`make loader` のように、明示したときだけ作られるものも条件 `1` になります（v6.12 の 4 アーキテクチャの照合では `arch/riscv/boot/loader.S` の 1 件）
- `CONFIG_` 以外のコマンドライン変数（`LLVM=1`、`W=1` など）。未設定として評価します

## 正当性の検証

検証は 3 段階です。

1. `cargo test -p kex-kbuild`。構文ごとの固定テストと、条件式の簡約が意味を変えないことの確認（無作為な 5,000 式を、簡約しない真理値表と全 64 通りの値で比較）。
2. 記録済みのビルドとの照合。`verify/v6.12/<arch>.config` と `<arch>.built` は、Linux v6.12 の defconfig を clang 18 でビルドしたときの `.config` と、実際にコンパイルされたソースの一覧です。`verify/check.sh target/linux.git` が索引と比べ、`verify/known.tsv` で説明していない差が 1 件でもあれば失敗します。数秒で終わるので、PR ごとに CI で実行します。
3. ビルドのやり直し。`verify/build.sh <linux> <arch> <out>` が defconfig を clang でビルドし、各オブジェクトの `.cmd` ファイルにある `source_<object> := <path>` から一覧を作ります。CI では週 1 回実行します。

このほかに `verify/scan-series.sh <git-dir>` が、Linus の master と保守中の各 longterm の最新を走査し、60 秒以内に終わること、途中で打ち切ったディレクトリがないこと、ルールが 2 万件以上あることを見ます。新しいカーネルが持ち込む Makefile の書き方に追従できているかの確認で、PR ごとと週 1 回実行します。評価器は 1 ディレクトリあたりの作業量に上限を持ち、上限に達したディレクトリは `Index::incomplete()` と標準エラー出力で報告します。

照合では、ビルドがコンパイルしたファイルのうち索引の条件が真になる割合（再現率）と、条件が真になるファイルのうちビルドがコンパイルした割合（適合率）を出します。`scripts/` と `tools/` 以下はホスト用のプログラムなので対象外です。

Linux v6.12 の結果は次のとおりです（clang 18、`verify/known.tsv` を適用する前の数）。

| アーキテクチャ | コンパイルされたファイル | 条件が真になったファイル | 両方 | 再現率 | 適合率 |
| --- | ---: | ---: | ---: | ---: | ---: |
| x86_64（`defconfig`） | 2,927 | 2,923 | 2,923 | 99.86% | 100% |
| arm64（`defconfig`） | 8,181 | 8,180 | 8,180 | 99.99% | 100% |
| riscv64（`defconfig`） | 3,869 | 3,869 | 3,868 | 99.97% | 99.97% |
| ppc64（`ppc64_defconfig`） | 3,551 | 3,550 | 3,550 | 99.97% | 100% |

一致しない 6 件は、全アーキテクチャの `init/version-timestamp.c`、x86_64 のホスト用ツール `arch/x86/tools/relocs*` の 3 件、riscv64 の `arch/riscv/boot/loader.S` です。
defconfig が有効にしない設定の分岐は、この照合では確かめられません。
