//! cliptrim-storage: 原子的 JSON・セッション・レシート・学習データ
//! （`%LOCALAPPDATA%\ClipTrim`）・キャッシュ・ジャーナル。
//!
//! R0 では枠だけ。実装は R2 で行い、**C# 版が書いた既存 JSON を読めること**が
//! 合格条件（docs/rust-rewrite-plan.md §2-6、rust-migration-research.md §9.6）。
//! 64bit 整数は JSON 文字列、セッション DTO は PascalCase、列挙は名前。
