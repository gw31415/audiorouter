# AudioRouter 0.12 で複合処理を使う

## 表示だけまとめる

配線図で機器を Shift クリックして、2 台以上選んだら「まとめる」を押す。グループを開けば内部を編集できる。「グループ解除」で元の表示に戻る。レイアウト以外は変更せず、既存の機器、音量、接続、公開状態を維持する。

## Mac のライブラリで編集する

1. 配線図を右クリックして「複合デバイスのライブラリ…」を選ぶ。接続設定の「FX ライブラリ…」から開くと、その接続を選択した状態で始められる。
2. 新規作成または複製して、Gain や Koe を末尾に追加する。ゲイン、Pitch、Formant を調整できる。分岐、Mix、入れ子の構造は同じウインドウの TOML で編集する。プレビューで定義と遅延を確認する。
3. 保存時は新しい改訂番号を使う。設定の再読み込み後、一覧を更新して保存した版を選ぶ。使用中の版と既存の配線は新しい版へ自動移行しない。
4. 接続と挿入位置を選ぶ。入力 FX は選んだ経路のゲイン・チャンネル割り当て前にかかる。同じ入力に同じインスタンスを指定すると処理結果を共有する。出力 FX は同じ出力の**全経路**を足し合わせた後、最終リミッターの前にチャンネルごとにかかる。入力と出力には別々のインスタンス名を使う。
5. ライブ編集を残すにはシーンを保存する。定義の保存だけでは挿入位置や個別の値は保存されない。出力への最後の接続を外す前に出力 FX を解除する。

登録済み VirtualMix への公開は、出力 FX のない接続の入力 FX を共有する。出力 FX を含めて渡すには VirtualMix 自体を合流先にしてそこに出力 FX を挿入する。送信解除は選択した仮想機器への全送信を外す。登録自体は残る。

## Luau で処理を再利用する

1. `audiorouter config paths --json` の root を確認する。[voice.toml](voice.toml) を root 配下の `composites/voice-1.toml` として保存する。ファイル名は定義 ID と正の改訂番号で決まる。
2. `audiorouter composite plan composites/voice-1.toml --json` で展開結果と digest を確認する。ファイルのバイト列全体が対象になる。機器の作成やプラグインのロードは行わない。
3. 署名済み CLI で `audiorouter composite verify composites/voice-1.toml --json` を実行すると、実際の処理を 15 フレーム単位で試せる。合成信号だけを使い、音声ストリームは開かない。Koe ノードには対応する署名済み Koe.app とドライバーが必要。
4. Luau プリセットの build 内で、下の digest と機器名を実際の値に置き換える。既存の経路をそのまま残して並列に追加すると、原音も同時に流れるので注意する。

~~~lua
local g = ctx:graph({sample_rate=48000, buffer="auto"})
local voice = g:composite("talk", {
  id="voice", revision=1, digest="sha256:..."
}, {pitch=3})
g:route("monitor", "mic", "phones", {
  channels={{1,1},{1,2}}, composite=voice
})
return g
~~~

`audiorouter config check --json` と `audiorouter config plan --json` で確認してから適用する。別の出力にも同じ入力と voice を渡せば処理結果を共有する。別個の処理には別のインスタンス名を付ける。Pitch をプリセットの数値パラメーター amount に連動させる場合は `pitch=g:bind("amount")` を使う。変更時は改訂番号とファイル名を更新し、参照側の digest も更新する。旧版に戻すときは旧プリセットと定義の組を戻す。

対応範囲は 48 kHz、入力機器の先頭チャンネルからのモノラル処理。Gain、同一入力からの分岐と Mix、入れ子、Koe の Pitch と Formant に対応。再合流する枝は遅延をそろえる。Koe は 1 個につき 88 フレーム、複合処理全体で最大 4 個。認証対象は Koe 0.6.0 と 0.7.0 の指定バイナリ。接続設定の FX 欄で処理と遅延を確認できる。任意の外部 CLAP のロードには未対応。

出力 FX を追加する場合は上の例の return の前に次を入れる。ゲインのマクロは unit を dB、対象を Gain ノードの param 1 にする。

~~~lua
local post = g:composite("master", {
  id="voice", revision=1, digest="sha256:..."
}, {pitch=0})
g:output_fx("phones", post)
~~~

静的な出力 FX プリセットには version = 2 が必要。v2 シーンがあると旧デーモンはカタログを読み込めない。ダウングレード前には設定一式をバックアップし、旧版で使えるシーンとプリセットの組に戻す。

## 他アプリに渡す

定義を保存しても macOS の機器は増えない。公開が必要な場合だけ VirtualMix の機器を作り、上の出力先に `g:virtual("登録ID")` を指定する。既存の登録を再利用できる。送信だけをやめるには `audiorouter rpc virtual.disconnect --input - --json` に id と uid を含む JSON オブジェクトを渡す。登録は残る。プリセットを再適用すれば、その中の送信経路は再び有効になる。機器そのものを削除する操作は別に行う。

## DAW 用の任意インストール

~~~sh
brew install --cask gw31415/tap/koe-clap
brew install --cask gw31415/tap/virtualmix-clap
brew install --cask gw31415/tap/appcapture-clap
~~~

Koe は 48 kHz モノラルの独立エフェクト。VirtualMix は専用ドライバー、AppCapture は専用ドライバーと取得許可のある所有者が必要。両ブリッジとも 48 kHz ステレオ、1〜2048 フレーム、明示的なリアルタイム通知と手動開始が必要。書き出し、フリーズ、バイパス、配線変更の前に必ず停止する。ホストが動作変更を通知しない場合は送受信が続く可能性がある。独立ホストで検証し、個別 DAW の互換性は未確認。一般の validator では非対応のレートやブロック長の試験が失敗する。
