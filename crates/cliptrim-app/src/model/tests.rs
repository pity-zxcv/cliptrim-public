use super::*;
use crate::review::SimPlayer;

/// mock の RECS と同じ並び（保存済み 3・これから 4・録画中 1）。
pub fn sample() -> Model {
    let mk = |name: &str, dur: f64, sug: Option<f64>, size: i64, seed: u32, status| Rec {
        path: PathBuf::from(format!(r"D:\obs\Replay 2026-11-07 {name}.mp4")),
        file_name: format!("Replay 2026-11-07 {name}.mp4"),
        dur,
        size,
        last_write_ticks: 1,
        status,
        sug: sug.map(|s| Range::new(s, dur)),
        conf: sug.map(|_| "いつもの切り方に近い".to_string()),
        ranges: Vec::new(),
        sel: 0,
        verified: false,
        verification_failed: false,
        delete_error: None,
        save_error: None,
        attention: Vec::new(),
        seed,
        est: None,
        verify_gen: 1,
        reopened: false,
        preparing: false,
    };
    let mut recs = vec![
        mk("15-02-11", 179.1, None, 2_310_000_000, 1, RecStatus::Saved),
        mk("15-06-40", 179.0, None, 2_360_000_000, 2, RecStatus::Saved),
        mk("15-13-25", 179.1, None, 2_380_000_000, 3, RecStatus::Saved),
        mk(
            "15-19-02",
            179.0,
            Some(141.0),
            2_290_000_000,
            4,
            RecStatus::Todo,
        ),
        mk(
            "15-24-48",
            179.1,
            Some(126.0),
            2_400_000_000,
            5,
            RecStatus::Todo,
        ),
        mk(
            "15-31-15",
            179.0,
            Some(98.0),
            2_330_000_000,
            6,
            RecStatus::Todo,
        ),
        mk(
            "15-37-02",
            179.1,
            Some(147.0),
            2_350_000_000,
            7,
            RecStatus::Todo,
        ),
        mk("15-42-51", 72.3, None, 940_000_000, 8, RecStatus::Live),
    ];
    for (i, r) in recs.iter_mut().enumerate().take(3) {
        r.ranges = vec![Range::new((r.dur - 48.0 - i as f64 * 6.0).floor(), r.dur)];
        r.verified = i < 2;
    }
    recs[1].attention = vec![Attention {
        at: 62.0,
        label: "銃声が続く".into(),
        dismissed: false,
    }];
    let mut m = Model::new();
    m.dir_label = r"D:\obs".into();
    m.recs = recs;
    m
}

fn opened() -> Model {
    let mut m = sample();
    m.start();
    // 索引ができた（1 秒刻みの安全境界）。
    let d = m.dur();
    m.set_index((0..=d.floor() as i64).map(|s| s as f64).collect());
    m.take_effects();
    m
}

/// 模擬の再生（プレーヤーの代わり）で `ms` だけ時計を進める。積まれた作用はプレーヤーへ
/// 渡して消える（作用を調べる試験は先に `take_effects` する）。16ms ごとに位置を報告する。
pub(crate) fn drive(m: &mut Model, sim: &mut SimPlayer, ms: f64) {
    sim.dur = Some(m.dur());
    let end = m.now_ms + ms;
    loop {
        for e in m.take_effects() {
            sim.on_effect(&e);
        }
        if m.now_ms >= end {
            break;
        }
        let dt = 16.0f64.min(end - m.now_ms);
        sim.advance(dt / 1000.0);
        let now = m.now_ms + dt;
        m.tick(now, Some(sim.t));
    }
}

/// プレーヤーから位置が届かないまま `ms` だけ時計を進める。
fn drive_missing_position(m: &mut Model, ms: f64) {
    let end = m.now_ms + ms;
    loop {
        m.take_effects();
        if m.now_ms >= end {
            break;
        }
        let dt = 16.0f64.min(end - m.now_ms);
        m.tick(m.now_ms + dt, None);
    }
}

/// 確認再生（予定も含む）が終わるまで模擬の再生で進める。かかった時間（ms）を返す。
pub(crate) fn review_to_end(m: &mut Model, sim: &mut SimPlayer) -> f64 {
    let t0 = m.now_ms;
    drive(m, sim, 1.0);
    while m.preview.is_some() || m.preview_at.is_some() {
        drive(m, sim, 100.0);
        assert!(m.now_ms - t0 < 600_000.0, "確認再生が終わらない");
    }
    m.now_ms - t0
}

/// 確認再生を最後まで進める（索引がまだなら 1 秒刻みの境界で索引ができたことにする）。
fn finish_preview(m: &mut Model) {
    if !m.ready {
        let d = m.dur();
        m.set_index((0..=d.floor() as i64).map(|s| s as f64).collect());
    }
    let mut sim = SimPlayer::default();
    sim.seek(m.t);
    review_to_end(m, &mut sim);
}

#[test]
fn playback_stops_when_player_stops_moving() {
    // mpv は録画の末尾で最後のフレームに止まり、終わりの時刻に届かない。止めないと描画が続く。
    let mut m = opened();
    finish_preview(&mut m);
    m.key(Key::Space);
    assert!(m.playing);
    let mut sim = SimPlayer::default();
    sim.seek(m.t);
    drive(&mut m, &mut sim, 500.0);
    assert!(m.playing);
    sim.playing = false;
    sim.dur = None;
    let t = m.now_ms;
    m.tick(t + PLAY_STALL_MS / 2.0, Some(sim.t));
    assert!(m.playing);
    m.tick(t + PLAY_STALL_MS + 20.0, Some(sim.t));
    assert!(!m.playing, "位置が止まったら再生も止める");
    assert!(!m.is_animating());
}

#[test]
fn rows_show_suggestion_in_progress() {
    let mut m = opened();
    // 先回りで計算中の行（提案はまだ無い）。
    m.recs[5].sug = None;
    m.recs[5].preparing = true;
    assert!(m.row_preparing(5));
    assert!(!m.row_preparing(4), "提案が出ている行は「提案 0:53」");
    // 開いている録画の提案を待っている間も同じ文言。
    let i = m.cur.unwrap();
    m.recs[i].sug = None;
    m.sug_pending = true;
    assert!(m.row_preparing(i));
    let path = m.recs[5].path.clone();
    m.set_suggestion(&path, Some((Range::new(120.0, 179.0), "x".into())));
    assert!(!m.row_preparing(5), "届いたら外す");
}

#[test]
fn fmt_matches_mock() {
    assert_eq!(fmt_time(179.1, false), "2:59");
    assert_eq!(fmt_time(141.6, true), "2:21.60");
    assert_eq!(fmt_time(59.999, true), "1:00.00");
    assert_eq!(fmt_bytes(2_290_000_000.0), "2.29 GB");
    assert_eq!(fmt_bytes(460_000_000.0), "460 MB");
    assert_eq!(fmt_bytes(996_000_000.0), "1.00 GB");
}

#[test]
fn start_opens_first_todo_with_suggestion() {
    let m = opened();
    assert_eq!(m.cur, Some(3));
    assert_eq!(m.screen, Screen::Review);
    assert_eq!(m.rec().unwrap().ranges, vec![Range::new(141.0, 179.0)]);
    assert_eq!(m.t, 141.0);
    assert!(m.preview_at.is_some(), "開いて 400ms 後に確認再生");
    assert_eq!(m.status_text(), "再生して確かめます");
}

#[test]
fn cannot_save_until_preview_finishes() {
    let mut m = opened();
    assert!(!m.can_save());
    assert!(!m.save_next());
    assert!(
        m.take_effects()
            .iter()
            .all(|e| !matches!(e, Effect::Export { .. }))
    );
    let mut sim = SimPlayer::default();
    drive(&mut m, &mut sim, PREVIEW_DELAY_MS + 20.0);
    assert!(m.preview.is_some());
    assert_eq!(m.status_text(), "始まりを再生中");
    // 141–179（38 秒）を全編等速で流す。文言は時間の割合（30% / 50% / 20%）で変わる。
    drive(&mut m, &mut sim, 20000.0);
    assert_eq!(m.status_text(), "中ほどを再生中");
    assert!(!m.can_save(), "途中では保存できない");
    let s = m.steps();
    assert_eq!(s[0], 1.0);
    assert!(s[1] > 0.0 && s[1] < 1.0 && s[2] == 0.0, "{s:?}");
    drive(&mut m, &mut sim, 12000.0);
    assert_eq!(m.status_text(), "終わりを再生中");
    let ms = review_to_end(&mut m, &mut sim);
    assert!(m.can_save());
    assert_eq!(m.status_text(), "確かめました");
    assert_eq!(m.steps(), [1.0, 1.0, 1.0]);
    assert!(!sim.playing, "確認が済んだらプレーヤーは止まる");
    assert!(ms < 7000.0, "{ms}");
}

