# Highlight EditList スキーマ（schemaVersion 1）

EditList は、ハイライト編集の「編集内容そのもの」を表す JSON 文書である。GUI・自動化・ヘッドレス書き出しエンジン `hl-render` が同じ文書を読む。実装は `crates/hl-editlist`、機械可読な JSON Schema は `docs/highlight-editlist.schema.json` に出力してある（`cargo run -p hl-editlist --example export_schema` で再生成できる）。

## 基本モデル

- `schemaVersion`: 現在は `1`
- `project.output`: 出力解像度・fps・コーデック・ビットレート・エンコーダ種別
- `project.audioPolicy`: `mute` または `keep`。Phase 1 の renderer は `mute` のみ書き出せる。`keep` はスキーマ上は「速度がちょうど 1.0 の区間だけソース音声を残し、それ以外を無音」だが、現状は未実装エラーにする
- `sources[]`: 素材。`fps`・解像度・尺・色空間・`sourceType` を持つ。`sourceType` は `liveRecording` / `replayPov` / `replayFreeCamera`
- `tracks[].clips[]`: 素材上の半開区間 `[start, start + duration)` を参照するクリップ。Phase 1 は先頭ビデオトラックのクリップを順に連結する
- 時間は OTIO の RationalTime 相当で `{ "value": 分子, "rate": 分母 }` とし、秒は `value / rate`。フレーム境界を浮動小数点誤差なく表せる

## timeMap

`timeMap.keyframes[]` は `{t, speed, ease}` の列。`t` はクリップ内の出力時刻、`speed` は「出力 1 秒あたりに消費するソース秒数」つまり `dT/dt` である。正の値だけを許可するため、積分した出力時刻 → ソース時刻の写像は単調増加になる。

`ease` は次のキーフレームまでの速度遷移方法で、`hold` / `linear` / `smooth` / `easeIn` / `easeOut`。`linear` は速度そのものを線形補間する。クリップ長は「ソース区間を消費し切るまでの出力時間」として逆写像から求める。Phase 1 の速度範囲は 0.05〜10。

## frameSynthesis

- `nearest`: 写像したソース位置に最も近い 1 フレーム
- `blend2`: 前後 2 フレームの線形混合
- `windowed`: 時間窓のソースフレームを重み付き平均する。速度に応じて実効入力 fps を `source fps × speed` とし、窓のソース時間幅も変わる

窓の数は f0e/blur 互換の式で決める:

```text
frame_gap = int(effective_input_fps / output_fps)
blur_frames = int(frame_gap * blurAmount)
blur_frames が偶数なら +1
```

`weighting` は `equal` / `vegas` / `pyramid` / `gaussianSym` / `custom`。すべて正規化する。`custom` の個数が窓の個数と違うときは線形に再標本化する。Phase 1 renderer の上限は 64 tap。

## 予約済みだが未実装の機能

スキーマには置くが、使うと場所付きの validation error になるもの:

- `clips[].effects`（impact/shake/flash）
- `clips[].interpolate`
- `clips[].lut`
- `clips[].analysisRef`
- ルートの `delivery`（9:16 など）
- ルートの `smartRender`

## validation

`hl_editlist::validate_editlist` は次を検査し、エラー・警告に JSON パスを付ける。

- RationalTime / fps / 解像度 / ビットレートの形式
- 素材 ID 参照、クリップ範囲の素材尺からのはみ出し
- timeMap の先頭・単調性・速度範囲
- 予約機能の使用
- 実効 fps（素材 fps × speed）が出力 fps の半分を下回る区間の警告

## 例 1: 等速トリムの連結

