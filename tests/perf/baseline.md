判定: 不合格（20 周 × 5 シンボル、コミット ebe3cb9、2026-12-24T22:18:35.671Z）

環境: Chromium 159.0.8154.112、論理 CPU 4、RAM 15.7 GiB、20 Mbps、往復 40 ms、1440×900、target/pages（gzip あり、Range あり）

| 条件 | 目標 (p95) | p95 | 中央値 | 最大 | 成功 | 失敗 |
|---|---:|---:|---:|---:|---:|---:|
| 初回の表示（空キャッシュ） | 1000 ms | 599.2 ms | 496.1 ms | 614.0 ms | 100/100 | 0 |
| 定義への移動（キャッシュ済み） | 50 ms | 65.5 ms | 47.5 ms | 75.4 ms | 100/100 | 0 |
| 検索候補の描画 | 50 ms | 31.7 ms | 20.1 ms | 241.9 ms | 100/100 | 0 |
| 検索候補の描画（索引を未取得） | 250 ms | 261.9 ms | 243.1 ms | 275.1 ms | 100/100 | 0 |

初回の転送量: 204.5 KiB〜304.8 KiB（目標 500.0 KiB 以下）

最大だった schedule の内訳:

| ファイル | 転送量 |
|---|---:|
| index.html | 2.6 KiB |
| scene.svg | 1.2 KiB |
| style.css | 3.9 KiB |
| app.js | 7.5 KiB |
| data/releases | 0.6 KiB |
| kex.wasm | 101.7 KiB |
| data/pack/352 | 75.8 KiB |
| data/pack/351 | 0.7 KiB |
| v6.12/lines.z | 0.3 KiB |
| v6.12/history.z | 0.4 KiB |
| data/pack/226 | 77.8 KiB |
| v6.12/history/0.bin | 1.3 KiB |
| v6.12/lines/0.bin | 30.9 KiB |

移動中の転送量: 最大 0.0 KiB。検索中の転送量: 最大 371.5 KiB、索引を未取得の条件で最大 371.5 KiB

条件との差:

- RAM が 15.7 GiB（条件は 8 GiB）

不合格の項目: move.p95, coldSearch.p95