#[test]
fn measurement_playback_does_not_approve_unreviewed_ranges() {
    let mut m = opened();
    m.play_for_measurement(0.5);
    assert!(m.playing);
    assert!(!m.is_confirmed());
    assert!(!m.can_save());
}

#[test]
fn preview_follows_the_player_position() {
    let mut m = opened();
    let mut sim = SimPlayer::default();
    drive(&mut m, &mut sim, PREVIEW_DELAY_MS + 20.0);
    // 等速で 5 秒進む = 141 + 5。
    drive(&mut m, &mut sim, 5000.0);
    assert!((m.t - 146.0).abs() < 0.2, "{}", m.t);
    assert!((m.t - sim.t).abs() < 1e-3, "再生位置はプレーヤーの位置");
    // プレーヤーが遅れれば確認再生も遅れる（時計では進めない）。
    sim.playing = false;
    let t = m.t;
    m.tick(m.now_ms + 1000.0, Some(sim.t));
    assert!((m.t - t).abs() < 1e-9);
    assert!(m.preview.is_some());
}

#[test]
fn delayed_first_frame_uses_grace_and_can_confirm() {
    let mut m = opened();
    // 確認再生の開始から 1.5 秒は位置が届かない（初フレーム待ち）。猶予内なので失敗にしない。
    drive_missing_position(&mut m, PREVIEW_DELAY_MS + 1500.0);
    assert!(m.preview.is_some());
    assert_eq!(m.status_text(), "始まりを再生中");
    assert!(!m.can_save());
    let span = m.preview.as_ref().unwrap().current();
    let mut sim = SimPlayer::default();
    sim.seek(span.s);
    sim.playing = true;
    review_to_end(&mut m, &mut sim);
    assert!(m.can_save(), "遅れて届いた実再生の位置で確認できる");
}

#[test]
fn missing_position_keeps_gate_closed_and_enter_retry_reloads_then_confirms() {
    let mut m = opened();
    drive_missing_position(
        &mut m,
        PREVIEW_DELAY_MS + crate::review::POSITION_MISSING_GRACE_MS + 200.0,
    );
    assert!(m.preview.is_none(), "位置を取れない確認は中断する");
    assert!(!m.can_save(), "再生できなかった録画を承認しない");
    assert_eq!(m.status_text(), "再生できません・Enter で再試行");
    assert_eq!(
        m.toast.as_ref().unwrap().text,
        "再生できません・Enter で再試行"
    );
    m.take_effects();

    m.key(Key::Enter);
    assert!(m.preview.is_some(), "Enter で確認再生をやり直す");
    let fx = m.take_effects();
    let reload = fx
        .iter()
        .position(|e| matches!(e, Effect::ReloadPlayer))
        .expect("再試行ではプレーヤーを開き直す");
    let seek = fx
        .iter()
        .position(|e| matches!(e, Effect::Seek(_)))
        .expect("確認再生のシーク");
    assert!(reload < seek, "開き直してからシークする");
    let mut sim = SimPlayer::default();
    for e in &fx {
        sim.on_effect(e);
    }
    review_to_end(&mut m, &mut sim);
    assert!(
        m.can_save(),
        "再試行で実際の位置が届けば通常どおり確認できる"
    );
}

#[test]
fn frozen_video_positions_do_not_confirm() {
    let mut m = opened();
    let mut sim = SimPlayer::default();
    drive(&mut m, &mut sim, PREVIEW_DELAY_MS + 20.0);
    assert!(m.preview.is_some());
    sim.playing = false;
    drive(&mut m, &mut sim, crate::review::STALL_MS + 200.0);
    assert!(m.preview.is_none());
    assert!(!m.can_save(), "映像 PTS が止まったままでは保存を開かない");
    assert_eq!(m.status_text(), "再生できません・Enter で再試行");
}

#[test]
fn total_review_time_matches_spec() {
    // 38 秒の範囲を全編等速で: 38 秒（＋開いてから 400ms）。
    let mut m = opened();
    let mut sim = SimPlayer::default();
    let ms = review_to_end(&mut m, &mut sim);
    assert!((ms - (PREVIEW_DELAY_MS + 38_000.0)).abs() < 200.0, "{ms}");
    assert!(m.can_save());
}

#[test]
fn short_range_plays_everything_at_normal_speed() {
    let mut m = opened();
    finish_preview(&mut m);
    // 最後の 12 秒にする。短い範囲も全編を等速で流す。
    m.boundaries = (0..=179).map(|s| s as f64).collect();
    m.preset(Preset::Last(12));
    assert_eq!(m.rec().unwrap().ranges, vec![Range::new(167.0, 179.0)]);
    let mut sim = SimPlayer::default();
    drive(&mut m, &mut sim, 7000.0);
    assert_eq!(m.status_text(), "中ほどを再生中");
    let ms = review_to_end(&mut m, &mut sim);
    assert!(m.can_save());
    assert!(ms < 6000.0, "{ms}");
}

#[test]
fn edge_only_check_plays_head_and_tail() {
    let mut m = opened();
    finish_preview(&mut m);
    // 確かめた範囲（141–179）の始まりだけを動かす（I）。
    m.seek(130.0);
    m.take_effects();
    m.mark_in();
    assert_eq!(m.rec().unwrap().ranges, vec![Range::new(130.0, 179.0)]);
    assert!(m.preview.as_ref().unwrap().plan.edge_only, "端の確認再生");
    assert_eq!(m.steps()[1], 1.0, "中ほどの線は即座に満たす");
    let mut sim = SimPlayer::default();
    let ms = review_to_end(&mut m, &mut sim);
    assert!(
        (ms - 6000.0).abs() < 300.0,
        "始まり 3 秒 + 終わり 3 秒: {ms}"
    );
    assert!(m.can_save());
}

#[test]
fn edge_change_before_confirmation_plays_everything() {
    let mut m = opened();
    m.seek(130.0);
    m.mark_in();
    let run = m.preview.as_ref().unwrap();
    assert!(!run.plan.edge_only, "中ほどをまだ見ていないので全編を流す");
    assert_eq!(run.plan.spans.len(), 1);
}

#[test]
fn user_seek_interrupts_and_enter_resumes() {
    let mut m = opened();
    let mut sim = SimPlayer::default();
    drive(&mut m, &mut sim, PREVIEW_DELAY_MS + 5000.0);
    assert!(m.preview.is_some());
    m.seek(100.0);
    assert!(m.preview.is_none(), "利用者のシークで止まる");
    drive(&mut m, &mut sim, 10.0);
    assert!(!sim.playing, "確認再生を止めたらプレーヤーも止まる");
    assert_eq!(m.status_text(), "再生して確かめます");
    assert!(!m.can_save());
    // コマ送りでも止まる。
    m.key(Key::Enter);
    assert!(m.preview.is_some(), "Enter で始め直す");
    m.key(Key::Right { shift: false });
    assert!(m.preview.is_none());
    m.key(Key::Enter);
    review_to_end(&mut m, &mut sim);
    assert!(m.can_save());
    m.key(Key::Space);
    drive(&mut m, &mut sim, 500.0);
    m.seek(10.0);
    assert!(m.can_save(), "済んだ確認は範囲を変えるまで保つ");
}

#[test]
fn jump_during_review_is_not_confirmed() {
    let mut m = opened();
    let mut sim = SimPlayer::default();
    drive(&mut m, &mut sim, PREVIEW_DELAY_MS + 15000.0);
    assert_eq!(m.status_text(), "中ほどを再生中");
    // プレーヤーが（利用者の操作を経ずに）先へ飛んだ。
    sim.seek(175.0);
    drive(&mut m, &mut sim, 100.0);
    assert!(m.preview.is_none());
    assert!(!m.can_save(), "飛ばした確認は済みにしない");
    assert_eq!(m.status_text(), "再生して確かめます");
    assert_eq!(
        m.toast.as_ref().unwrap().text,
        "再生が飛んだので確認は済んでいません"
    );
}

