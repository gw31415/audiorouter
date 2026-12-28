# AudioNode / AudioMonitor 廃止と CLAP 移行計画

一括移行。比較元は macOS の AudioRouter 4894cd8、Koe 371f212、AppCapture efdf319、VirtualMix 1dfe0e8。実機では AudioRouter 0.8.0 と旧 HAL が稼働。0.9.0 で独立した VirtualMix への UID 引き継ぎも対象とする。

## 完成条件

- 外部 DSP を読み込む ABI は CLAP のみ。旧 dylib、公開ヘッダー、マニフェスト、ローダー、配布 CI の依存を削除。移行前のテスト成果物はリポジトリ外に保管。
- マイク → Koe.driver → 通話アプリと、マイク → AudioRouter Inline → Koe CLAP → ヘッドホンを維持。両者は並列。変換済み音声を再変換しない。Inline のために HAL を往復しない。
- AppCapture の Tap → リング → 内部読み出し → 専用 HAL、VirtualMix の HAL ミックスと署名済み Loopback を維持。DeviceService、DeviceOptions、KoeUI、ac01、既存 UID、設定、プリセットと Scene を維持。
- 一般 CLAP の探索、DAW 向け別配布、汎用 GUI、他 OS、DSP に由来するドライバー改修は別案件。AppCapture を外部ホストで直接使う要件が生じた場合のみ、内部読み出しに CLAP Source を被せる。権限のないホストには音声を返さない。

## 作業単位と依存順

### M0　基準測定と回帰試験を先に固定

- [ ] 配布版と同じ署名構成で現行セットを保存。OS、機器 UID、実際の周期、レート、ゲイン、プリセット、バージョン、入力波形、測定スクリプトを記録。実機設定の変更前後を比較して復元する。
- [ ] Koe monitor/tests/node.c と driver/tests/host.c の比較を ABI 非依存のテストに分離。合成入力、変更時刻、期待 PCM、遅延、リセット後の先頭有効位置を保存。旧版の動的ロードがなくても再生できる fixture を作る。
- [ ] AudioRouter scripts/test-live-loopback.py、inline_monitor.rs のテスト、Koe cli/measure の対象を確認し、足りない E2E 測定を追加。旧版同士の反復で測定のばらつきを決める。

### M1　Koe プラグインと AudioRouter ホストを別々に実装

- [x] CLAP ヘッダーの版、ライセンス、プラグイン ID、固定パラメーター ID、ポート、バンドル配置と署名条件を両リポジトリで固定。まずテスト用 unity gain プラグインでホストを検証。
- [ ] Koe monitor/provider.c の prepare / render / reset を内部関数へ抽出。Blood の dsp/processor.blood を driver と共用し、旧 ABI を呼ばずに Koe.clap を構築。旧 ABI のエクスポートと同梱を撤去。app/build.sh、署名、パッケージ検査を更新。
- [ ] モノラル Float32 48 kHz、インプレースと別入出力、可変長処理。内部 scratch 256 を超える入力は即時分割。Pitch / Formant は ±12、ac01 の float 2個をホストで検証し同一ブロック先頭の CLAP パラメーターイベントに変換。初回と再開時に両値を送る。途中イベントは該当位置で分割。無効値は無音化・リセット。latency は DSP から取得。
- [x] AudioRouter src/inline_loader.rs に署名・Team・bundle・ハッシュ・UID・形式・plugin ID 検証を追加。公式 Koe.app 内だけを対象にし、ロード前に検証。宣言またはファイルがあり検証失敗なら旧形式へ降格しない。
- [x] src/inline_monitor.rs の Render に CLAP 実装を追加。メインスレッドで init / activate / latency 取得、オーディオスレッドで start / process / reset / stop、停止確認後にメインで deactivate / destroy。既存 daemon のスレッド構成でこの順序を最初に実証。コールバック中の競合、解放、確保、ロック、ファイル操作、同期 IPC を禁止。
- [ ] 既存の session、warmup、ミュート、切断、再接続、limiter、各出力への分配を維持。process 失敗時は該当経路を停止して通知。地声の迂回を禁止。設定変更中も driver と Inline で同一値を確認。

### M2　AppCapture 内部の簡素化と VirtualMix 検証（M0 後に独立着手可能）

