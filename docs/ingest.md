# 版の取り込み

`kex-ingest` は、載せる系列を kernel.org の情報から決め、まだ公開していないコミットだけを取得して `kex-build` に渡し、配信先へ送るファイルの一覧を作ります。[GitHub Actions](../.github/workflows/ingest.yml) が 1 日 1 回これを実行します。データの形式は [format.md](format.md) を参照してください。

## 対象の系列

[kernel.org の releases.json](https://www.kernel.org/releases.json) を読み、次の系列を選びます。

- `master`。`torvalds/linux.git` の `refs/heads/master` が指すコミット。
- `moniker` が `longterm` で `iseol` が `false` の各リリース。`6.12.123` は系列 `6.12` のタグ `refs/tags/v6.12.123` として `stable/linux.git` から取得します。

`--with-stable` を付けると、`moniker` が `stable` の系列（longterm ではない最新の安定版）も加えます。EOL になった系列は更新を止めますが、公開済みのコミットは残ります。保守中の longterm が 1 つも読み取れない場合は、何も変更せずに失敗します。

## 元のリリースと履歴の索引

`--history-build` を付けると、各コミットに[履歴の索引](history-index.md)を作ります。索引は元のリリースにないコミットだけを持つため、元のリリースも公開します（`--with-bases` だけを付けた場合は公開だけを行います）。

- 系列 `6.12` には `v6.12`、`master` には最新の mainline リリース（`latest_stable` の系列、たとえば `v7.4`）を、タグ名をそのまま系列名にして加えます。
- 最も古い元のリリースだけが全履歴の索引を持ちます。それより新しい元のリリースは 1 つ前の元のリリースへの差分、`6.12.123` は `v6.12` への差分、`master` は最新のリリースへの差分です。読む側は base を順にたどります。
- 履歴は `--history-git` のリポジトリに `git fetch --filter=blob:none` で取得します。コミットとツリーだけで約 1.8 GB あり、ワークフローは Actions のキャッシュに保存します。git.kernel.org はこの指定を無視して全ファイルを送るため、ワークフローは `--history-mainline` と `--history-stable` で GitHub 上のミラー（`torvalds/linux`、`gregkh/linux`）から取得します。コミット ID は kernel.org で解決したものを使い、ミラーにそのコミットがなければ失敗します。
- `--kex-build-arg` は、`master` と stable の系列を作る `kex-build` に引数を足します。ワークフローは `--text` を渡し、[全文検索の索引](text-index.md)を作ります。元のリリースは各系列の最新ではないため、この引数を付けずに先に別の呼び出しで作ります。stable は元のリリースと違いが大きく（6.12.123 と v6.12 で 23%）、元のリリースの索引を基準にできません。
- stable の系列には `--upstream` として `master` のコミットを渡します。
- 公開済みで索引のないコミットは `plan` が `unindexed` と表示し、次の `update` が索引だけを作ります。途中で失敗した実行はこれで回復します。

## 行の索引

`--lines-build` を付けると、[行の索引](line-index.md)を作ります。`git blame` はファイルの内容を読むので、`--lines-git` には blob を含む全履歴（約 5.3 GB）を `--mainline` と `--stable` のリポジトリから取得します。ワークフローはこれを週ごとのキーで Actions のキャッシュに保存します。

- 索引を持つのは、`master`、各 stable の最新、stable の系列がある元のリリース（`v6.12` など）です。`master` の索引は全体を持つので、その下の最新の mainline リリースには作りません。
- stable の最新は、元のリリースへの差分（`--base`）で作ります。元のリリースの索引は、stable の索引が続きとして読む間だけ残る（[retention.md](retention.md)）ので、元のリリースとその stable は同じ実行で作ります。元のリリースの索引は 1 回作れば、stable が進んでも作り直しません。
- `master` は、索引を持つ公開済みのコミットのうち、祖先で最も近いもの（ふつうは前回の `master`）から `--previous` で作ります。変わったファイルだけを計算し直すので、1 日分は 1 分ほどです。前回の `master` の索引は、その後の手順 4 で落ちます。
`--mail-build` を付けると、[メールの索引](mail-index.md)を `master` の最新のコミットの行に付けます。`--mail-work <ディレクトリ>` も付けたときだけ、lore.kernel.org から `--mail-list` のリスト（既定は `lkml`）の新しいメールを取得します。読み取った結果は `build/mail/` に残り、次の実行は最後のエポックだけを取得します。メールが増えていなければ索引を書き直さず、既にある索引を新しいコミットに付け直すだけです。ワークフローは `lkml` を含む 14 リストを渡します。新しい索引は索引全体の大きさ（v5.4 以降の 14 リストで 238 MB）になるので、ワークフローは日曜と、手動で `fetch_mail` を選んだときだけ取得します。

- 何もないところから作る索引は 4 CPU で 1 個に約 70 分かかります。`--lines-limit <n>` は、1 回の実行でそれを作る数の上限です。残りは `plan` が `unindexed` と表示し、次の実行が作ります。上限に達しても、できた分は送るファイルに入ります。数えるのは元のリリースと、前の `master` に索引がないときの `master` で、`master` を先に作ります。ワークフローは 1 を渡すので、longterm が 4 系列あれば最初の 5 回の実行で揃います。
- 取得の後、索引を作るコミットに `refs/kex/<系列>` を付け、`git commit-graph write --reachable --changed-paths` を実行します。これがないと `git blame` が数倍遅くなります。

## 1 回の実行

```sh
curl -fsS -o releases.json https://www.kernel.org/releases.json
kex-ingest update --releases releases.json --git target/linux.git --out target/data \
  --kex-build target/release/kex-build --upload-list upload.txt \
  --history-build target/release/kex-history-build --history-git target/linux-history.git
```

1. 各系列の参照を `git ls-remote` でコミット ID に解決し、`target/data/releases` にあるコミットと比べます。`kex-ingest plan` はここまでを行い、系列ごとに `new` か `published` を表示します。
2. `new` のコミットだけを `git fetch --depth=1` で取得します。`master` は解決と取得の間に進むことがあるため、取得できたコミットを公開します。
3. `kex-build` を 1 回呼びます。`kex-build` は既存のチャンクを書き換えず、新しい blob、変更のあったディレクトリの一覧、ディレクトリ表を新しいチャンクに書きます。自分の記録（`build/blobs`、`build/tables`）も、増えた行だけを `.new` のファイルに書きます。1 回の更新で増える量は [retention.md](retention.md) の「1 回の更新で増える量」にあります。続けて、索引のない各コミットに `kex-history-build` を、行の索引のないコミットに `kex-lines-build` を呼びます。
4. 各系列の最新ではなくなったコミットの索引を落とします（[retention.md](retention.md)）。`releases` からその索引のタグを除き、どの最新のコミットからも辿れない索引のチャンクを消します。ソース本文、一覧、ディレクトリ表は消しません。元のリリース（`v6.12` など）は、ほかの系列の履歴の索引が続きとして読む索引だけを残します。`--keep-indexes <n>` で系列ごとに索引を残すコミットの数を変えられ（既定は 1）、0 にすると何も消しません。
5. データのディレクトリを公開済みファイルの一覧 `ingest/files` と比べ、送るファイルを `upload.txt` に、消すファイルを `--delete-list` のファイルに書きます。送る順序は新しいチャンク、`build/` の下のファイル、`ingest/files`、`releases` で、`releases` を最後に送れば、読む側が途中の状態を見ません。消すのは送り終えた後です。

新しいコミットがなければ、送るファイルも消すファイルも 0 件です。

## 公開済みファイルの一覧

`ingest/files` は、配信先にある全ファイルの Git blob ID、バイト数、パスを 1 行ずつ持ちます。ID の計算には `git hash-object` を使います。

```text
kex-files 1
<40 桁の ID> <バイト数> <パス>
```

次のいずれかに当たると、`update` は一覧を書き換えずに失敗します。

- `releases`、`_headers`、`build/` の下のファイル以外の公開済みファイルの内容が変わった。
- 1 ファイルが 25 MiB を超えた。
- ファイル数が一覧自身を含めて 20,000 を超えた。

後の 2 つは Cloudflare Pages の無料プランの上限です。

## 前回の状態の復元

`kex-build` が前回の実行から必要とするのは `releases` と、`build/` の下にある記録（`build/blobs`、`build/tables`、`build/index` など）だけで、チャンクは要りません。索引を落とす手順は、`releases` のタグが指す表（定義の索引の表、参照の索引の表、履歴の索引のルートなど）を読むので、その表を含むチャンクだけが要ります（Linux の 2 系列で 24 個、24 MB）。

ワークフローは配信先から `ingest/files` を取得し、`kex-ingest missing` が挙げるファイルを取得します。これを 2 回行います。表を含むチャンクは `releases` を読んで初めて決まるので、`missing` は 1 回目に `releases` と `build/` の下のファイルを、2 回目にそのチャンクを挙げます。その後 `kex-ingest verify` で一覧と照合します。`--all` を付けると全ファイルが対象になり、配信先の内容を別の環境に復元して検査できます。 `_headers` は Cloudflare Pages が設定として読み、ファイルとしては配信しない（404 を返す）ため、`missing` と `verify` の対象から外し、実行のたびにリポジトリの `deploy/data/_headers` から置きます。

## 配信先への送信

配信先は Cloudflare Pages です。ワークフローは、定期実行のときと、手動実行で `publish` を選んだときに送信します。それ以外の手動実行は、送るファイルの数とバイト数を実行結果の Summary に表示するだけです。

| 種類 | 名前 | 内容 |
| --- | --- | --- |
| シークレット | `CLOUDFLARE_API_TOKEN` | 権限が Account の Cloudflare Pages の Edit だけの API トークン。対象のアカウントは 1 つに限る |
| シークレット | `CLOUDFLARE_ACCOUNT_ID` | Cloudflare のアカウント ID |
| 変数 | `KEX_PAGES_PROJECT` | Pages のプロジェクトの名前。空なら `kex-data` |
| 変数 | `KEX_DATA_URL` | 公開中のデータの URL（`https://<ホスト>/`）。空の間は定期実行が止まる |
| 変数 | `KEX_PAGE_DATA_URL` | 画面が読むデータの URL（`https://<ホスト>/`）。空の間、画面は自分の隣の `data/` を読む |

画面（GitHub Pages）は、公開ジョブが v6.12 から作った `data/` を読みます。取り込んだデータを画面に出すには、送信が済んだ後で `KEX_PAGE_DATA_URL` に同じ URL を設定し、公開ジョブ（Publish kex）を実行します。公開ジョブは `index.html` の `<html>` に `data-site` を書き込み、画面は `releases` と `pack/<n>` をその URL から取得します。変数を空に戻して公開ジョブを実行すると、元に戻ります。

送信は [`deploy/wrangler/publish.sh`](../deploy/wrangler/publish.sh) が行います。

1. Cloudflare の API でプロジェクトを読み、なければ `wrangler pages project create` で作ります（production ブランチは `main`）。
2. `kex-ingest verify --all` で、`ingest/files` の全ファイルが手元にあることを照合します。Pages のデプロイはサイト全体を置き換えるため、手元にないファイルは配信先から消えます。このため、送信する実行は最初に配信先の全ファイルを取得します。
3. `wrangler pages deploy` でディレクトリ全体をデプロイします。wrangler は内容が同じファイルを送り直しません。サイトは一度に切り替わるので、読む側は古いサイトか新しいサイトのどちらかを見ます。消すファイルは `update` が手元から消しているので、新しいサイトには含まれません。
4. 配信先の `ingest/files` が手元と一致するまで待ち、実際の URL を Summary に表示します。プロジェクト名が `pages.dev` で使われていると、ホスト名に文字が足されます。`KEX_DATA_URL` がプロジェクトのカスタムドメインなら、そのドメインでも一致するまで待ちます。次の実行がそこから復元するためです。

トークンの権限は、[Cloudflare の手順](https://developers.cloudflare.com/pages/how-to/use-direct-upload-with-continuous-integration/)が wrangler での送信に指定する Account、Cloudflare Pages、Edit の 1 つだけです。ファイルの送信にこれより弱い権限はありません。

最初の送信は、2 つのシークレットを登録し、`KEX_DATA_URL` を空にしたまま、手動で `publish` を選んで実行します。終わったら Summary に出た URL を `KEX_DATA_URL` に設定します。以後は定期実行がその URL から前回の状態を復元して更新します。

`KEX_DATA_URL` が空で、プロジェクトに既にデプロイがある場合、送信は失敗します。空の状態から作ったデータで公開中のサイトを置き換えないためです。置き換える場合は `replace_site` も選びます。Pages は以前のデプロイを保持するので、ダッシュボードから前のデプロイに戻せます。

wrangler は `deploy/wrangler/package-lock.json` で版を固定し、`npm ci --ignore-scripts` で入れます。`deploy/data/_headers` は Cloudflare Pages 用の設定で、別オリジンからの取得と `Range` を許可し、チャンクを長期間キャッシュさせます。

## 独自ドメイン

画面とデータは、それぞれ独自ドメインで配信できます。リポジトリの中にホスト名は書かれていません。画面は相対パスだけを使い、データの場所は `KEX_PAGE_DATA_URL` で決まります。`deploy/data/_headers` はどのオリジンからの取得も許可します。

| 対象 | 設定する場所 | DNS |
| --- | --- | --- |
| データ | Cloudflare の Pages プロジェクトの Custom domains | `CNAME` で `<プロジェクト>.pages.dev` へ |
| 画面 | GitHub のリポジトリの Settings、Pages、Custom domain | `CNAME` で `<所有者>.github.io` へ |

データを先に切り替えます。`pages.dev` のホストはカスタムドメインを足した後も同じ内容を配信するので、画面がどちらを読んでいても動きます。

1. Pages プロジェクトにカスタムドメインを足し、有効になるのを待ちます。
2. `KEX_DATA_URL` と `KEX_PAGE_DATA_URL` を新しい URL にし、公開ジョブ（Publish kex）を実行します。
3. 画面のホスト名の `CNAME` を作り、GitHub Pages の Custom domain に設定します。証明書が発行されたら Enforce HTTPS を選びます。Actions から公開する構成では、`CNAME` ファイルは要りません。
4. [`deploy/check-hosts.sh`](../deploy/check-hosts.sh) で確かめます。

```sh
deploy/check-hosts.sh https://kex.hikalium.dev/ https://kex-data.hikalium.dev/ https://hikalium.github.io/kex/
```

このスクリプトは、データのホストが別オリジンからの取得に応じること、チャンクを圧縮せずに送ること、画面がそのデータを読む設定で公開されていること、`kex.wasm` の種類、以前の URL からの転送を確かめます。 Cloudflare Pages は `Range` を無視してチャンク全体を返します。画面はその場合チャンクから切り出すので、スクリプトはこれを `note` として表示し、失敗にはしません。

GitHub Pages は、カスタムドメインを設定すると以前の `https://<所有者>.github.io/<リポジトリ>/` を新しいホストへ転送します。`#` 以降はブラウザーが引き継ぐので、以前の URL のリンクはそのまま使えます。ブックマークはブラウザーがオリジンごとに保存するので、新しいホストには引き継がれません。

## 画面を Cloudflare Pages から配信する

公開ジョブ（Publish kex）は、変数に応じて画面を Cloudflare Pages にも送ります。データと同じシークレットを使います。

| 変数 | 内容 |
| --- | --- |
| `KEX_UI_PAGES_PROJECT` | 画面を送る Pages のプロジェクトの名前。空の間は送らない |
| `KEX_PAGE_URL` | 画面の URL（`https://<ホスト>/`）。設定すると、GitHub Pages には画面の代わりにこの URL へ移動するページを公開する |

送信は [`deploy/wrangler/publish-page.sh`](../deploy/wrangler/publish-page.sh) が行います。プロジェクトがなければ作り、`target/pages` 全体をデプロイし、`pages.dev` のホストが新しい `app.js` を返すまで待ちます。Pages は `404.html` のないサイトを単一ページのアプリケーションとみなし、存在しないパスに `index.html` を 200 で返します。画面は索引のないリリースを 404 で見分けるので、このスクリプトは `404.html` を足します。

`KEX_PAGE_URL` を設定した後の GitHub Pages には、[`deploy/moved.sh`](../deploy/moved.sh) が作る `index.html` と `404.html` だけが載ります。どちらもスクリプトで新しい URL へ移動し、`#` 以降を引き継ぎます。GitHub Pages からカスタムドメインを外すと `https://<所有者>.github.io/<リポジトリ>/` はこのページを返すので、以前のリンクは引き続き使えます。

Cloudflare の Web Analytics は、Pages のプロジェクトの Metrics で有効にします。Cloudflare が次のデプロイから HTML に計測用のスクリプトを足します。