#[test]
fn volume_applies_during_review() {
    let mut m = opened();
    let mut sim = SimPlayer::default();
    drive(&mut m, &mut sim, PREVIEW_DELAY_MS + 1000.0);
    m.key(Key::M);
    m.key(Key::Up);
    assert!(m.preview.is_some(), "音量は確認再生を止めない");
    let fx = m.take_effects();
    assert!(fx.iter().any(|e| matches!(e, Effect::Volume { .. })));
}

#[test]
fn editing_after_confirmation_requires_new_check() {
    let mut m = opened();
    finish_preview(&mut m);
    assert!(m.can_save());
    m.preset(Preset::Last(30));
    assert!(!m.can_save(), "範囲を変えたら確認し直し");
    assert_eq!(m.rec().unwrap().ranges, vec![Range::new(149.0, 179.0)]);
    assert!(m.manual);
    let run = m.preview.as_ref().expect("確認再生が始まる");
    assert!(!run.plan.edge_only, "範囲そのものが変わった: 3 段すべて");
    finish_preview(&mut m);
    assert!(m.can_save());
}

#[test]
fn playing_after_confirmation_keeps_it() {
    let mut m = opened();
    finish_preview(&mut m);
    m.toggle_play();
    assert!(m.playing);
    m.seek(10.0);
    assert!(m.can_save(), "再生・シークでは確認は消えない");
}

#[test]
fn play_before_confirmation_restarts_check() {
    let mut m = opened();
    m.toggle_play();
    assert!(m.preview.is_some());
    assert!(!m.playing);
    m.toggle_play();
    assert!(m.preview.is_none(), "確認再生中の Space は止める");
    assert_eq!(m.status_text(), "再生して確かめます");
}

#[test]
fn save_emits_export_and_goes_next() {
    let mut m = opened();
    finish_preview(&mut m);
    m.take_effects();
    assert!(m.save_next());
    let fx = m.take_effects();
    let export = fx.iter().find_map(|e| match e {
        Effect::Export {
            path,
            ranges,
            from_suggestion,
        } => Some((path.clone(), ranges.clone(), *from_suggestion)),
        _ => None,
    });
    let (path, ranges, from_sug) = export.expect("保存の作用");
    assert!(path.to_string_lossy().contains("15-19-02"));
    assert_eq!(ranges.len(), 1);
    assert!(from_sug, "提案をそのまま確かめた");
    assert_eq!(m.recs[3].status, RecStatus::Exporting);
    assert_eq!(m.cur, Some(4), "次のこれからへ");
    assert!(
        m.toast
            .as_ref()
            .is_none_or(|t| !t.text.starts_with("保存しました")),
        "完了前に成功の通知を出さない"
    );
}

fn exports(m: &mut Model) -> usize {
    m.take_effects()
        .iter()
        .filter(|e| matches!(e, Effect::Export { .. }))
        .count()
}

#[test]
fn booked_save_waits_for_the_whole_review() {
    let mut m = opened();
    let first = m.cur;
    m.press_save();
    assert!(m.save_state().booked && !m.can_save());
    assert_eq!(exports(&mut m), 0, "確認前には保存しない");
    assert_eq!(m.cur, first);
    // 確認が終わった瞬間に次の録画へ移るので、移るまで流す。
    let mut sim = SimPlayer::default();
    sim.seek(m.t);
    while m.cur == first {
        assert!(!m.can_save(), "確認が済めばその場で保存する");
        drive(&mut m, &mut sim, 100.0);
        assert!(m.now_ms < 600_000.0, "確認が終わると保存して次へ進む");
    }
    assert!(!m.save_state().booked);
    assert_eq!(
        m.recs[first.unwrap()].status,
        RecStatus::Exporting,
        "予約した録画を保存した"
    );
}

#[test]
fn booked_save_is_dropped_by_cancel_edit_and_seek() {
    type Change = fn(&mut Model);
    let changes: [Change; 5] = [
        |m| m.press_save(),
        |m| m.lengthen(5.0),
        |m| m.seek(3.0),
        |m| m.toggle_play(),
        |m| {
            // どの口を通っても、予約時と違う範囲は保存しない。
            let r = m.rec_mut().unwrap();
            r.ranges[0].s -= 1.0;
            m.confirmed = m.rec().unwrap().ranges.clone();
        },
    ];
    for change in changes {
        let mut m = opened();
        m.press_save();
        m.tick(PREVIEW_DELAY_MS + 1.0, None);
        assert!(m.save_state().booked);
        change(&mut m);
        m.tick(m.now_ms + 16.0, None);
        assert!(!m.save_state().booked);
        assert_eq!(exports(&mut m), 0);
    }
}

#[test]
fn lengthen_moves_only_the_start_and_requires_a_new_check() {
    let mut m = opened();
    finish_preview(&mut m);
    let before = m.rec().unwrap().ranges[0];
    m.lengthen(5.0);
    let after = m.rec().unwrap().ranges[0];
    assert_eq!((after.s, after.e), (before.s - 5.0, before.e));
    assert!(m.manual && !m.can_save());
    m.lengthen(-5.0);
    assert_eq!(m.rec().unwrap().ranges[0], before);
    for _ in 0..200 {
        m.lengthen(-5.0);
    }
    let r = m.rec().unwrap().ranges[0];
    assert!(r.s < r.e, "短くしても空にならない");
}

#[test]
fn shorten_moves_even_when_keyframes_are_sparse() {
    let mut m = opened();
    let d = m.dur();
    m.boundaries = (0..)
        .map(|i| i as f64 * 12.0)
        .take_while(|t| *t < d)
        .collect();
    m.rec_mut().unwrap().ranges[0].s = 120.0;
    m.lengthen(-5.0);
    assert_eq!(m.rec().unwrap().ranges[0].s, 132.0);
}

#[test]
fn last_save_goes_to_tidy() {
    let mut m = opened();
    for _ in 0..4 {
        finish_preview(&mut m);
        assert!(m.save_next());
    }
    assert_eq!(m.screen, Screen::Tidy);
    assert_eq!(
        m.toast.as_ref().unwrap().text,
        "すべてのリプレイを確かめました"
    );
}

#[test]
fn live_recording_cannot_be_opened() {
    let mut m = opened();
    m.open(7);
    assert_eq!(m.cur, Some(3));
    assert_eq!(m.toast.as_ref().unwrap().text, "録画が終わってから開けます");
}

#[test]
fn saved_recording_opens_ready_and_locked() {
    let mut m = opened();
    m.open(0);
    assert!(m.is_confirmed());
    assert_eq!(m.status_text(), "保存済み");
    let before = m.rec().unwrap().ranges.clone();
    m.preset(Preset::Last(60));
    m.add_range();
    m.mark_in();
    assert_eq!(m.rec().unwrap().ranges, before, "保存済みは動かない");
    // 端のつまみも出ない。
    let x = m.x_of(before[0].s, 1000.0);
    assert_eq!(m.hit_test(x - 4.0, 40.0, 1000.0), Hit::Empty);
    // 再保存は確認し直し。
    m.reopen();
    assert_eq!(m.rec().unwrap().status, RecStatus::Todo);
    assert!(!m.can_save());
    finish_preview(&mut m);
    assert!(m.can_save());
}

#[test]
fn enter_on_saved_goes_next() {
    let mut m = opened();
    m.open(0);
    m.key(Key::Enter);
    assert_eq!(m.cur, Some(3));
}

#[test]
fn touching_handle_without_change_stays_non_manual() {
    // 監査 ux#15: つまみに触れただけ・元に戻しただけでは「手で調整」にしない。
    let mut m = opened();
    finish_preview(&mut m);
    assert!(m.can_save(), "確かめ済み");
    let w = 1790.0;
    let r = m.rec().unwrap().ranges[0];
    let xs = m.x_of(r.s, w);
    m.pointer_down(xs - 4.0, 40.0, w);
    assert!(matches!(m.drag, Some(Drag::Edge { left: true, .. })));
    m.pointer_move(xs + 1.0, w); // 141.1 秒 — 吸着すると同じ 141.0
    assert_eq!(
        m.rec().unwrap().ranges[0],
        r,
        "吸着のバケツ内では変わらない"
    );
    m.pointer_up();
    assert!(!m.manual, "触れただけでは手で調整にしない");
    assert!(m.can_save(), "確かめた状態も保たれる");
}

