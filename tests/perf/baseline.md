判定: 合格（20 周 × 5 シンボル、コミット 30ba8e4 の次のコミット、2026-12-25T05:08:07.072Z）

環境: Chromium 159.0.8154.112、論理 CPU 4、RAM 15.7 GiB、20 Mbps、往復 40 ms、1440×900、target/pages（gzip あり、Range あり）

| 条件 | 目標 (p95) | p95 | 中央値 | 最大 | 成功 | 失敗 |
|---|---:|---:|---:|---:|---:|---:|
| 初回の表示（空キャッシュ） | 1000 ms | 635.4 ms | 519.4 ms | 666.4 ms | 100/100 | 0 |
| 定義への移動（キャッシュ済み） | 50 ms | 48.9 ms | 35.2 ms | 55.8 ms | 100/100 | 0 |
| 検索候補の描画 | 50 ms | 38.2 ms | 21.3 ms | 240.0 ms | 100/100 | 0 |
| 検索候補の描画（索引を未取得） | 250 ms | 244.2 ms | 227.5 ms | 253.4 ms | 100/100 | 0 |

初回の転送量: 390.4 KiB〜490.0 KiB（目標 500.0 KiB 以下）

最大だった schedule の内訳:

| ファイル | 転送量 |
|---|---:|
| index.html | 2.7 KiB |
| scene.svg | 1.2 KiB |
| style.css | 4.4 KiB |
| app.js | 11.6 KiB |
| data/releases | 0.7 KiB |
| kex.wasm | 185.8 KiB |
| data/pack/354 | 72.2 KiB |
| data/pack/352 | 0.7 KiB |
| data/pack/353 | 3.6 KiB |
| data/pack/355 | 1.1 KiB |
| v6.12/lines.z | 0.3 KiB |
| data/pack/226 | 77.8 KiB |
| v6.12/lines/0.bin | 30.9 KiB |
| data/pack/315 | 97.1 KiB |

移動中の転送量: 最大 0.0 KiB。検索中の転送量: 最大 378.8 KiB、索引を未取得の条件で最大 415.2 KiB

条件との差:

- RAM が 15.7 GiB（条件は 8 GiB）
