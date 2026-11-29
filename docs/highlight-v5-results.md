# ハイライト v5 結果メモ

## 実装

- カット跨ぎトランジション: `TransitionEdge` を EditList に追加し、隣接クリップを重ねた出力タイムラインとして renderer/audio/GUI/MCP で共有する。`crossfade` は 2 レイヤ合成、`impact` は overlap 中央でズーム/フラッシュ/シェイク/ラジアルブラー/色収差が peak になる。
- `blend.rs` に radial zoom blur と chromatic aberration を追加した。どちらも temporal tap ごとの transform として評価するため、windowed synthesis の motion blur と合成される。
- `delivery` に 9:16 を追加し、`cropCenter` と `fitOverBlur` を最終 FP16 compositor で処理する。設定パネルに 1080×1920 の 2 モードを追加し、縦型プレビューには 5% 左右・10% 上下のセーフエリアを表示する。
- 音演出は外部サンプルを使わず、BassDrop（減衰 sweep +  transient）と Whoosh（deterministic stereo noise）を 48 kHz mix へ直接合成する。
- builtin style に `radial-drop` と `cross-impact` を追加した。style 適用は impact/transition/SFX を冪等に upsert し、MCP の list/apply 応答へも出る。
- transitions または delivery を使う EditList では parallel/smart packet copy を無効化し、serial compositing path を使う。

## 検証

- `powershell -File tools/rust-check.ps1` 完走: build / clippy / fmt / deslop / test すべて成功。
- 追加した単体試験: transition overlap の frame layout、vertical delivery validation、transition/SFX range validation、radial/chromatic envelope、impact transition envelope、SFX determinism と output-time placement。
- 既知の制限: incremental playback preview は overlap 中の新しいクリップを選ぶ簡易表示で、2 レイヤ合成は静止画プレビューと最終書き出しで正確に行う。再生プレビューの逐次 2 レイヤ化は後続課題。

## GPU コストと書き出し速度

共有 target lock の順番待ちが長く、実機上の wall-clock 計測はこの作業内では完了しなかった。構造上のコストは次のとおりで、後続計測では baseline/no-transition、crossfade、impact+radial、fit-over-blur を分けて測る必要がある。

- radial blur は 1 tap あたり最大 3 radial positions × RGB split 3 samples = 9 texture samples（従来 1 sample）。chromatic aberration 単独では 3 samples。
- crossfade/impact overlap 中は 2 クリップを decode/synthesis し、さらに full-frame compositor を 1 pass 実行する。
- `fitOverBlur` は foreground area sampling に加えて背景 9 tap blur を使う。縦型でも crop-center は cover sampling 1 系統だが、従来 path より compositor 1 pass 分は増える。
