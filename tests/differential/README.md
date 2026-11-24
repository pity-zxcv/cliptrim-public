# tests/differential — C# CLI と Rust CLI の突き合わせ

Rust 版 `cliptrim`（`crates/cliptrim-cli`、bin 名 `cliptrim`）と C# 版
`cliptrim`（`src/ClipTrim.Cli`）を**同じ素材・同じ引数で実行し、出力 JSON を
キー単位で突き合わせる**差分試験の置き場所（docs/rust-migration-research.md §9.4）。

## 方針

- `probe` / `index`: 出力 JSON の全フィールド一致（64bit 整数は文字列、列挙は名前）
- `export`: 出力ファイルのバイト一致ではなく、**出力の検証レポート内容一致**
  （sample 列・時刻・config・境界。MP4 管理情報の正規化差は許す）
- `verify`: verdict 一致
- 素材: 既存の実録画（2.38 GB・172 境界）と `CLIPTRIM_MEDIA_TESTS` 系素材を共有。
  **実素材は読み取り専用**。削除の試験は合成素材のコピーだけで行う
- プロパティ層: C# で生成したランダムケース JSON を Rust 側でも食わせられるよう、
  試験入力は JSON 化して共有する（proptest + insta のゴールデンを予定）

## 段階

R3 で `cliptrim probe/index` のハーネスを作る（R0 は置き場所だけ）。
