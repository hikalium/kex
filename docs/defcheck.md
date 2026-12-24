# 定義の抽出の正当性検証

自作スキャナ（`crates/kex-scan`）が出す定義の一覧を、独立した 2 つの正解と照合する。道具は `crates/kex-defcheck` と `defcheck/` にあり、CI（`.github/workflows/defcheck.yml`）でだけ動かす。clang と universal-ctags は配布物の生成には使わない。

## 一覧の形式

どの一覧も、1 行 1 定義のタブ区切りテキストである。

```text
name<TAB>kind<TAB>path<TAB>line<TAB>cond
```

`kind` は `function`、`variable`、`struct`、`union`、`enum`、`enumerator`、`typedef`、`macro`、`label` など。`path` はカーネルのソースツリーからの相対パス、`line` は 1 から数える。`cond` はスキャナが記録した `#if` の条件式で、無条件なら空にする。正解の一覧では常に空である。

## 正解 1: コンパイラが見た定義（DWARF）

`defcheck/build-vmlinux.sh <arch> <src> <build>` で、x86_64、arm64、riscv64、ppc64（`ppc64le_defconfig`）の defconfig を clang でビルドする。defconfig からの変更は DWARF 5 のデバッグ情報を有効にすることだけで、`vmlinux` だけを作る。モジュール（`=m`）のコードはコンパイルしない。

`kex-defcheck dwarf-defs` が `llvm-dwarfdump --debug-info` の出力を読み、関数、大域変数、名前のある型、アセンブリのラベルを、コンパイラが記録したファイルと行とともに取り出す。宣言だけのもの、関数の中のもの、ビルドが生成したファイルにあるものは除く。列挙子は DWARF に行番号がなく、マクロは `.debug_info` にないため、この正解には含まれない。

この正解は 1 つの構成しか見ていない。そのため照合（`--partial-truth`）では次のように数える。

- 再現率は、コンパイラが見た定義のうち、同じ名前、ファイル、行でスキャナの一覧にある割合。
- 一致した定義について、スキャナが記録した条件をその `.config` で評価する。偽になるものは「違反」として数える。条件の評価器は `kex-defcheck` の中にスキャナとは別に実装してあり、真、偽、不明の 3 値を返す。`CONFIG_` 以外の名前に依存する条件は不明になる。
- 適合率は、コンパイルされたファイルにあって条件が偽でも不明でもない候補のうち、DWARF にある割合。使われない `static inline` 関数や型は DWARF に出ないため、この値は 100% にはならない。下がっていないことを見るための数値である。

## 正解 2: universal-ctags

`defcheck/ctags-defs.sh <src>` が全ファイルに ctags をかけ、`kex-defcheck ctags-defs` が一覧に変換する。無効な `#if` の分岐やビルドされないファイルも対象になる。シンボリックリンクはたどらない（`scripts/dtc/include-prefixes` が `include/dt-bindings` を二重に数えるため）。v6.12 では約 794 万件（うちマクロが約 567 万件）で、4 コアで 75 秒ほどかかる。ctags はマクロを展開しないので、マクロが生成する定義は含まれない。

## 比較

```sh
defcheck/run-compare.sh <truth-dir> <out-dir> [<scanner-defs.tsv> [<kernel-source>]]
```

`<out-dir>/report.md` に、比較ごとの再現率、適合率、種類別の表、差分の分類を書く。全差分は `<label>.diff.tsv`、数値は `<label>.json` と `summary.jsonl` に出る。スキャナの一覧を渡さないときは、ctags の一覧を DWARF と照合する。これは正解どうしの照合で、検証の道具自体が正しく動いていることを確かめる。

差分は機械的に次の種類に分ける。

| 種類 | 意味 |
|---|---|
| `line-near` / `line-far` | 同じファイルに同じ名前があるが、行が 3 行以内 / それより遠くずれている |
| `other-file` | 同じ名前が別のファイルにだけある |
| `file-absent` | 相手の一覧にそのファイルの定義が 1 件もない |
| `absent` | その名前が相手の一覧にない |
| `pasted` | その行に名前が書かれていない。マクロが貼り合わせて作った名前である |
| `macro-arg` | 名前はその行にあるが、行頭のマクロ呼び出しの引数になっている |

`pasted` と `macro-arg` は、カーネルのソースを渡したとき（`run-compare.sh` の 4 番目の引数、`kex-defcheck compare --source`）にだけ判定し、ほかの種類より優先する。報告には、差の多いマクロの一覧も出る。スキャナのマクロの表に足す候補は、この一覧から選ぶ。

`defcheck/known-*.tsv` に、既知の差を「側、種類、kind、パス、名前、理由」の 6 列で書く。`*` は任意の文字列に一致する。どの行にも当たらない差分が「未分類」である。

`defcheck/baseline.tsv` に比較ごとの合格条件（`min_recall`、`min_precision`、`max_unclassified`、`max_violations`）を書く。条件を破ると `kex-defcheck compare` は 1 で終了し、CI が失敗する。

## CI

- DWARF と ctags の正解は、Linux のコミットと抽出に関わるファイルだけで決まる。そこで結果（定義の一覧と `.config`）を `actions/cache` に保存し、スキャナの変更時には比較だけを実行する。
- 4 つのアーキテクチャは別々のジョブで並列にビルドする。
- 週 1 回の実行は、7 日で消えるキャッシュを保つためのものである。
- スキャナの PR では、`crates/kex-scan` があれば `cargo run --release -p kex-scan -- defs <src>` の出力を両方の正解と照合する。

## 現状の数値（v6.12、clang 18）

スキャナを DWARF と照合した結果は次のとおり。条件が偽なのにコンパイルされていた定義は、どのアーキテクチャでも 0 件だった。

| アーキテクチャ | DWARF の定義 | 再現率 | 適合率 | 未分類の差 |
|---|---:|---:|---:|---:|
| x86_64 | 160,303 | 79.7% | 91.3% | 0 |
| arm64 | 212,761 | 80.9% | 93.1% | 1 |
| riscv64 | 109,675 | 81.3% | 89.1% | 0 |
| ppc64 | 147,835 | 71.9% | 91.0% | 0 |

ppc64 の再現率が低いのは、`ppc64le_defconfig` がトレースと BPF を広く有効にしていて、マクロが作る名前（`btf_trace_`、`__bpf_trace_`、`event_enter__` など）が多いためである。

x86_64 の種類別では、関数 96.3%、構造体 99.4%、変数 36.3%。差の大半は、トレースポイント、`__UNIQUE_ID`、`module_param` などのマクロが生成する変数である。

スキャナを ctags と照合すると、約 714 万件に対して再現率 99.8%、適合率 98.8% になる（マクロ 99.9%、関数 99.3%、列挙子 98.8%）。正解どうしの照合では、ctags は DWARF の 59〜78% を含む。

`baseline.tsv` にはこれらより少し低い下限と、違反 0 件を入れてある。CI の所要時間は、正解を作る初回が約 16 分（arm64 のビルドが最長）、キャッシュがあるときは約 4 分である。

## 残っていること

- マクロの定義をコンパイラと照合する（`-fdebug-macro` で出るマクロ情報を読む）。今は ctags との照合だけである。
- 未分類の差を 0 件にする。ソースの行からマクロ由来の差を判別した結果、未分類は DWARF で arm64 の 1 件だけ、ctags で約 2.1 万件まで減った。`baseline.tsv` の `max_unclassified` に今の件数を上限として入れてあり、減らすたびに下げる。
