//! C# の数値書式を写す小物（不変カルチャー）。
//!
//! C# の "0.#" / "0.###" / "0.######" / "0.########" は「小数部は最大 N 桁・
//! 末尾の 0 は省略」なので、Rust の `{:.N}`（末尾 0 が残る）を整形して合わせる。

fn format_optional_decimals(value: f64, decimals: usize) -> String {
    let text = format!("{value:.decimals$}");
    if !text.contains('.') {
        return text;
    }
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    trimmed.to_string()
}

/// C# `ToString("0.#", InvariantCulture)`（小数 1 桁まで・末尾 0 省略）。
pub(crate) fn format_0_1(value: f64) -> String {
    format_optional_decimals(value, 1)
}

/// C# `ToString("0.###", InvariantCulture)`（小数 3 桁まで）。
pub(crate) fn format_0_3(value: f64) -> String {
    format_optional_decimals(value, 3)
}

/// C# `ToString("0.######", InvariantCulture)`（小数 6 桁まで）。-ss などに使う。
pub(crate) fn format_0_6(value: f64) -> String {
    format_optional_decimals(value, 6)
}

/// C# `ToString("0.########", InvariantCulture)`（小数 8 桁まで）。speed に使う。
pub(crate) fn format_0_8(value: f64) -> String {
    format_optional_decimals(value, 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_decimals_match_csharp() {
        assert_eq!(format_0_1(10.0), "10");
        assert_eq!(format_0_1(2.5), "2.5");
        assert_eq!(format_0_3(1.5), "1.5");
        assert_eq!(format_0_6(1.5), "1.5");
        assert_eq!(format_0_6(1.234_567_8), "1.234568");
        assert_eq!(format_0_8(2.0), "2");
    }
}