#[test]
fn handle_drag_stops_playback_only_when_edge_changes() {
    // 監査 ux#15: 押下では止めず、吸着後の端が初めて変わった時点で止める。
    let mut m = opened();
    finish_preview(&mut m);
    m.toggle_play();
    assert!(m.playing);
    let w = 1790.0;
    let r = m.rec().unwrap().ranges[0];
    let xs = m.x_of(r.s, w);
    m.pointer_down(xs - 4.0, 40.0, w);
    assert!(m.playing, "押しただけでは止まらない");
    m.pointer_move(xs + 1.0, w); // 吸着すると同じ — まだ変わらない
    assert!(m.playing, "変わっていなければ止まらない");
    m.pointer_move(xs + 15.0, w); // 142.5 秒 — 吸着で 142.0 へ変わる
    assert!(!m.playing, "変わった時点で止まる");
    m.pointer_up();
}

#[test]
fn mark_in_at_same_snapped_start_keeps_confirmation() {
    // 監査 ux#15: I / O にも同じ比較を使う。変わらない操作は手動扱いにしない。
    let mut m = opened();
    finish_preview(&mut m);
    assert!(m.can_save());
    let r = m.rec().unwrap().ranges[0];
    m.seek(r.s);
    m.mark_in();
    assert!(!m.manual, "変わらない I は手動扱いにしない");
    assert!(m.can_save(), "確かめた状態は保たれる");
    assert_eq!(m.rec().unwrap().ranges[0], r);
}

#[test]
fn tab_switch_stops_confirmation_playback() {
    // 監査 ux#14: 手動の範囲切替では確認再生とその予約を止める。
    let mut m = opened();
    finish_preview(&mut m);
    m.seek(40.0);
    m.add_range();
    assert!(m.preview.is_some(), "足した範囲の確認再生が走る");
    m.cycle_range(false);
    assert!(m.preview.is_none(), "手動の切替で確認再生は止まる");
    assert!(m.preview_at.is_none(), "予約も止まる");
    let sel = m.rec().unwrap().sel;
    let s = m.rec().unwrap().ranges[sel].s;
    assert!((m.t - s).abs() < 1e-6, "切替先の先頭へ移る");
}

#[test]
fn clicking_other_range_stops_confirmation_playback() {
    // 監査 ux#14: 別の枠を押す切替でも確認再生を止める。
    let mut m = opened();
    finish_preview(&mut m);
    m.seek(40.0);
    m.add_range();
    assert!(m.preview.is_some());
    // 選んでいない方の範囲の本体を押す。
    let w = 1790.0;
    let sel = m.rec().unwrap().sel;
    let other = m.rec().unwrap().ranges[1 - sel];
    let mid = m.x_of((other.s + other.e) / 2.0, w);
    m.pointer_down(mid, 40.0, w);
    assert!(m.preview.is_none(), "別の枠への切替で確認再生は止まる");
    m.pointer_up();
}

#[test]
fn edge_drag_snaps_and_respects_min_len() {
    let mut m = opened();
    m.boundaries = (0..=179).map(|s| s as f64).collect();
    let w = 1790.0; // 1 秒 = 10px
    let r = m.rec().unwrap().ranges[0];
    let xs = m.x_of(r.s, w);
    m.pointer_down(xs - 4.0, 40.0, w);
    assert!(matches!(m.drag, Some(Drag::Edge { left: true, .. })));
    m.pointer_move(1305.5, w); // 130.55 秒
    assert_eq!(m.rec().unwrap().ranges[0].s, 130.0, "始まりは手前の境界へ");
    m.pointer_move(1785.0, w); // 終わりの直前まで
    assert_eq!(
        m.rec().unwrap().ranges[0].s,
        178.0,
        "最短は安全境界 1 区間（終わりの手前の境界）で止まる"
    );
    m.pointer_up();
    assert!(m.manual);
    assert!(m.preview.is_some(), "離すと確認再生");
}

#[test]
fn snap_uses_index_boundaries() {
    let mut m = opened();
    m.boundaries = vec![0.0, 2.0, 4.0, 6.0];
    assert_eq!(m.snap_in(5.9), 4.0);
    assert_eq!(m.snap_out(4.1), 6.0);
    assert_eq!(m.snap_out(170.0), 179.0, "最後の境界より後は録画の末尾");
    m.boundaries.clear();
    assert_eq!(m.snap_in(5.9), 5.0, "索引が無い間は 1 秒刻み");
}

#[test]
fn body_drag_has_threshold_and_keeps_length() {
    let mut m = opened();
    m.boundaries = (0..=179).map(|s| s as f64).collect();
    m.preset(Preset::Last(60));
    finish_preview(&mut m);
    // 範囲を前へずらしておく（119..179 → 末尾から離す）。
    let w = 1790.0;
    let r0 = m.rec().unwrap().ranges[0];
    let mid = m.x_of((r0.s + r0.e) / 2.0, w);
    m.pointer_down(mid, 40.0, w);
    m.pointer_move(mid + 2.0, w);
    assert_eq!(m.rec().unwrap().ranges[0], r0, "3px 未満は動かない");
    assert!(m.can_save(), "動かしていなければ確認は保たれる");
    m.pointer_move(mid - 300.0, w); // 30 秒前へ
    let r1 = m.rec().unwrap().ranges[0];
    assert_eq!(r1.s, r0.s - 30.0);
    assert!((r1.len() - r0.len()).abs() < 1.0 + 1e-9);
    m.pointer_up();
    assert!(!m.can_save());
}

#[test]
fn ranges_never_overlap() {
    let mut m = opened();
    m.boundaries = (0..=179).map(|s| s as f64).collect();
    m.seek(40.0);
    m.add_range();
    let rs = m.rec().unwrap().ranges.clone();
    assert_eq!(rs.len(), 2);
    assert_eq!(rs[0], Range::new(33.0, 48.0));
    assert_eq!(m.rec().unwrap().sel, 0, "足した範囲を選ぶ");
    // 足した範囲の終わりを後ろの範囲へぶつける。
    let w = 1790.0;
    let xe = m.x_of(48.0, w);
    m.pointer_down(xe + 4.0, 40.0, w);
    m.pointer_move(1700.0, w);
    let rs = m.rec().unwrap().ranges.clone();
    assert!(rs[0].e <= rs[1].s, "{rs:?}");
    assert_eq!(rs[0].e, 141.0, "隣の範囲で止まる");
    m.pointer_up();
    // 本体を動かしても越えない。
    let mid = m.x_of((rs[0].s + rs[0].e) / 2.0, w);
    m.pointer_down(mid, 40.0, w);
    m.pointer_move(mid + 900.0, w);
    let rs = m.rec().unwrap().ranges.clone();
    assert!(rs[0].e <= rs[1].s && rs[0].s >= 0.0, "{rs:?}");
    m.pointer_up();
    // 範囲の中で足すと空きへ置かれる。
    m.seek(150.0);
    m.add_range();
    let rs = m.rec().unwrap().ranges.clone();
    for a in 0..rs.len() {
        for b in a + 1..rs.len() {
            assert!(rs[a].e <= rs[b].s, "重なり: {rs:?}");
        }
    }
}

#[test]
fn add_range_without_space_toasts() {
    let mut m = opened();
    let d = m.dur();
    m.rec_mut().unwrap().ranges = vec![Range::new(0.0, d)];
    m.add_range();
    assert_eq!(m.rec().unwrap().ranges.len(), 1);
    assert_eq!(m.toast.as_ref().unwrap().text, "足せる空きがありません");
}

#[test]
fn multi_ranges_tab_remove_and_learning_chip() {
    let mut m = opened();
    m.seek(40.0);
    m.add_range();
    let v = m.verdict().unwrap();
    assert!(matches!(v.headline, Headline::Multi { count: 2, .. }));
    assert_eq!(
        v.chip,
        Some(Chip::Warn("複数の範囲・学習には使いません".into()))
    );
    assert!(v.span.starts_with("範囲 1："));
    m.key(Key::Tab { shift: false });
    assert_eq!(m.rec().unwrap().sel, 1);
    m.key(Key::Tab { shift: true });
    assert_eq!(m.rec().unwrap().sel, 0);
    m.key(Key::Delete);
    assert_eq!(m.rec().unwrap().ranges.len(), 1);
    assert_eq!(m.toast.as_ref().unwrap().text, "範囲を外しました");
    m.key(Key::Delete);
    assert_eq!(m.rec().unwrap().ranges.len(), 1, "最後の 1 つは外せない");
}

