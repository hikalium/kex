# kex — Kernel source explorer

Linux のコードを検索し、定義・参照とパッチの議論を辿るブラウザ用モックです。
[要件定義](docs/requirements.md) と [設計](docs/design.md) に、今回試せる範囲と本番の目標を分けて記載しています。

## 起動

Rust（edition 2024）、`wasm32-unknown-unknown` ターゲット、Git、GNU Make 4.3 以上、Node.js 22.18 以上を使います。
Rust のバージョンは `rust-toolchain.toml` で固定してあり、rustup が clippy、rustfmt、Wasm のターゲットと一緒に入れます。公開ジョブも同じファイルを読むので、手元の `make check` と同じコンパイラと lint で検査されます。バージョンを上げるときは、このファイルだけを変えるコミットにします。
`make serve` で起動します。
[ローカルのモック](http://127.0.0.1:8080/) を開いてください。
初回は GitHub から Linux v6.12 を取得して配信用のデータを生成します。`make build` で作る `target/site/` を別のサーバーで配信する場合、`.wasm` の MIME 型を `application/wasm` に設定してください。ブラウザは `data/pack/<n>` に `Range` ヘッダーで必要なバイトだけを要求します。サーバーが HTTP 206 を返せばその範囲だけを、`Range` を無視して HTTP 200 を返せばチャンク全体を受け取って必要な部分を切り出します。サーバーが `data/pack/<n>` を gzip などで圧縮して送ると、要求した範囲と違うバイトが届きます。

テストには Chromium と `npm ci` で入る `playwright-core` を使います。ブラウザが `/usr/bin/chromium` 以外にある場合は環境変数 `CHROMIUM` に実行ファイルのパスを指定してください。`make check` で rustfmt、Clippy、Rust、Wasm、ブラウザの各検査を実行します。

## GitHub Pages での公開

[GitHub Actions](.github/workflows/pages.yml) は `main` または `mock/kernel-explorer` への push で `make check` を実行し、全検査に合格すると `target/pages/` の内容だけを公開します。初回はリポジトリの **Settings → Pages → Build and deployment → Source** で **GitHub Actions** を選びます。`mock/kernel-explorer` から公開する場合、**Settings → Environments → github-pages** で許可されているブランチを確認し、`main` だけなら `mock/kernel-explorer` を追加してください。

`make pages` で同じ静的サイトを作れます。公開するのはアプリ本体と、`target/site/data/` の `releases`、`pack/<n>` です。ブラウザは初回に版の一覧、ディレクトリ表、開くファイルまでの各ディレクトリの一覧、本文だけを取得します。全パスを検索するための索引は、最初の検索のときに取得します。

## Linux v6.12 のデータを再生成する

```sh
rm -rf target/site/data && make build
```

`target/linux.git` にコミット `adc218676eef25575469234709c2d87185ca223a` があれば再利用し、なければ履歴なしで取得します。`kex-build` は作業ツリーを展開せず、Git に記録された全 86,680 パスを読み、`target/site/data/` に版の一覧（`releases`）とチャンクに分けた本文（`pack/<n>`）を書きます。形式は [docs/format.md](docs/format.md) にあります。生成物と Git のキャッシュは `target/` に置き、コミットには含めません。

`make check` では配信用のデータ（`target/site/data/`）の全ファイルの圧縮を解き、Git のパスと blob ID が一致すること、各ファイルの最終行を指す URL を Wasm が受け付け、本文を読み込めること、ディレクトリの一覧とパス検索用の索引が Git と同じパスを持つことを確認します。

## コマンドラインから読む

`kex` コマンドは、`target/site/data/` に生成した配信用のデータを、UI を介さずに読みます。`make build` の後に次のように実行します。

```sh
cargo build --release -p kex-cli
target/release/kex revs
target/release/kex ls v6.12:kernel/sched
target/release/kex cat v6.12:kernel/sched/core.c:L6775-L6788 -C 3
target/release/kex cat 'http://127.0.0.1:8080/#/linux/adc218676eef25575469234709c2d87185ca223a/kernel/sched/core.c:L6775'
target/release/kex --json stat adc218676eef:Makefile
target/release/kex verify
```

版にはリリース名、40 桁のコミット ID、7 桁以上の一意な接頭辞を指定できます。行を指定しない `cat` は Git が保存しているバイト列をそのまま出力し、行を指定すると選択した行を `行番号:`、前後の行を `行番号-` で始めて出力します。`--json` は 1 行に 1 件の JSON を出力します。データの場所は `--data` か環境変数 `KEX_DATA` で、ディレクトリか、`https://` または `http://` の URL を指定します。HTTPS のサーバー証明書は Mozilla のルート証明書で検証し、環境変数 `SSL_CERT_FILE` に PEM ファイルを指定するとそのファイルの証明書で検証します。手元のサーバーも同じように指定できます（例: `make serve` のあと `kex --data http://127.0.0.1:8080/data revs`）。終了コードは、結果ありが 0、該当なしが 1、引数の誤りが 2、データの取得失敗または破損が 3 です。

[履歴の索引](docs/history-index.md) から、ファイルを変更したコミットとメール、コミット同士の関係、メールからコミットへの逆引きを読めます。`make build` はサンプルの数件を収録し、`make history` は v6.12 までの全履歴に置き換えます。`make lines` で [行の索引](docs/line-index.md) を作ると、`kex log <版>:<パス>:L<行>` で行を最後に変更したコミットとそのメールを読めます。

```sh
target/release/kex log v6.12:kernel/sched/core.c
target/release/kex commit de1474b46d88
target/release/kex mail https://lore.kernel.org/r/20230908162254.999499-4-bigeasy@linutronix.de
```

`kex refs` は、ファイルを担当するメーリングリスト、メンテナ、レビュアー、ツリーを `MAINTAINERS` から引きます。各行の最後は、根拠になった `MAINTAINERS` の行番号です。

```sh
target/release/kex refs v6.12:kernel/sched/core.c
target/release/kex --json refs --kind maintained-by v6.12:kernel/sched/core.c
```

判定の規則はカーネルの `scripts/get_maintainer.pl` と同じで、`crates/kex-maintainers` にあります。事前に作る索引はなく、同じ版の `MAINTAINERS` の本文とディレクトリの一覧から計算します。`make maintainers` は Linux v6.12 の全ファイルについて `get_maintainer.pl` の結果と照合します。4 コアで約 50 分かかるため、`make check` には含めていません。詳細は [crates/kex-maintainers/README.md](crates/kex-maintainers/README.md) にあります。

形式の読み取りは `crates/kex-format`、問い合わせと書き込みは `crates/kex-data`、コマンドは `crates/kex-cli`、生成は `crates/kex-build` にあります。データの形式は [docs/format.md](docs/format.md) に書いています。版の一覧と、固定長のチャンクに分けた 1 本の pack で構成し、同じ内容のファイルは版の間で共有します。ブラウザも同じデータを読みます。

別のコミットを同じデータに追加するには、次のように実行します。既存のチャンクは書き換えず、新しいファイルだけを追記します。

```sh
cargo run --release -p kex-build -- --git target/linux.git --out target/site/data v6.12=<コミット>
```

`crates/kex-ingest` は、Linus の master と保守中の各 longterm 系列の最新を kernel.org の情報から選び、未公開のコミットだけを取得して `kex-build` に渡し、配信先へ送るファイルの一覧を作ります。手順と [GitHub Actions](.github/workflows/ingest.yml) の動作は [docs/ingest.md](docs/ingest.md) に書いています。

## kex を試す手順

1. `/` を押して `schedule` と入力し、Enter で定義を開きます。`__schedule_loop` の呼び出しをクリックし、戻る操作で元の行へ戻れます。
2. 6775 行をクリックし、Shift を押しながら 6788 行をクリックします。**Copy link** でコピーした URL を同じサーバーで開くと、同じ版の同じ範囲が表示されます。
3. **Context** の **References** から `io_schedule()` へ移動できます。**Mailing list** の件名から lore のメール、著者と日付からコミットを開けます。
4. 左上で v6.6 を選び、`schedule` を検索すると、ループを関数に分ける前の実装を読めます。
5. v6.12 で `arch/x86/kernel/head_64.S` を検索して開き、上部の行番号欄に `110` と入力して Enter を押します。大きなファイルでは、前後のページへのリンクでも移動できます。

v6.12 は全ファイル、v6.6 は 12 ファイルの抜粋を閲覧できます。パス検索は全収録ファイル、本文検索は開いているファイルと抜粋、定義・参照はサンプルが対象です。メールの関連付けは [履歴の索引](docs/history-index.md) から描画し、既定ではサンプルの数件のコミットを収録します。[出典と著作権表示](samples/NOTICE)・[GPL v2](LICENSE)。
