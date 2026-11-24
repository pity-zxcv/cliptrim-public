//! cliptrim-learn の試験で共有する部品。
//! `crates/cliptrim-core/tests/common` の synthetic 系を持ち込んだもの
//! （クレートをまたぐ試験コードは共有できないため複製。C# 側と同じ素材を作る）。
//! 各試験バイナリは一部しか使わないので dead_code は許容する。

#[allow(dead_code)]
pub mod dotnet_random;
#[allow(dead_code)]
pub mod helpers;
#[allow(dead_code)]
pub mod synthetic;