#[test]
fn multi_save_is_not_from_suggestion() {
    let mut m = opened();
    m.seek(40.0);
    m.add_range();
    finish_preview(&mut m);
    m.take_effects();
    assert!(m.save_next());
    let fx = m.take_effects();
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Export {
            from_suggestion: false,
            ranges,
            ..
        } if ranges.len() == 2
    )));
    assert!(
        m.toast
            .as_ref()
            .is_none_or(|t| !t.text.contains("学習には使いません")),
        "完了前は学習の通知を出さない"
    );
}

#[test]
fn presets_and_pressed_state() {
    let mut m = opened();
    assert!(m.preset_on(Preset::Suggestion));
    assert!(!m.preset_on(Preset::Last(30)));
    m.preset(Preset::Last(30));
    assert!(m.preset_on(Preset::Last(30)));
    assert!(!m.preset_on(Preset::Suggestion));
    assert_eq!(
        m.verdict().unwrap().chip,
        Some(Chip::Plain("手で調整".into()))
    );
    m.preset(Preset::Suggestion);
    assert!(m.preset_on(Preset::Suggestion));
    assert!(!m.manual);
    assert!(matches!(
        m.verdict().unwrap().headline,
        Headline::Tail { secs: 38 }
    ));
}

#[test]
fn in_out_keys() {
    let mut m = opened();
    m.boundaries = (0..=179).map(|s| s as f64).collect();
    m.seek(120.4);
    m.key(Key::I);
    assert_eq!(m.rec().unwrap().ranges[0].s, 120.0);
    m.seek(170.2);
    m.key(Key::O);
    assert_eq!(m.rec().unwrap().ranges[0].e, 171.0);
    assert!(matches!(
        m.verdict().unwrap().headline,
        Headline::Plain { secs: 51 }
    ));
    // O を始まりより前にしても最短は境界 1 区間（120 の次の境界 121）。
    m.seek(100.0);
    m.key(Key::O);
    let r = m.rec().unwrap().ranges[0];
    assert_eq!(r, Range::new(120.0, 121.0), "{r:?}");
}

#[test]
fn volume_keys_and_effects() {
    let mut m = opened();
    m.key(Key::Up);
    assert_eq!(m.vol, 50);
    m.key(Key::M);
    assert!(m.muted);
    assert_eq!(m.toast.as_ref().unwrap().text, "消音しました");
    m.key(Key::M);
    assert_eq!(m.toast.as_ref().unwrap().text, "音量 50%");
    for _ in 0..20 {
        m.key(Key::Down);
    }
    assert_eq!(m.vol, 0);
    let fx = m.take_effects();
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::Volume {
            percent: 0,
            muted: false
        }
    )));
}

#[test]
fn frame_step_and_skip() {
    let mut m = opened();
    let t0 = m.t;
    m.key(Key::Right { shift: false });
    assert!((m.t - t0 - 1.0 / 240.0).abs() < 1e-9);
    m.key(Key::Left { shift: true });
    assert!((m.t - (t0 + 1.0 / 240.0 - 1.0)).abs() < 1e-9);
    m.key(Key::N);
    assert_eq!(m.cur, Some(4));
    assert_eq!(m.toast.as_ref().unwrap().text, "スキップしました");
}

#[test]
fn tidy_delete_gate() {
    let mut m = opened();
    m.enter_tidy();
    assert_eq!(m.tidy_rows(), vec![0, 1, 2]);
    assert_eq!(m.tidy_ready(), vec![0, 1], "確認中は除く");
    assert_eq!(m.tidy_blocked(), 1);
    assert!(!m.can_delete(), "盛り上がりが未確認");
    assert!(!m.tidy_delete());
    assert!(
        m.take_effects()
            .iter()
            .all(|e| !matches!(e, Effect::Delete(_)))
    );
    m.tidy_dismiss(1);
    assert!(m.can_delete());
    assert!(m.tidy_delete());
    let fx = m.take_effects();
    let del = fx.iter().find_map(|e| match e {
        Effect::Delete(p) => Some(p.clone()),
        _ => None,
    });
    let del = del.unwrap();
    assert_eq!(del.len(), 2, "強検証済みの 2 本だけ");
    assert!(
        del.iter().all(|(_, generation)| *generation == 1),
        "見せた世代を渡す"
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::DismissAttention { at, .. } if *at == 62.0))
    );
}

#[test]
fn tidy_look_opens_scene() {
    let mut m = opened();
    m.enter_tidy();
    m.tidy_look(1);
    assert_eq!(m.screen, Screen::Review);
    assert_eq!(m.cur, Some(1));
    assert_eq!(m.t, 62.0);
}

#[test]
fn look_then_reopen_pauses_at_scene_until_enter() {
    // 監査 ux#10: 「見る」から再編集に入ったときは候補位置に止まる。
    let mut m = opened();
    m.enter_tidy();
    m.tidy_look(1);
    assert_eq!(m.t, 62.0);
    assert!(
        m.toast
            .as_ref()
            .unwrap()
            .text
            .contains("もう一度保存し直す"),
        "直し方を案内する: {}",
        m.toast.as_ref().unwrap().text
    );
    m.take_effects();
    m.reopen();
    assert_eq!(m.t, 62.0, "候補の場面に止まる");
    assert!(m.preview_at.is_none(), "自動再生で場面から離さない");
    assert!(m.preview.is_none());
    // Enter で確認再生が始まる。
    let d = m.dur();
    m.set_index((0..=d.floor() as i64).map(|v| v as f64).collect());
    m.key(Key::Enter);
    assert!(
        m.preview.is_some() || m.preview_at.is_some(),
        "Enter で確認再生が始まる"
    );
}

#[test]
fn plain_reopen_still_autoplays_review() {
    // 「見る」を通らない通常の再保存は従来どおり自動再生する（監査 ux#10）。
    let mut m = opened();
    m.open(0);
    m.take_effects();
    m.reopen();
    assert!(
        m.preview_at.is_some(),
        "通常の再保存は確認再生を自動で始める"
    );
}

#[test]
fn nothing_verified_means_no_delete() {
    let mut m = opened();
    for r in m.recs.iter_mut() {
        r.verified = false;
    }
    m.enter_tidy();
    m.tidy_dismiss(1);
    assert!(!m.can_delete());
    assert_eq!(m.verified_summary().0, 0);
}

#[test]
fn sidebar_groups_and_progress() {
    let m = opened();
    assert_eq!(m.todo_indices(), vec![3, 4, 5, 6, 7], "これから + 録画中");
    assert_eq!(m.saved_indices(), vec![0, 1, 2]);
    assert_eq!(m.progress(), (3, 7));
    assert_eq!(m.recs[3].short_name(), "15:19:02");
    assert_eq!(m.recs[3].title(), "Replay 2026-11-07 15-19-02");
}

#[test]
fn same_name_replacement_drops_status_and_review() {
    for (size_delta, time_delta) in [(1, 0), (0, 1)] {
        let mut m = opened();
        m.key(Key::Lengthen(5));
        finish_preview(&mut m);
        assert!(m.can_save());
        let mut replacement = sample().recs[m.cur.unwrap()].clone();
        replacement.size += size_delta;
        replacement.last_write_ticks += time_delta;
        m.rec_mut().unwrap().status = RecStatus::Saved;
        m.take_effects();
        m.set_recs(vec![replacement]);
        assert_eq!(m.rec().unwrap().status, RecStatus::Todo);
        assert!(!m.ready && !m.can_save() && m.undo.is_empty());
        assert!(m.confirmed.is_empty());
        assert!(
            m.take_effects()
                .iter()
                .any(|e| matches!(e, Effect::Open(_)))
        );
    }
}

#[test]
fn undo_after_last_edit_restores_hold_or_requests_untrash() {
    for key in [Key::Hold, Key::Discard] {
        let mut m = opened();
        m.end_with_summary();
        m.recs.truncate(m.cur.unwrap() + 1);
        m.key(Key::Lengthen(5));
        assert!(!m.undo.is_empty());
        let edit = m.snap();
        m.key(key);
        assert_eq!(m.screen, Screen::Tidy);
        m.take_effects();
        m.key(Key::Undo);
        if key == Key::Discard {
            assert!(matches!(m.take_effects().as_slice(), [Effect::Untrash(_)]));
        } else {
            assert_eq!(m.screen, Screen::Review);
            assert_eq!(m.snap(), edit);
        }
    }
}

