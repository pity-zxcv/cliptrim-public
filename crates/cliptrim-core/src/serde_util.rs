//! JSON で 64bit 整数を文字列として扱う（technical-spec §4）ための serde ヘルパ。
//! C# 側は `CliJson.S` / `ToString(CultureInfo.InvariantCulture)` で書き、
//! `long.TryParse` で読む。読み取りは文字列と数値の両方を受け付ける
//! （prototypes/gpui の cli_bridge.rs と同じ方針: C# 版の出力は混在し得る）。

use serde::{Deserialize, Deserializer, Serializer, de::Error as _};

fn de_i64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Repr {
        Text(String),
        Num(i64),
    }

    match Repr::deserialize(deserializer)? {
        Repr::Text(text) => text.trim().parse::<i64>().map_err(D::Error::custom),
        Repr::Num(value) => Ok(value),
    }
}

/// `#[serde(with = "i64_as_string")]` — i64 ⇔ `"12345"`。
pub mod i64_as_string {
    use serde::Serialize;

    use super::*;

    pub fn serialize<S: Serializer>(value: &i64, serializer: S) -> Result<S::Ok, S::Error> {
        value.to_string().serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
        de_i64(deserializer)
    }
}

/// `#[serde(with = "i64_as_string_opt")]` — Option\<i64\> ⇔ `"12345"` / null。
/// フィールドには `#[serde(default, skip_serializing_if = "Option::is_none")]` を付ける。
pub mod i64_as_string_opt {
    use serde::Serialize;

    use super::*;

    pub fn serialize<S: Serializer>(value: &Option<i64>, serializer: S) -> Result<S::Ok, S::Error> {
        value.map(|v| v.to_string()).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<i64>, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Text(String),
            Num(i64),
        }

        match Option::<Repr>::deserialize(deserializer)? {
            Some(Repr::Text(text)) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    Ok(None)
                } else {
                    trimmed.parse::<i64>().map(Some).map_err(D::Error::custom)
                }
            }
            Some(Repr::Num(value)) => Ok(Some(value)),
            Option::None => Ok(None),
        }
    }
}

/// 先頭の UTF-8 BOM（U+FEFF）を外す。
/// C# の `File.ReadAllText` は BOM を自動で外すが、Rust の `read_to_string` は
/// `\u{FEFF}` として残す。serde_json は BOM を空白と認めないため、
/// BOM 付き UTF-8 で保存された JSON（メモ帳や他ツールで編集されたもの）を
/// 読めるよう、ファイルから読んだ文字列に適用する。書き込みは BOM なしのまま。
pub fn strip_utf8_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// `strip_utf8_bom` のバイト列版（`serde_json::from_slice` の前に使う）。
pub fn strip_utf8_bom_bytes(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)
}

/// `#[serde(with = "u64_as_string")]` — u64 ⇔ `"12345"`。
pub mod u64_as_string {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

    pub fn serialize<S: Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
        value.to_string().serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Text(String),
            Num(u64),
        }

        match Repr::deserialize(deserializer)? {
            Repr::Text(text) => text.trim().parse::<u64>().map_err(D::Error::custom),
            Repr::Num(value) => Ok(value),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct S {
        #[serde(with = "super::i64_as_string")]
        a: i64,
        #[serde(with = "super::i64_as_string_opt", default)]
        b: Option<i64>,
    }

    #[test]
    fn i64_roundtrip_as_string() {
        let value = S { a: -42, b: Some(7) };
        let json = serde_json::to_value(&value).unwrap();
        assert_eq!(json["a"], "-42");
        assert_eq!(json["b"], "7");
        assert_eq!(serde_json::from_value::<S>(json).unwrap(), value);
    }

    #[test]
    fn i64_reads_numbers_too() {
        let s: S = serde_json::from_str(r#"{"a": 5, "b": null}"#).unwrap();
        assert_eq!(s, S { a: 5, b: None });
        let s: S = serde_json::from_str(r#"{"a": "5"}"#).unwrap();
        assert_eq!(s.b, None);
        let s: S = serde_json::from_str(r#"{"a": "5", "b": ""}"#).unwrap();
        assert_eq!(s.b, None);
    }
}
