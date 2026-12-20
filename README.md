# kex — Kernel source explorer

Linux のコードを検索し、定義・参照とパッチの議論を辿るブラウザ用モックです。
[要件定義](docs/requirements.md) と [設計](docs/design.md) に、今回試せる範囲と本番の目標を分けて記載しています。

## 起動

Rust stable（edition 2024）、`wasm32-unknown-unknown` ターゲット、Make、Node.js 22.18 以上を使います。
`rustup target add wasm32-unknown-unknown` でターゲットを追加し、`make serve` で起動します。
[ローカルのモック](http://127.0.0.1:8080/) を開いてください。
`make build` で作る `target/site/` は、`.wasm` を `application/wasm` で返す静的サーバーで配信できます。

テストには Chromium と `npm ci` で入る `playwright-core` を使います。ブラウザが `/usr/bin/chromium` 以外にある場合は環境変数 `CHROMIUM` に実行ファイルのパスを指定してください。`make check` で rustfmt、Clippy、Rust、Wasm、ブラウザの各検査を実行します。

## kex を試す手順

1. `/` を押して `schedule` と入力し、Enter で定義を開きます。`__schedule_loop` の呼び出しをクリックし、戻る操作で元の行へ戻れます。
2. 6775 行をクリックし、Shift を押しながら 6788 行をクリックします。**Copy link** でコピーした URL を同じサーバーで開くと、同じ版の同じ範囲が表示されます。
3. **Context** の **References** から `io_schedule()` へ移動できます。**Mailing list** の件名から lore のメール、著者と日付からコミットを開けます。
4. 左上で v6.6 を選び、`schedule` を検索すると、ループを関数に分ける前の実装を読めます。

表示するコードは、Linux v6.12 と v6.6 のそれぞれ 12 ファイルから抜粋しました。[出典と著作権表示](samples/NOTICE)・[GPL v2](LICENSE)。
