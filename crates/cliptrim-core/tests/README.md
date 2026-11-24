# cliptrim-core テスト対応表（C# → Rust）

tests/ClipTrim.Core.Tests の学習以外の試験を 1:1 で移植した。試験名は C# と同じ
日本語名を使い、Theory/InlineData は表の 1 テスト内の繰り返しに畳んでいる。

## 対応表

| C# 試験ファイル | C# 件数 | Rust 試験ファイル | Rust 件数 | 備考 |
|---|---|---|---|---|
| MediaTimeTests.cs | 6 | media_time_tests.rs | 6 | `TimeBase` は Hash 未導出のため GetHashCode 検査は等価×順序の一貫性へ置き換え |
| CutPlannerTests.cs | 16 | cut_planner_tests.rs | 16 | `Assert.Throws` は `#[should_panic]` |
| CapacityEstimatorTests.cs | 9 | capacity_estimator_tests.rs | 10 | `Assert.Throws` を独立テスト `負のsampleバイトを拒否する` に分離したため +1 |
| ClipNamingTests.cs | 18 | clip_naming_tests.rs | 18 | Theory はループに畳み込み |
| ExportPlanBuilderTests.cs | 24 | export_plan_builder_tests.rs | 24 | `ExportPlanBuilder.Build` は `ExportPlanBuilder::build`（静的窓口）で検査 |
| ClipListEditorTests.cs | 52 | clip_list_editor_tests.rs | 52 | — |
| SuggestionReviewGateTests.cs | 35 | suggestion_review_gate_tests.rs | 35 | — |
| （追加） | — | invariants.rs | 7 | proptest。吸着・計画・一意化・見積もり・編集の不変条件 |

## 移植しなかったもの

- `tests/ClipTrim.Core.Tests/Learning/**` — R1b の担当範囲（学習アルゴリズム）。
- `TestMedia.VideoTicks` / `RealAudioUnitCount` — 移植対象の試験から使われていない
  （Learning 側の補助）。`RealAudioUnitCount` は定数だけ残してある。

## 共有ヘルパー

`common/mod.rs` は C# `TestMedia` の移植。実素材（D:\obs\Replay 2026-11-07
15-13-25.mp4）の数値に合わせた合成索引で、映像 1/15360・64tick/フレーム・
境界間隔 16000、音声 AAC-LC 48kHz・1024サンプル/unit。
