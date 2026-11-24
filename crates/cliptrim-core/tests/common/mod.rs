//! 学習試験の共通ヘルパー。
//!
//! - `dotnet_random`: C# `System.Random`（seed 付き互換実装。減算式）の正確な移植。
//!   合成録画の信号が C# 版とビット単位で一致するために演算順まで揃えてある。
//! - `synthetic`: C# テストの `SyntheticRecording` の移植。

pub mod dotnet_random;
pub mod synthetic;