#[test]
fn undo_hold_never_applies_edits_to_a_replacement() {
    let mut m = opened();
    let first = m.cur.unwrap();
    m.key(Key::Lengthen(5));
    m.key(Key::Hold);
    let mut fresh = sample().recs;
    fresh[first].last_write_ticks += 1;
    m.set_recs(fresh);
    m.take_effects();
    m.key(Key::Undo);
    assert!(m.take_effects().is_empty());
    assert_ne!(m.cur, Some(first));
    assert_eq!(m.recs[first].status, RecStatus::Todo);
    assert!(m.recs[first].ranges.is_empty());
}

#[test]
fn undo_hold_keeps_manual_edit_through_index_and_late_suggestion() {
    let mut m = opened();
    m.key(Key::Lengthen(5));
    let edit = m.snap();
    let path = m.rec().unwrap().path.clone();
    m.key(Key::Hold);
    m.key(Key::TakeBack);
    m.set_index(vec![0., 60., 120.]);
    m.set_suggestion(&path, Some((Range::new(60., m.dur()), "別の提案".into())));
    assert_eq!(m.snap(), edit);
    assert!(!m.can_save());
}

#[test]
fn set_recs_keeps_local_progress() {
    let mut m = opened();
    finish_preview(&mut m);
    m.save_next();
    let mut fresh = sample().recs;
    fresh[3].status = RecStatus::Todo; // Backend がまだ知らない
    m.set_recs(fresh);
    assert_eq!(m.recs[3].status, RecStatus::Exporting);
    assert_eq!(m.cur, Some(4));
}

#[test]
fn hit_test_regions() {
    let m = opened();
    let w = 1790.0;
    let r = m.rec().unwrap().ranges[0];
    let (xs, xe) = (m.x_of(r.s, w), m.x_of(r.e, w));
    assert_eq!(m.hit_test(xs - 6.0, 40.0, w), Hit::Handle { left: true });
    assert_eq!(m.hit_test(xe + 6.0, 40.0, w), Hit::Handle { left: false });
    assert_eq!(m.hit_test((xs + xe) / 2.0, 40.0, w), Hit::Body(0));
    assert_eq!(m.hit_test(100.0, 40.0, w), Hit::Empty);
    assert_eq!(
        m.hit_test((xs + xe) / 2.0, 90.0, w),
        Hit::Empty,
        "波形はシーク"
    );
}

#[test]
fn toast_expires() {
    let mut m = opened();
    m.toast("x");
    m.tick(m.now_ms + TOAST_MS + 1.0, None);
    assert!(m.toast.is_none());
}

#[test]
fn min_len_follows_coarse_boundaries() {
    let mut m = opened();
    // 2 秒ごとのキーフレームの素材: 最短は 2 秒（境界 1 区間）。
    m.boundaries = (0..=89).map(|s| s as f64 * 2.0).collect();
    m.seek(150.0);
    m.key(Key::I);
    m.seek(178.9);
    m.key(Key::I);
    let r = m.rec().unwrap().ranges[0];
    assert_eq!(r.s, 178.0, "終わり（録画の末尾 179）の手前の境界");
    assert!(r.len() > 0.0);
}

#[test]
fn preset_pressed_with_coarse_keyframes() {
    let mut m = opened();
    // OBS の 2 秒ごとのキーフレーム: 「最後の 30 秒」は 32 秒前（147 が無いので 146）に吸着する。
    m.boundaries = (0..90).map(|s| s as f64 * 2.0).collect();
    m.preset(Preset::Last(30));
    let r = m.rec().unwrap().ranges[0];
    assert_eq!(r.s, 148.0);
    assert!(m.preset_on(Preset::Last(30)), "吸着しても押下に見える");
    assert!(!m.preset_on(Preset::Last(60)));
}

#[test]
fn undo_redo_range_edits() {
    let mut m = opened();
    let r0 = m.rec().unwrap().ranges.clone();
    m.preset(Preset::Last(60));
    let r1 = m.rec().unwrap().ranges.clone();
    m.seek(40.0);
    m.add_range();
    assert_eq!(m.rec().unwrap().ranges.len(), 2);
    m.key(Key::Undo);
    assert_eq!(m.rec().unwrap().ranges, r1);
    assert!(m.preview.is_some(), "戻したら確認し直し");
    m.key(Key::Undo);
    assert_eq!(m.rec().unwrap().ranges, r0);
    assert!(!m.manual, "提案のままに戻る");
    m.key(Key::Undo);
    assert_eq!(m.rec().unwrap().ranges, r0, "それ以上は戻らない");
    m.key(Key::Redo);
    assert_eq!(m.rec().unwrap().ranges, r1);
    m.key(Key::Redo);
    assert_eq!(m.rec().unwrap().ranges.len(), 2);
    // 新しい編集でやり直しは消える。
    m.key(Key::Undo);
    m.preset(Preset::Last(30));
    assert!(m.redo.is_empty());
    // 録画を移ると履歴は消える。
    m.go_next();
    assert!(m.undo.is_empty() && m.redo.is_empty());
}

#[test]
fn undo_keeps_at_most_fifty_steps_and_ignores_unmoved_drag() {
    let mut m = opened();
    let w = 1790.0;
    for i in 0..60 {
        m.preset(if i % 2 == 0 {
            Preset::Last(60)
        } else {
            Preset::Last(30)
        });
    }
    assert_eq!(m.undo.len(), UNDO_LIMIT);
    let before = m.undo.len();
    // 押しただけ（3px 未満）の枠は段に積まない。
    let r = m.rec().unwrap().ranges[0];
    let mid = m.x_of((r.s + r.e) / 2.0, w);
    m.pointer_down(mid, 40.0, w);
    m.pointer_up();
    assert_eq!(m.undo.len(), before);
}

#[test]
fn preparing_until_index_and_waits_for_suggestion() {
    let mut m = sample();
    m.start();
    assert!(!m.ready);
    assert_eq!(m.status_text(), "準備しています");
    m.sug_pending = true;
    // 400ms たっても索引が無ければ確認再生は始まらない。
    m.tick(m.now_ms + PREVIEW_DELAY_MS + 1.0, None);
    assert!(m.preview.is_none());
    assert!(!m.can_save());
    let w = 1790.0;
    assert_eq!(m.hit_test(1500.0, 40.0, w), Hit::Empty, "枠を出さない");
    m.set_index((0..=179).map(|s| s as f64).collect());
    m.tick(m.now_ms + 10.0, None);
    assert!(m.preview.is_none(), "提案を少し待つ");
    m.tick(m.now_ms + SUGGESTION_WAIT_MS + 1.0, None);
    assert!(m.preview.is_some(), "待ちきれなければ始める（fail-open）");
}

#[test]
fn late_suggestion_replaces_untouched_default() {
    let mut m = sample();
    m.recs[3].sug = None;
    m.recs[3].conf = None;
    m.start();
    m.sug_pending = true;
    m.set_index((0..=179).map(|s| s as f64).collect());
    assert_eq!(
        m.rec().unwrap().ranges,
        vec![Range::new(149.0, 179.0)],
        "提案が無い間は最後の 30 秒"
    );
    let path = m.rec().unwrap().path.clone();
    m.set_suggestion(
        &path,
        Some((Range::new(130.0, 179.0), "いつもの切り方に近い".into())),
    );
    assert_eq!(m.rec().unwrap().ranges, vec![Range::new(130.0, 179.0)]);
    assert!(!m.sug_pending);
    assert!(m.preset_on(Preset::Suggestion));
    // 手で触ったあとに届いた提案では置き換えない。
    m.preset(Preset::Last(60));
    m.set_suggestion(&path, Some((Range::new(100.0, 179.0), "x".into())));
    assert_eq!(m.rec().unwrap().ranges, vec![Range::new(119.0, 179.0)]);
}

#[test]
fn last_skip_keeps_skip_toast_instead_of_all_reviewed() {
    // 監査 ux#6: 1 本だけの録画を確認前にスキップしても全件確認とは言わない。
    let mut m = opened();
    for _ in 0..4 {
        m.key(Key::N);
    }
    assert_eq!(m.screen, Screen::Tidy);
    assert_eq!(m.toast.as_ref().unwrap().text, "スキップしました");
}

