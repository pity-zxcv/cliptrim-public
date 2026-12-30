# Highlight EditList スキーマ（schemaVersion 1）

EditList は、ハイライト編集の「編集内容そのもの」を表す JSON 文書である。GUI・自動化・ヘッドレス書き出しエンジン `hl-render` が同じ文書を読む。実装は `crates/hl-editlist`、機械可読な JSON Schema は `docs/highlight-editlist.schema.json` に出力してある（`cargo run -p hl-editlist --example export_schema` で再生成できる）。

## 基本モデル

- `schemaVersion`: 現在は `1`
- `project.output`: 出力解像度・fps・コーデック・ビットレート・エンコーダ種別・bit depth・transfer
- `project.audioPolicy`: `mute` または `keep`。`keep` は「速度がちょうど 1.0 の区間だけソース音声を残し、それ以外を無音」として、出力時刻に合わせて AAC で再配置する
- `sources[]`: 素材。`fps`・解像度・尺・色空間・`sourceType` を持つ。`sourceType` は `liveRecording` / `replayPov` / `replayFreeCamera`
- `tracks[].clips[]`: 素材上の半開区間 `[start, start + duration)` を参照するクリップ。Phase 1/1b は先頭ビデオトラックのクリップを順に連結する
- `markers[]`: 省略可。出力時間軸に置く確定済みの拍・イベント位置。`id`・`at`・`kind`（`downbeat` / `snare` / `bassDrop` / `manual`）・重み `weight`（0〜4）を持つ
- `audioTracks[]`: 省略可。出力時間軸に置く BGM・効果音などの音声床。`start` は出力時刻、`sourceStart` は音声ファイル内時刻、`volume` は 0〜4、`fadeIn` / `fadeOut` は秒を RationalTime で表す。`duration` を省略するとファイル終端か出力終端まで鳴り、指定すると出力時間軸の長さとしてトリムできる
- `project.lut`: 省略可。出力全体に掛ける 3D `.cube` LUT。`intensity` は 0〜1（設計既定は 0.6）
- 時間は OTIO の RationalTime 相当で `{ "value": 分子, "rate": 分母 }` とし、秒は `value / rate`。フレーム境界を浮動小数点誤差なく表せる

### 出力 bit depth / transfer

`project.output.bitDepth` は `8` または `10`。省略時は `8` で、version 1 の既存 EditList は従来どおり 8bit SDR BT.709 出力として読める。`project.output.transfer` は `sdr` / `pq` / `hlg` で、省略時は `sdr`。10bit 出力は HEVC Main10 または 10bit AV1 を使うため `codec` は `hevc` / `av1` が必須で、`pq` / `hlg` は BT.2020 HDR の 10bit 出力として扱う。`sdr` の 10bit HEVC も指定できるが、色域・transfer は BT.709 のままである。

## timeMap

`timeMap.keyframes[]` は `{t, speed, ease}` の列。`t` は速度カーブ座標の出力時刻で、クリップ内の出力時刻は `t - outputOffset` である。`outputOffset` は省略時 0 で、通常のクリップでは 0 のまま使う。区間切り出し・分割では、非線形な速度遷移の途中でも元のカーブを再近似せずに保つため、切り出し開始位置に対応する正の `outputOffset` を持つことがある。`speed` は「出力 1 秒あたりに消費するソース秒数」つまり `dT/dt` である。正の値だけを許可するため、積分した出力時刻 → ソース時刻の写像は単調増加になる。

`ease` は次のキーフレームまでの速度遷移方法で、`hold` / `linear` / `smooth` / `easeIn` / `easeOut`。`linear` は速度そのものを線形補間する。クリップ長は「ソース区間を消費し切るまでの出力時間」として逆写像から求める。Phase 1 の速度範囲は 0.05〜10。`outputOffset` は version 1 に後方互換で追加された省略可フィールドなので、`schemaVersion` は 1 のままである。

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

`weighting` は `equal` / `vegas` / `pyramid` / `gaussianSym` / `custom`。すべて正規化する。`custom` の個数が窓の個数と違うときは線形に再標本化する。renderer は窓を 64 tap 以下の部分和 pass に分割するため、64 tap 超過も書き出せる。再生プレビューは負荷軽減のため tap を間引くことがある。