- [ ] AppCapture Source.h / Feed.h / Audio.m / Wire.h の ANApi と ANBlock を型付き内部関数と引数へ置換。既存の非 RT キュー、256 frames、hostTime、世代の読み出し前後の照合、期限更新、失効時の破棄・flush、部分読み出しと無音埋めを維持。新たな公開 ABI は作らない。
- [ ] Test.m / TestIPC.m / TestUI.m と署名試験で、選択変更中の読み出し、期限切れ、権限拒否、読者交代、スリープ復帰を試験。切替後の旧世代 PCM は 0 件。include/AudioNode.h と同期処理を削除。AudioRouter 側の制御 API 互換を新旧で確認。
- [ ] VirtualMix 0.1.1 は既存 UID 用に arv2 の bit 29 を使う。test.sh と実機で複数出力のミックス、異なる周期、アプリ終了後の録音、再起動後の UID と Direct / Loopback を確認。

### M3　A/B と一括配布

- AudioRouter 0.10.0 と Koe 0.6.0 は CLAP のみ。Inline は組で更新する。古い組み合わせでは独立した処理済み HAL 入力を使い、通話経路と単体利用は維持する。旧ライブラリによる互換期間は設けない。
- 比較試験の旧版ホスト、署名済みアプリ、入力、測定値はリポジトリ外で保存する。製品には比較用切り替えやテスト用パス指定を同梱しない。テストホストは署名・ハッシュ検証、CLAP の選択、周期、処理遅延を確認する。
- 旧 HAL の削除前に、実行中の旧サービスで `scripts/preserve-mix-uids.py` を実行する。実機にある UID とレジストリの UUID が一致する場合だけ、設定ファイルとは別の内部状態に記録する。旧 HAL が残る場合は同じ機器の再発行を拒否する。再インストール時は登録ファイルと UID 記録を一緒に復元する。
- 復旧時は保存済みの署名済みアプリと対応ドライバーを組で戻す。AppCapture は独立して戻せる。設定・プリセット・Scene は変換しない。新旧ドライバーから同じ UID を同時に公開しない。

### M4　撤去完了

- [x] src/audio_node.rs、src/audio_node/、旧 inline loader 分岐、旧マニフェスト、旧 SDK、署名・ビルド・テスト・文書・CI を整理。旧 protocol/SPEC.md のうち DeviceService 等から必要な契約は移設。テストを削る前に同等の回帰試験を確認。
- [ ] 全4リポジトリのソース・配布物・公開シンボル・動的依存を検査。旧名称は移行案内や互換性エラーのみ許容。クリーン環境で再ビルド、署名検証、下記の試験を再実施。

## 検証基準

| 対象 | 試験と合格条件 |
|---|---|
| DSP | 48 kHz、88 frames、追加キュー 0 frames。同じビルド条件で 1/14/15/16/32/64/128/255/256/257/480 frames、連続変更、リセットと異常値を試験。正常時の PCM は旧版とビット一致 |
| CPU | 32/64/128/256 各 10 万ブロック、交互に 5 回測定。実ホストのイベント変換込みで p50/p95/p99/最大を記録。p99 の各回中央値は旧版比 +5% 以内、通常負荷で締切超過 0 を目標 |
| 実機 | 同一機器で対応する周期ごとに旧新各 5 回、各 100 パルス以上。物理ループバックの相互相関でモニター往復、仮想入力録音は別計測。p50/p95 と初音を比較。許容増分は旧版反復誤差以内かつ 0.2 ms 以下を提案。測定精度不足なら判定保留。タイムスタンプ推定と実測を区別 |
| 安定性 | 通常負荷で 1 時間、負荷併用で 30 分。通常時の欠落・過小供給・意図しない無音は 0、負荷時は旧版より悪化なし。切断復帰、設定連打、スリープ、終了競合でクラッシュや旧音声の漏れなし |
| Koe 単体 | Router 不在でアプリ、CLI、driver を個別確認。仮想マイク録音、Pitch/Formant 保存と復元、利用中の Router 起動・引継ぎ、Router 終了時の既存挙動 |
| AppCapture 単体 | Router 不在で作成、選択、録音、元の再生、対象外アプリの除外、権限失効時の停止 |
| VirtualMix 単体 | Router 不在で仮想機器を作成。管理アプリ終了後も複数アプリから再生・録音可能 |
| 統合 | 通話プリセット、Scene、KoeUI、一時変更の取消、AppCapture と VirtualMix 同時使用、Dashboard 終了、署名不正・欠損時の拒否を確認 |

比較はすべての反復を対象とする。物理ループがない場合は実機タイムスタンプの推定値と処理時間を分けて記録する。未測定項目は合格扱いしない。

参照　[CLAP lifecycle](https://github.com/free-audio/clap/blob/main/include/clap/plugin.h) · [params](https://github.com/free-audio/clap/blob/main/include/clap/ext/params.h) · [latency](https://github.com/free-audio/clap/blob/main/include/clap/ext/latency.h)