```json
{
  "schemaVersion": 1,
  "project": {
    "output": {
      "width": 2560,
      "height": 1440,
      "fps": { "num": 60, "den": 1 },
      "codec": "h264",
      "bitrate": 24000000,
      "encoder": "hardware"
    },
    "audioPolicy": "mute"
  },
  "sources": [
    {
      "id": "replay-a",
      "path": "D:/obs/replay-a.mp4",
      "fps": 240,
      "width": 2560,
      "height": 1440,
      "duration": { "value": 30, "rate": 1 },
      "colorSpace": "bt709Limited",
      "sourceType": "replayPov"
    }
  ],
  "tracks": [
    {
      "id": "video",
      "kind": "video",
      "clips": [
        {
          "id": "opening",
          "sourceId": "replay-a",
          "sourceRange": {
            "start": { "value": 4, "rate": 1 },
            "duration": { "value": 2, "rate": 1 }
          },
          "timeMap": {
            "keyframes": [
              { "t": { "value": 0, "rate": 1 }, "speed": 1, "ease": "linear" }
            ]
          },
          "frameSynthesis": { "mode": "nearest" }
        },
        {
          "id": "second-hit",
          "sourceId": "replay-a",
          "sourceRange": {
            "start": { "value": 12, "rate": 1 },
            "duration": { "value": 1501, "rate": 1000 }
          },
          "timeMap": {
            "keyframes": [
              { "t": { "value": 0, "rate": 1 }, "speed": 1, "ease": "linear" }
            ]
          },
          "frameSynthesis": { "mode": "nearest" }
        }
      ]
    }
  ]
}
```

## 例 2: 等速 → 0.25x へのスムーズなスロー

ソース 4 秒を、最初の 1 出力秒は等速、次の 1 出力秒で 1.0 から 0.25 へ滑らかに落とし、残りを 0.25x で再生する。

```json
{
  "schemaVersion": 1,
  "project": {
    "output": {
      "width": 2560,
      "height": 1440,
      "fps": { "num": 60, "den": 1 },
      "codec": "h264",
      "bitrate": 24000000,
      "encoder": "hardware"
    },
    "audioPolicy": "mute"
  },
  "sources": [
    {
      "id": "replay-a",
      "path": "D:/obs/replay-a.mp4",
      "fps": 240,
      "width": 2560,
      "height": 1440,
      "duration": { "value": 30, "rate": 1 },
      "colorSpace": "bt709Limited",
      "sourceType": "replayPov"
    }
  ],
  "tracks": [
    {
      "id": "video",
      "kind": "video",
      "clips": [
        {
          "id": "slow-entry",
          "sourceId": "replay-a",
          "sourceRange": {
            "start": { "value": 8, "rate": 1 },
            "duration": { "value": 4, "rate": 1 }
          },
          "timeMap": {
            "keyframes": [
              { "t": { "value": 0, "rate": 1 }, "speed": 1, "ease": "hold" },
              { "t": { "value": 1, "rate": 1 }, "speed": 1, "ease": "smooth" },
              { "t": { "value": 2, "rate": 1 }, "speed": 0.25, "ease": "linear" }
            ]
          },
          "frameSynthesis": {
            "mode": "windowed",
            "blurAmount": 1,
            "weighting": { "kind": "equal" }
          }
        }
      ]
    }
  ]
}
```

## 例 3: 2 フレーム混合とカスタム重み

```json
{
  "schemaVersion": 1,
  "project": {
    "output": {
      "width": 1920,
      "height": 1080,
      "fps": { "num": 60, "den": 1 },
      "codec": "h264",
      "bitrate": 12000000,
      "encoder": "software"
    },
    "audioPolicy": "mute"
  },
  "sources": [
    {
      "id": "live",
      "path": "input.mp4",
      "fps": 60,
      "width": 1920,
      "height": 1080,
      "duration": { "value": 10, "rate": 1 },
      "colorSpace": "bt709Limited",
      "sourceType": "liveRecording"
    }
  ],
  "tracks": [
    {
      "id": "video",
      "kind": "video",
      "clips": [
        {
          "id": "blend2",
          "sourceId": "live",
          "sourceRange": {
            "start": { "value": 0, "rate": 1 },
            "duration": { "value": 2, "rate": 1 }
          },
          "timeMap": {
            "keyframes": [
              { "t": { "value": 0, "rate": 1 }, "speed": 2, "ease": "linear" }
            ]
          },
          "frameSynthesis": { "mode": "blend2" }
        },
        {
          "id": "custom-window",
          "sourceId": "live",
          "sourceRange": {
            "start": { "value": 2, "rate": 1 },
            "duration": { "value": 2, "rate": 1 }
          },
          "timeMap": {
            "keyframes": [
              { "t": { "value": 0, "rate": 1 }, "speed": 1, "ease": "linear" }
            ]
          },
          "frameSynthesis": {
            "mode": "windowed",
            "blurAmount": 1,
            "weighting": {
              "kind": "custom",
              "weights": [0.1, 0.25, 0.3, 0.25, 0.1]
            }
          }
        }
      ]
    }
  ]
}
```