## audioTracks とダッキング

`audioTracks[]` はゲーム音とは独立した音声床である。ミックスは出力時間軸で行い、動画クリップ側の timeMap には追従しない。ファイル内の `sourceStart` にある音が出力時刻 `start` に聞こえる。`duration` は音声床の出力時間上の長さで、省略時はファイル終端または出力終端までを使う。フェードアウトはこの実効終端に合わせる。

`ducking[]` は簡易ダッキングで、`start` から `duration` の間だけその音声床の gain に `gain`（0〜1）を掛ける。キル音・銃声を残したい区間で BGM だけを下げる用途を想定する。区間は出力時間軸。複数区間が重なれば gain は乗算される。

ゲーム音と BGM は加算ミックスし、最後に -1..+1 にクリップする。ゲーム音の `keep` は瞬間速度がちょうど 1.0 の区間だけ元音声を配置し、スロー・倍速・速度遷移中は無音にする。

## markers

`markers[]` は、自動解析の候補を人が確定した拍・イベント位置を保持する。時間座標は完成品の出力時間軸であり、個々のクリップの timeMap には追従しない。GUI はオンセット候補とのずれをミリ秒で表示し、出力 60fps では ±2 フレーム以内を緑、±3〜4 フレームを黄、それ以上を赤として扱う。`kind` は音合わせや自動配置の意味付けに使い、`manual` は手動追加を表す。

## effects（impact）

`clips[].effects[]` の `impact` はキルなどのイベントに置く演出プリセットである。`at` はクリップ内の出力時刻で、renderer は内部で transform キーフレームへ展開する。

```json
{
  "kind": "impact",
  "at": { "value": 1, "rate": 20 },
  "punch": 0.9,
  "punchKind": "impact",
  "shake": 0.7,
  "shakeParams": {
    "seed": 202,
    "amplitudePx": 12,
    "frequencyHz": 13,
    "decaySeconds": 0.42,
    "x": 1,
    "y": 0.55,
    "rotation": 0.35
  },
  "flash": 0.6,
  "intensity": 0.85
}
```

- `punch`: 画面中心基準の scale パルス。`impact` は出力 3 フレームで最大 112%、次の 4 フレームで 100% に戻る。`cinematicPush` は 1 秒かけてゆっくり押し込み、その後は保持する。`trackPunch` は物体追跡用の予約で、使用すると validation error
- `shake`: seed 付きの決定的生成器。`amplitudePx`・`frequencyHz`・`decaySeconds` と x/y/rotation 係数を持つ。同じ seed と時刻では常に同じ値になる
- `flash`: 1〜2 フレームの露出パルス
- `punch` / `shake` / `flash` は強さ倍率（0〜4）、`intensity` は演出全体の 0〜1 倍率
- windowed 合成では、時間窓の各 tap が表す連続出力時刻ごとに transform を評価し、その transform でサンプルしてから平均する。ズーム・シェイクに時間方向のモーションブラーが出る

## LUT

`.cube` の 3D LUT（17 / 33 / 65）を読む。red fastest・green・blue の標準順で、domain は 0..1 のみ。`clips[].lut` をクリップごとに、`project.lut` を出力全体に置ける。クリップ LUT を先に適用し、その結果へ project LUT を適用する。`intensity` 0 は元の色、1 は LUT そのもの、中間値は線形補間。設計既定は 0.6。

## analysisRef

`clips[].analysisRef` は Phase 3 で実装済みの解析参照である。`path` には EditList からの相対パスで `hl-analysis` が出力した `AnalysisDocument` JSON を指す。renderer は参照先を直接描画には使わないが、MCP の `validate_editlist` はこの文書を読み、impact とキル/命中イベント・ビートの時間差を `audioAlignment` として返す。空文字列は validation error。


## output.codec / bitDepth / transfer

`project.output.codec` は `"h264"` / `"hevc"` / `"av1"`。`project.output.bitDepth` は省略時 8 で、8 または 10 を指定できる。10bit は HEVC Main10（P010）または 10bit AV1 なので `codec: "hevc"` / `"av1"` が必須である。