#[test]
fn completion_with_failed_recording_shows_failure_count() {
    // 監査 ux#6: 保存できなかった録画が残るときは件数を示す。
    let mut m = opened();
    m.recs[4].status = RecStatus::Failed;
    for _ in 0..3 {
        m.key(Key::N);
    }
    assert_eq!(m.screen, Screen::Tidy);
    assert_eq!(
        m.toast.as_ref().unwrap().text,
        "保存できなかった録画が 1 本あります"
    );
}

#[test]
fn skip_marks_and_keeps_in_todo_tail() {
    let mut m = opened();
    let path = m.rec().unwrap().path.clone();
    m.key(Key::N);
    assert_eq!(m.recs[3].status, RecStatus::Skipped);
    assert!(m.take_effects().contains(&Effect::Skip(path)));
    let todo = m.todo_indices();
    assert_eq!(todo, vec![4, 5, 6, 3, 7], "スキップは末尾、録画中はその後");
    assert_eq!(m.cur, Some(4));
    // スキップした録画も開けば保存できる。
    m.open(3);
    finish_preview(&mut m);
    assert!(m.can_save());
}

#[test]
fn trash_press_arms_then_executes_and_advances() {
    let mut m = opened();
    let first = m.rec().unwrap().path.clone();
    // 1 度目は確定待ちになるだけ。録画も作用も変わらない。
    m.trash_press();
    assert!(m.trash_is_armed());
    assert!(m.take_effects().is_empty());
    assert_eq!(m.rec().unwrap().path, first);
    // 確定待ちの期限が起こしに載る（切れたらボタンを戻すため）。
    assert!(m.next_deadline_ms().is_some());
    // 2 度目で実行: 削除済みにして Trash を出し、次へ進む。
    m.trash_press();
    assert!(!m.trash_is_armed());
    assert!(m.take_effects().contains(&Effect::Trash(first.clone())));
    assert_ne!(m.rec().unwrap().path, first);
    assert_eq!(
        m.recs.iter().find(|r| r.path == first).unwrap().status,
        RecStatus::Deleted
    );
}

#[test]
fn trash_arm_expires_and_rearms() {
    let mut m = opened();
    m.trash_press();
    assert!(m.trash_is_armed());
    m.tick(m.now_ms + TRASH_ARM_MS + 1.0, None);
    assert!(!m.trash_is_armed(), "期限が切れれば確定待ちは解ける");
    // 期限切れのあとの押下は実行ではなくもう一度確定待ち。
    m.take_effects();
    m.trash_press();
    assert!(m.trash_is_armed());
    assert!(m.take_effects().is_empty());
}

#[test]
fn trash_arm_clears_on_navigation_escape_and_tidy() {
    // 監査 ux#12: 4 秒以内でも、選択変更・Esc・片付けへの移動で 1 回目を取り消す。
    let mut m = opened();
    let cur = m.cur.unwrap();
    m.trash_press();
    assert!(m.trash_is_armed());
    // 別の行へ移って戻ると確定待ちは解けている。
    m.open(cur + 1);
    assert!(!m.trash_is_armed(), "選択の変更で取り消す");
    m.open(cur);
    m.take_effects();
    m.trash_press();
    assert!(m.trash_is_armed(), "戻ってからの 1 回目は確定待ち");
    assert!(
        !m.take_effects()
            .iter()
            .any(|e| matches!(e, Effect::Trash(_))),
        "実行はされない"
    );
    // Esc で取り消す。
    m.key(Key::Escape);
    assert!(!m.trash_is_armed(), "Esc で取り消す");
    m.trash_press();
    assert!(m.trash_is_armed());
    // 片付けへの移動で取り消す。
    m.enter_tidy();
    assert!(!m.trash_is_armed(), "片付けへの移動で取り消す");
}

#[test]
fn trash_does_not_fire_for_saved_recording() {
    let mut m = opened();
    m.recs[3].status = RecStatus::Saved;
    m.trash_press();
    assert!(!m.trash_is_armed());
    assert!(m.take_effects().is_empty());
}

#[test]
fn empty_message_distinguishes_reasons() {
    // 監査 ux#7: 開ける録画が無い理由を区別する。
    let mut m = opened();
    m.screen = Screen::Review;
    m.cur = None;
    assert_eq!(m.empty_message(), None, "開ける録画があるときは出さない");
    // フォルダーは選んであるが録画が無い。
    m.recs.clear();
    assert_eq!(m.empty_message(), Some("リプレイがありません"));
    // 一覧の読み取りに失敗した。
    m.list_failed = true;
    assert_eq!(m.empty_message(), Some("フォルダーを開けません"));
    m.list_failed = false;
    // 録画中のものだけある。
    m.recs = vec![Rec {
        path: PathBuf::from(r"D:\obs\live.mp4"),
        file_name: "live.mp4".into(),
        dur: 10.0,
        size: 1,
        last_write_ticks: 1,
        ranges: vec![],
        sel: 0,
        sug: None,
        conf: None,
        status: RecStatus::Live,
        verified: false,
        verification_failed: false,
        delete_error: None,
        save_error: None,
        attention: vec![],
        seed: 1,
        est: None,
        verify_gen: 0,
        reopened: false,
        preparing: false,
    }];
    assert_eq!(m.empty_message(), Some("録画が終わると開けます"));
    // 開いているときは出さない。
    m.cur = Some(0);
    assert_eq!(m.empty_message(), None);
}

#[test]
fn failed_save_restores_attempted_ranges_on_reopen() {
    // 監査 ux#5: 保存に失敗した録画を選び直すと、依頼時点の範囲からやり直せる。
    let mut m = opened();
    m.seek(100.0);
    m.mark_in();
    assert!(m.manual);
    let attempted = m.rec().unwrap().ranges.clone();
    finish_preview(&mut m);
    let idx = m.cur.unwrap();
    assert!(m.save_next());
    // 保存は失敗した（空き不足など）。
    m.recs[idx].status = RecStatus::Failed;
    // 行を選び直す。
    m.open(idx);
    assert_eq!(m.rec().unwrap().ranges, attempted, "依頼時点の範囲へ戻る");
    assert!(m.manual, "手動調整の有無も戻る");
    assert!(!m.can_save(), "復元後は全範囲を確認し直してから保存");
}

#[test]
fn failed_save_restore_is_not_overwritten_by_late_suggestion() {
    // 監査 ux#5: 遅れて届く提案では復元した範囲を上書きしない。
    let mut m = opened();
    let attempted = m.rec().unwrap().ranges.clone();
    finish_preview(&mut m);
    let idx = m.cur.unwrap();
    assert!(m.save_next());
    m.recs[idx].status = RecStatus::Failed;
    m.open(idx);
    assert_eq!(m.rec().unwrap().ranges, attempted);
    // 開いたあとに別の提案が届いても、復元した範囲はそのまま。
    let path = m.rec().unwrap().path.clone();
    m.set_suggestion(&path, Some((Range::new(10.0, 40.0), "別の提案".into())));
    assert_eq!(
        m.rec().unwrap().ranges,
        attempted,
        "遅れた提案で上書きしない"
    );
}

#[test]
fn failed_save_returns_to_todo_and_blocked_recording_cannot_save() {
    let mut m = opened();
    m.recs[4].status = RecStatus::Failed;
    assert!(m.todo_indices().starts_with(&[3, 4]));
    finish_preview(&mut m);
    m.blocked = Some("この録画は保存できない形式です".into());
    assert!(!m.can_save());
    assert!(!m.save_next());
    assert_eq!(m.status_text(), "この録画は保存できません");
    assert_eq!(
        m.toast.as_ref().unwrap().text,
        "この録画は保存できない形式です"
    );
}

#[test]
fn blocked_recording_closes_editing_but_keeps_playback_and_skip() {
    // 監査 ux#22: 形式の理由で保存できない録画では調整できるように見せない。
    // 端の編集・I / O・範囲の追加を閉じ、再生・シーク・スキップは残す。
    let mut m = opened();
    finish_preview(&mut m);
    let before = m.rec().unwrap().ranges.clone();
    m.blocked = Some("この録画は保存できない形式です".into());
    let t0 = m.t;
    m.key(Key::I);
    m.key(Key::O);
    m.key(Key::Plus);
    m.undo();
    assert_eq!(
        m.rec().unwrap().ranges,
        before,
        "保存できない録画では範囲を変えられない"
    );
    m.key(Key::Left { shift: true });
    assert!(m.t < t0, "シークは残す");
    m.key(Key::Space);
    assert!(m.playing, "再生は残す");
    m.key(Key::Space);
    let idx = m.cur.unwrap();
    m.key(Key::N);
    assert_eq!(m.recs[idx].status, RecStatus::Skipped, "スキップは残す");
    // 提案がないだけの録画（blocked ではない）には制限を掛けない。
    let mut m2 = opened();
    finish_preview(&mut m2);
    let n = m2.rec().unwrap().ranges.len();
    m2.key(Key::Plus);
    assert!(
        m2.rec().unwrap().ranges.len() != n || m2.toast.is_some(),
        "制限しない録画では範囲の追加を試せる"
    );
}

