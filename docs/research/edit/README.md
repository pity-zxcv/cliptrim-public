# ゲーム Edit 調査（2026-11-27）

ハイライトエディタ（[../../highlight-editor-design.md](../../highlight-editor-design.md)）の要件を固めるための調査。
4 本を SWE-2.1（Devin）4 体が並列に作成し、指揮役が突き合わせて結論をまとめた。各本の数値・出典は本文を参照。

| 文書 | 範囲 | 規模 |
|---|---|---|
| [valorant-scene.md](valorant-scene.md) | Valorant の様式・2020〜2026 の変遷・editor・リプレイ機能・録画設定・規約・評価軸 | 約 2.8 万字・出典 70 |
| [other-games.md](other-games.md) | CS（HLAE）・Fortnite・Apex・OW・R6・CoD・Minecraft PvP・osu!・RL・LoL・TF2・Quake など | 約 3.1 万字・主要ソース 35+ |
| [techniques.md](techniques.md) | フレームブレンドの式とソース（blur・smoothie・Vegas・RSMB・Twixtor・RIFE）・速度カーブ・シェイク・CC・音・書き出し | 約 3.6 万字・URL 69 |
| [automation-ai-oss.md](automation-ai-oss.md) | 自動クリップ製品・研究・ビート検出・動画 MCP / LLM 編集・OTIO・OSS エンジン・MF/D3D11 | 約 3.3 万字・URL 128 |

## 4 本に共通する結論

1. **Edit の中心は「速度の緩急 × 音合わせ × 短い衝撃演出」**。シェイク・パンチイン・フラッシュ・CC はそれを支える脇役。3D カメラの再現より、この 3 つを数フレーム精度で揃えられることが価値になる（other-games §7、techniques §9、valorant-scene §9）
2. **速度は `rate` ではなく「出力時刻 → ソース時刻」の単調な時間写像として持つ**。UI は速度グラフでよいが、正は積分済みの `T(t)`。ビート位置（出力時刻）とキル時刻（ソース時刻）を結ぶ制約が置きやすくなる。OTIO など既存標準は速度カーブを表せないので独自スキーマが必須（3 本が独立に同じ結論）
3. **フレームブレンドは単純ブレンドが正解、光学補間は後回し**。RIFE・SVP・Twixtor・Speed Warp はクロスヘア・HUD・文字・煙で破綻しやすい。Valorant 専用なら 120fps 以上で録って単純ブレンドの方が品質/コスト比が高い。f0e/blur の式は再現可能:
   `frame_gap = int(in_fps / out_fps)`、`blur_frames = int(frame_gap × blur_amount)`（偶数なら +1）、重みを正規化した加重平均
4. **音合わせは BPM の格子ではなくオンセット（実際のアタック）に合わせる**。合わせる先もクリップの頭ではなく「キル確定・命中音・大きなカメラ移動」の確定フレーム。強拍はカット、弱拍はパンチイン/シェイクに使い分ける
5. **演出の量を管理する**。全キルにシェイクとフラッシュを置くと「うるさい」。キルの格（通常 / マルチ / クラッチ / 最終）で強さを変える「エフェクト予算」を持ち、AI にも密度を検査させる
6. **AI は「生成」より「解析 → 構造化イベント → 少数フレームでの判断 → プロキシ書き出しで確認」の反復**。研究（EditDuet・LAVE・AVT）も製品の実態も、一発生成より反復評価が効くことを示している。MCP は道具を少なく、変更のたびに読み戻して確認する形にする
7. **キル検出は Valorant 専用の固定 ROI（キルログ・HUD・ラウンド表示）+ テンプレート/YOLO + 時系列の平滑化で十分**。Vanguard があるのでメモリ読み取りは不可、録画後の画像解析が主経路

## 設計書に反映すべき変更（提案）

| 項目 | 変更 |
|---|---|
| EditList | `timeMap`（出力→ソースの単調写像）を第一級に。`source_type`（ライブ録画 / リプレイ POV / リプレイ自由カメラ）、色空間（BT.709/2020・limited/full）、smart-render 可否を属性に持つ |
| フレームブレンド | 2 モード: `blend2`（前後 2 枚の線形補間）と `windowed`（blur 互換の窓付き加重平均。重み: equal / vegas 風 / pyramid / gaussian_sym / custom）。ブラー量はシャッター角でも表示。区間ごとに `blend` / `nearest` を選べる（キルの瞬間の二重像を避ける） |
| 表示 | 速度カーブ適用時に「実効 fps」（例: 60fps 素材の 0.25x = 15fps）を出し、補間が要る速度に警告 |
| 演出 | パンチインを 3 種（Impact / Track / Cinematic Push）に分ける。シェイクは seed・振幅・周波数・減衰を持つ生成器。演出はキルイベントに束ねたプリセット（`impact(punch, shake, flash, intensity)`）として置き、内部でキーフレームに展開 |
| 音 | 波形 + オンセット候補 + 確定マーカーの 3 層。±1 フレームの微調整、ずれの ms 表示。速度は映像だけに効かせ、音声は `audio_policy`（mute / keep / pitch-preserve）で別指定 |
| 縦型 | 9:16 は切り抜きではなく配置の問題として、16:9 のタイムラインと出力レイアウトを分ける（1080p を高さいっぱいで切ると幅約 608px でキルログが消える） |
| MCP | 第一弾は 7 個前後: `inspect_editlist` `analyze_media` `get_frames` `set_editlist` `validate_editlist` `render_proxy_segment` `get_rendered_frames`。すべての変更に取引 ID と読み戻し |
| スマートレンダリング | キーフレーム位置での無劣化コピー → GOP 途中の部分再エンコードの順。SPS/PPS・音声・タイムスタンプをバイト単位の試験素材で検証し、失敗時は全再エンコードへ自動で落とす |
| ライセンス | aubio（GPLv3）・Essentia（AGPLv3）・madmom のモデル（CC BY-NC-SA）を直接組み込まない。ビート検出は Ellis の動的計画法（librosa 系）を自前か寛容ライセンスの crate で |

## 確認が要る点・食い違い

- リプレイのカスタムゲーム対応が入ったパッチ番号が文書間・外部記事間で揺れる（valorant-scene は 12.00、外部記事の引用は 12.09）。21 日で削除・パッチ更新で失効・13.10（2026-11-10）のブックマークは Riot の FAQ・パッチノートと一致
- 「Vegas 風」の重みは公開の再現実装（smoothie-rs の `[1,2,…,2,1]` / 全 1）からの推定で、Vegas の公式の式ではない。実物と比べるなら Vegas と自作で同じ素材を書き出して差分を取る
- 有名 editor の作風、Marvel Rivals、編集パックの内容などは単一ソースのものがある（各本で「推測 / 単一ソース」と明記）
