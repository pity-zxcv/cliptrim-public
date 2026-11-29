//! UIA/AccessKit 向けの安定 ID と数値変換。GPUI へ依存しないので単体試験する。

/// AutomationId に使う安定キー。英数字と `-` `_` だけに寄せ、空白や記号が入る
/// スタイル名でも実行ごとに同じ文字列を返す。
pub fn automation_key(text: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in text.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "item".to_string()
    } else {
        out
    }
}

/// 秒を安定キーへ変える。時刻は解析結果の小数なので、表示桁ではなく
/// マイクロ秒へ丸めた整数を使う。
pub fn time_key(seconds: f64) -> String {
    format!("{:020}", (seconds.max(0.0) * 1_000_000.0).round() as u64)
}

/// `12.34s` や `0.60x` のようなステッパー表示から先頭の数値だけを取る。
/// `±1f` のような相対操作表示は数値入力ではないので None。
pub fn stepper_numeric_value(text: &str) -> Option<f64> {
    let text = text.trim_start();
    let mut end = 0usize;
    for (index, ch) in text.char_indices() {
        let numeric = ch.is_ascii_digit() || ch == '.' || (index == 0 && (ch == '-' || ch == '+'));
        if numeric {
            end = index + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    text[..end].parse().ok()
}

/// AccessKit の SetValue payload を数値へ変える。RangeValue は NumericValue、
/// Value pattern は文字列で届く。
pub fn action_numeric_value(data: Option<&gpui_kit::accesskit::ActionData>) -> Option<f64> {
    match data {
        Some(gpui_kit::accesskit::ActionData::NumericValue(value)) => Some(*value),
        Some(gpui_kit::accesskit::ActionData::Value(value)) => stepper_numeric_value(value),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimelineItemKind {
    Clip,
    Marker,
}

/// タイムラインの論理子要素 1 件。描画順とは独立に、キーボード移動の順序を
/// 時刻で決めるために使う。
#[derive(Clone, Debug, PartialEq)]
pub struct TimelineA11yItem {
    pub kind: TimelineItemKind,
    pub index: usize,
    pub stable_id: String,
    pub time: f64,
    pub end_time: Option<f64>,
    pub selected: bool,
}

/// 表示中のクリップとマーカーを時刻順に並べる。同時刻では区間を持つクリップを先にする。
pub fn ordered_timeline_items(mut items: Vec<TimelineA11yItem>) -> Vec<TimelineA11yItem> {
    items.sort_by(|a, b| {
        a.time
            .total_cmp(&b.time)
            .then(match (a.kind, b.kind) {
                (TimelineItemKind::Clip, TimelineItemKind::Marker) => std::cmp::Ordering::Less,
                (TimelineItemKind::Marker, TimelineItemKind::Clip) => std::cmp::Ordering::Greater,
                _ => std::cmp::Ordering::Equal,
            })
            .then(a.index.cmp(&b.index))
            .then(a.stable_id.cmp(&b.stable_id))
    });
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automation_key_is_stable_and_safe() {
        assert_eq!(automation_key("Clean Impact"), "clean-impact");
        assert_eq!(automation_key("Frost Velocity"), "frost-velocity");
        assert_eq!(automation_key("型 / A+B"), "型-a-b");
        assert_eq!(automation_key("速度 重視"), "速度-重視");
        assert_eq!(automation_key(""), "item");
    }

    #[test]
    fn stepper_values_parse_only_absolute_numbers() {
        assert_eq!(stepper_numeric_value("1.50s"), Some(1.5));
        assert_eq!(stepper_numeric_value("0.60x"), Some(0.6));
        assert_eq!(stepper_numeric_value("-0.25"), Some(-0.25));
        assert_eq!(stepper_numeric_value("±1f (16.7ms)"), None);
        assert_eq!(stepper_numeric_value("--"), None);
    }

    #[test]
    fn timeline_items_sort_by_time_with_clips_first() {
        let items = vec![
            TimelineA11yItem {
                kind: TimelineItemKind::Marker,
                index: 0,
                stable_id: "marker-1".into(),
                time: 2.0,
                end_time: None,
                selected: false,
            },
            TimelineA11yItem {
                kind: TimelineItemKind::Clip,
                index: 0,
                stable_id: "clip-1".into(),
                time: 1.0,
                end_time: Some(3.0),
                selected: false,
            },
            TimelineA11yItem {
                kind: TimelineItemKind::Clip,
                index: 1,
                stable_id: "clip-2".into(),
                time: 2.0,
                end_time: Some(4.0),
                selected: false,
            },
        ];
        let ordered = ordered_timeline_items(items);
        assert_eq!(ordered[0].stable_id, "clip-1");
        assert_eq!(ordered[1].stable_id, "clip-2");
        assert_eq!(ordered[2].stable_id, "marker-1");
    }
}