`project.output.transfer` は省略時 `"sdr"` で、`"sdr"` / `"pq"` / `"hlg"` を指定できる。`"sdr"` は BT.709 limited、`"pq"` / `"hlg"` は BT.2020 limited の HDR 出力で、10bit が必須である。renderer は container `colr` と encoder media type / bitstream VUI に同じ色タグを書く。HDR PQ/HLG 入力を SDR 出力へ変換する場合は reference white を保ち highlight を clip する簡易トーンマップで、report warning に明示される。parallel encode は HW H.264 + software H.264 の対構成なので、`hevc` では serial path に fallback する。10bit/HDR 出力では compressed packet copy smart render は使わず全再エンコードになる。AV1 出力でも packet copy は未実装なので全再エンコードになる。

## smartRender

ルートの `smartRender` は `"auto"` または `"off"`。`off`（省略時も同じ）は常に全再エンコード、`auto` は条件を満たすクリップだけ圧縮パケットをコピーする。コピー条件は次のとおりである。

- `frameSynthesis` が `nearest`、速度が全キーフレームでちょうど 1.0、effects / interpolate / clip LUT / project LUT / 追加 audioTracks がない
- 素材と出力の fps・解像度・コーデック・色空間が一致する
- クリップの開始・終了がソースフレーム境界かつ copy-safe 境界に乗っている。B フレーム並べ替え素材では presentation/decode permutation の aligned boundary を使い、オープン GOP leading picture を copy span に含めない。B フレームなし素材では従来どおりキーフレーム境界を使う
- 混在出力で再エンコード区間の SPS/PPS/VPS がコピー区間と一致しない場合は、複数 sample description と独立 segment 先頭への parameter set 挿入で表現する。mux・検証に失敗した場合だけ renderer は全体を通常の再エンコードへ落とす

判定は `hl_editlist::evaluate_smart_render` が行う。入力は probe 済みの `SmartRenderSourceInfo` で、結果は `SmartRenderEvaluation` として serde JSON にできる。クリップごとの判定には `hasBFrames`、`bridgePossible`、`bridgeReencodeSeconds`、オープン GOP/並べ替えで広がった `bridgeExpansionFrames` / `bridgeExpansionSeconds` が入る。renderer の report JSONにも同じ判定結果が入る。GUI/MCP はこの関数で「どのクリップがなぜコピーできないか」を表示できる。

## transitions

`transitions[]` は動画トラックの隣接クリップ間の重なりを表す。`afterClipId` のクリップ末尾へ向かって次のクリップが `duration` だけ食い込み、重なり区間で 2 つのクリップが重み付きで混合される。`kind` は `crossfade` / `impact`。`impact` では重みの位相（0 から 1）に応じてパンチ・シェイク・フラッシュなどの包絡が掛かる。`duration` は両隣のクリップの出力長に収まる必要がある。

`segmentProgress` は区間プロキシ（部分レンダリング）だけが付ける生成物向けの任意項目で、人が書くことはない。区間の端で重なりが切り詰められたとき、区間の幾何で求めた重み w に `weightScale * w + weightOffset` を適用すると元のタイムラインの位相を再現できる。シェイクの時間基準は切り詰められた `duration` ではなく `originalDurationSeconds` を使う。これにより、クロスフェードの途中から始まるプロキシでも全体出力の同時刻と画像が一致する。

## 予約済みだが未実装の機能

スキーマには置くが、使うと場所付きの validation error になるもの:

- `clips[].interpolate`
- ルートの `delivery`（9:16 など）
- `punchKind: "trackPunch"`（物体追跡付き punch。`impact` / `cinematicPush` は実装済み）

## validation

`hl_editlist::validate_editlist` は次を検査し、エラー・警告に JSON パスを付ける。

- RationalTime / fps / 解像度 / ビットレートの形式
- 素材 ID 参照、クリップ範囲の素材尺からのはみ出し
- timeMap の先頭・単調性・速度範囲
- markers の ID 一意性・時刻・weight、audioTracks の時刻・任意 duration・音量・ダッキング範囲、LUT パスと intensity
- impact の時刻・強さ、shake パラメータ範囲、予約済み `trackPunch`
- 予約機能の使用（`analysisRef` は Phase 3 で実装済み）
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