#[test]
fn done_toasts_have_check_only_for_completion() {
    let mut m = opened();
    finish_preview(&mut m);
    m.save_next();
    assert!(
        m.toast.as_ref().is_none_or(|t| !t.done),
        "保存の開始は完了の通知にしない"
    );
    m.toast_done("保存しました");
    assert!(m.toast.as_ref().unwrap().done, "完了の通知にはチェック");
    m.key(Key::N);
    assert!(!m.toast.as_ref().unwrap().done, "スキップは案内");
}

#[test]
fn question_toggles_keys_pop() {
    let mut m = opened();
    m.key(Key::Question);
    assert_eq!(m.pop, Some(Pop::Keys));
    m.key(Key::Question);
    assert_eq!(m.pop, None);
    m.toggle_pop(Pop::Learn);
    m.key(Key::Escape);
    assert_eq!(m.pop, None);
}

#[test]
fn reclick_same_row_preserves_edits() {
    let mut m = opened();
    let i = m.cur.unwrap();
    m.t = 150.0;
    m.mark_in();
    let edited = m.rec().unwrap().ranges.clone();
    assert!(m.manual, "I で手で調整したことになる");
    m.take_effects();
    // 同じ行を押し直しても範囲・確認・手動印はそのまま。開き直しの作用も出ない。
    m.open(i);
    assert_eq!(m.rec().unwrap().ranges, edited);
    assert!(m.manual);
    assert!(
        !m.take_effects()
            .contains(&Effect::Open(m.rec().unwrap().path.clone())),
        "同じ行では Effect::Open を出さない"
    );
    // 別の行へ移ってから戻ると通常どおり開き直す（範囲は初期化）。
    let other = (0..m.recs.len())
        .find(|&k| k != i && m.recs[k].status == RecStatus::Todo)
        .unwrap();
    m.open(other);
    m.open(i);
    assert_ne!(
        m.rec().unwrap().ranges,
        edited,
        "移動すると範囲は初期化される"
    );
}

#[test]
fn open_failed_blocks_trash_and_enter_reopens() {
    let mut m = opened();
    m.note_open_failed();
    assert_eq!(m.status_text(), "録画を開けません・Enter で開き直す");
    // ごみ箱移動は閉じる（中身を確かめられない）。
    m.trash_press();
    assert!(!m.trash_is_armed());
    assert!(m.take_effects().is_empty());
    // Enter で開き直す: 失敗状態が解けて Open が出る。
    m.key(Key::Enter);
    assert!(!m.is_open_failed());
    let fx = m.take_effects();
    assert!(
        fx.iter().any(|e| matches!(e, Effect::Open(_))),
        "開き直しで Effect::Open が出る: {fx:?}"
    );
}

#[test]
fn open_failed_does_not_start_review() {
    let mut m = opened();
    m.note_open_failed();
    m.key(Key::Space);
    assert!(m.preview.is_none(), "開けないのに確認再生は始めない");
    assert!(
        m.take_effects()
            .iter()
            .all(|e| !matches!(e, Effect::Play(true)))
    );
}

#[test]
fn put_aside_moves_on_at_once_and_can_be_taken_back() {
    for (key, status) in [
        (Key::Discard, RecStatus::Deleted),
        (Key::Hold, RecStatus::Skipped),
    ] {
        let mut m = opened();
        let first = m.cur.unwrap();
        let path = m.recs[first].path.clone();
        m.recs[first].status = RecStatus::Failed;
        m.key(key);
        assert_eq!(m.recs[first].status, status);
        assert_ne!(m.cur, Some(first));
        let toast = m.toast.clone().unwrap();
        assert!(toast.undo && toast.text.starts_with('「'), "{}", toast.text);
        assert!(m.is_put_aside(&path));
        m.take_effects();

        m.key(Key::Undo);
        assert!(m.toast.is_none() && !m.is_put_aside(&path));
        let fx = m.take_effects();
        if status == RecStatus::Deleted {
            // ごみ箱から出せるまでは一覧に戻さない。
            assert_eq!(fx, [Effect::Untrash(path)]);
            assert_eq!(m.recs[first].status, RecStatus::Deleted);
        } else {
            assert!(fx.contains(&Effect::Unskip(path)));
            assert_eq!(m.recs[first].status, RecStatus::Failed);
            assert_eq!(m.cur, Some(first));
        }
        m.take_effects();
        m.key(Key::Undo);
        assert!(m.take_effects().is_empty(), "もう戻すものは無い");
    }
}

#[test]
fn undo_reverts_the_latest_change_first() {
    let mut m = opened();
    let first = m.cur.unwrap();
    m.key(Key::Hold);
    m.set_index((0..=m.dur() as i64).map(|s| s as f64).collect());
    let before = m.rec().unwrap().ranges.clone();
    m.key(Key::Lengthen(5));
    assert_ne!(m.rec().unwrap().ranges, before);
    m.key(Key::Undo);
    assert_eq!(m.rec().unwrap().ranges, before);
    assert_ne!(m.cur, Some(first), "先に範囲を戻す");
    m.key(Key::Undo);
    assert_eq!(m.cur, Some(first));
}

#[test]
fn undo_toast_stays_while_hovered() {
    let mut m = opened();
    m.key(Key::Hold);
    m.tick(m.now_ms + TOAST_MS + 1.0, None);
    assert!(m.has_toast());
    m.hold_toast(true);
    m.tick(m.now_ms + UNDO_TOAST_MS * 2.0, None);
    assert!(m.has_toast());
    m.hold_toast(false);
    m.tick(m.now_ms + TOAST_LEAVE_MS + 1.0, None);
    assert!(!m.has_toast());
}

#[test]
fn deletion_takes_only_what_was_shown_and_checked() {
    let mut m = opened();
    let removal = |m: &Model, i: usize| m.recs[i].removal();
    let (a, blocked, unverified) = (removal(&m, 0), removal(&m, 1), removal(&m, 2));
    assert!(
        !m.delete_sources(std::slice::from_ref(&a)),
        "対象を見せていない間は消さない"
    );
    m.toggle_pop(Pop::Tidy);
    assert!(m.take_effects().contains(&Effect::PrepareTidy));
    let stale = (a.0.clone(), a.1 + 1);
    assert!(!m.delete_sources(&[blocked.clone(), unverified.clone(), stale]));
    assert!(m.delete_sources(&[a.clone(), blocked, unverified]));
    assert_eq!(m.take_effects(), [Effect::Delete(vec![a.clone()])]);
    assert!(!m.delete_sources(&[a]), "実行中は重ねない");
}

#[test]
fn recording_labels_are_short_and_plain() {
    let mut r = sample().recs[3].clone();
    let mut when = |name: &str| {
        r.file_name = name.into();
        r.when()
    };
    assert_eq!(when("Replay 2026-11-07 05-09-02.mp4"), "11/7 5:09");
    assert_eq!(when("My clip.mp4"), "My clip");
    r.dur = 80.0;
    for (ranges, label) in [
        (vec![(42.0, 80.0)], "最後の38秒"),
        (vec![(10.0, 20.0)], "10秒"),
        (vec![(0.0, 5.0), (42.0, 80.0)], "2か所 43秒"),
    ] {
        r.ranges = ranges.iter().map(|&(s, e)| Range::new(s, e)).collect();
        assert_eq!(r.keep_label(), label);
    }
}

#[test]
fn held_recordings_can_be_reviewed_again() {
    let mut m = opened();
    m.end_with_summary();
    while m.screen == Screen::Review {
        m.key(Key::Hold);
    }
    let held = m.recs.iter().filter(|r| r.status == RecStatus::Skipped);
    assert_eq!(held.count(), 4);
    assert_eq!(m.waiting(), 0);
    m.review_held();
    assert_eq!((m.screen, m.waiting()), (Screen::Review, 4));
}
