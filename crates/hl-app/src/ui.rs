//! GPUI の描画補助。状態遷移は持たず、model から作った描画データを受け取る。

use std::sync::Arc;

use gpui_kit::*;
use hl_editlist::{MarkerKind, TimeMap};

use crate::media::WaveformPeaks;
use crate::model::MarkerDeviationLevel;
use crate::theme::{self, Palette};

pub const TIMELINE_H: f32 = 268.0;
pub const TL_HEADER_H: f32 = 32.0;
pub const RULER_H: f32 = 20.0;
pub const CLIP_Y: f32 = 20.0;
pub const CLIP_H: f32 = 64.0;
pub const WAVE_Y: f32 = 86.0;
pub const WAVE_H: f32 = 22.0;
pub const AUDIO_Y: f32 = 110.0;
pub const AUDIO_H: f32 = 34.0;
pub const MARKER_Y: f32 = 146.0;
pub const MARKER_H: f32 = 20.0;
pub const ANALYSIS_Y: f32 = 168.0;
pub const ANALYSIS_H: f32 = 20.0;
pub const BEAT_Y: f32 = 190.0;
pub const BEAT_H: f32 = 20.0;
pub const SCROLL_Y: f32 = 214.0;
pub const SPEED_H: f32 = 168.0;

#[derive(Clone, Copy, Debug)]
pub struct TimelineLayout {
    pub timeline_h: f32,
    pub marker_y: f32,
    pub marker_h: f32,
    pub analysis_y: f32,
    pub analysis_h: f32,
    pub beat_y: f32,
    pub beat_h: f32,
    pub scroll_y: f32,
}

pub fn timeline_layout(expanded_markers: bool) -> TimelineLayout {
    let marker_h = if expanded_markers { 56.0 } else { MARKER_H };
    let analysis_y = MARKER_Y + marker_h + 2.0;
    let beat_y = analysis_y + ANALYSIS_H + 2.0;
    let scroll_y = beat_y + BEAT_H + 4.0;
    TimelineLayout {
        timeline_h: TIMELINE_H + marker_h - MARKER_H,
        marker_y: MARKER_Y,
        marker_h,
        analysis_y,
        analysis_h: ANALYSIS_H,
        beat_y,
        beat_h: BEAT_H,
        scroll_y,
    }
}

pub const SPEED_MIN: f64 = 0.05;
pub const SPEED_MAX: f64 = 10.0;

#[derive(Clone)]
pub struct ImpactPaint {
    pub t: f64,
    pub selected: bool,
    pub intensity: f64,
}

#[derive(Clone)]
pub struct TimelineClipPaint {
    pub index: usize,
    pub start: f64,
    pub duration: f64,
    pub source_start: f64,
    pub source_end: f64,
    pub source_duration: f64,
    pub selected: bool,
    pub label: String,
    pub peaks: Option<WaveformPeaks>,
    pub thumbnail: Option<Arc<RenderImage>>,
    pub time_map: TimeMap,
    pub impacts: Vec<ImpactPaint>,
}

#[derive(Clone)]
pub struct AudioTrackPaint {
    pub index: usize,
    pub start: f64,
    pub duration: f64,
    pub source_start: f64,
    pub source_duration: f64,
    pub selected: bool,
    pub label: String,
    pub peaks: Option<WaveformPeaks>,
    pub ducking: Vec<(f64, f64, f64)>,
}

#[derive(Clone)]
pub struct MarkerPaint {
    pub index: usize,
    pub time: f64,
    pub kind: MarkerKind,
    pub selected: bool,
    pub nearest: bool,
    pub deviation_ms: Option<f64>,
    pub deviation_level: Option<MarkerDeviationLevel>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnalysisPointKind {
    Kill,
    OwnKill,
    Scene,
    Beat,
    Downbeat,
    Onset,
}

#[derive(Clone)]
pub struct AnalysisPointPaint {
    pub time: f64,
    pub kind: AnalysisPointKind,
    pub selected: bool,
}

pub struct TimelinePaint {
    pub layout: TimelineLayout,
    pub duration: f64,
    pub view_start: f64,
    pub view_len: f64,
    pub playhead: f64,
    pub clips: Vec<TimelineClipPaint>,
    pub audio_tracks: Vec<AudioTrackPaint>,
    pub markers: Vec<MarkerPaint>,
    pub onset_candidates: Vec<f64>,
    pub analysis_points: Vec<AnalysisPointPaint>,
}

#[derive(Clone, Copy)]
pub struct SpeedKeyPaint {
    pub t: f64,
    pub speed: f64,
    pub selected: bool,
}

pub struct SpeedPaint {
    pub duration: f64,
    pub samples: Vec<(f64, f64)>,
    pub keys: Vec<SpeedKeyPaint>,
    pub source_fps: f64,
    pub output_fps: f64,
    pub playhead_local: Option<f64>,
}

/// Frost のすりガラス面。親は `relative` にし、最初の子に置く。
pub fn glass_surface(pal: Palette, radius: Pixels, enabled: bool) -> impl IntoElement {
    canvas(
        |b, _, _| b,
        move |_, bounds, window, _| paint_glass_surface(window, bounds, &pal, radius, enabled),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn paint_glass_surface(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    p: &Palette,
    radius: Pixels,
    enabled: bool,
) {
    let corners = Corners::all(radius);
    if enabled {
        window.paint_backdrop(
            bounds,
            corners,
            BackdropFilter {
                blur: 40.0,
                saturation: 1.4,
                ..Default::default()
            },
        );
    }
    let fill = if enabled { p.glass } else { p.glass_2 };
    window.paint_quad(PaintQuad {
        bounds,
        corner_radii: corners,
        background: fill.into(),
        border_widths: Edges::all(px(1.)),
        border_color: p.glass_line,
        border_style: BorderStyle::Solid,
    });
    let w = f32::from(bounds.size.width);
    let r = f32::from(radius);
    let inset = (r * 0.8).min(w / 3.0);
    let lw = w - inset * 2.0;
    if lw > 2.0 {
        let hi = p.rim;
        window.paint_quad(PaintQuad {
            bounds: Bounds::new(
                point(bounds.origin.x + px(inset), bounds.origin.y + px(0.5)),
                size(px(lw), px(1.)),
            ),
            corner_radii: Corners::default(),
            background: linear_gradient(
                90.,
                linear_color_stop(theme::alpha(hi, 0.0), 0.),
                linear_color_stop(hi, 0.28),
            ),
            border_widths: Edges::default(),
            border_color: Hsla::default(),
            border_style: BorderStyle::Solid,
        });
    }
}

fn rect(x: f32, y: f32, w: f32, h: f32, origin: Point<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        point(origin.x + px(x), origin.y + px(y)),
        size(px(w), px(h)),
    )
}

pub fn paint_timeline(window: &mut Window, b: Bounds<Pixels>, d: &TimelinePaint, p: &Palette) {
    let layout = d.layout;
    let marker_y = layout.marker_y;
    let marker_h = layout.marker_h;
    let analysis_y = layout.analysis_y;
    let analysis_h = layout.analysis_h;
    let beat_y = layout.beat_y;
    let beat_h = layout.beat_h;
    let scroll_y = layout.scroll_y;
    let w = f32::from(b.size.width);
    if w <= 0.0 {
        return;
    }
    let x_of = |t: f64| (((t - d.view_start) / d.view_len) as f32) * w;
    // 目盛り線。間隔は表示幅から粗く選ぶ。
    let target_px = 96.0f32;
    let steps = [0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0];
    let step = steps
        .iter()
        .copied()
        .find(|s| ((*s / d.view_len) as f32) * w >= target_px)
        .unwrap_or(120.0);
    let first = (d.view_start / step).floor() as i64;
    let last = ((d.view_start + d.view_len) / step).ceil() as i64;
    for k in first..=last {
        let x = x_of(k as f64 * step);
        if x >= 0.0 && x <= w {
            window.paint_quad(fill(rect(x, 0.0, 1.0, RULER_H, b.origin), p.sep));
        }
    }
    window.paint_quad(fill(rect(0.0, RULER_H - 1.0, w, 1.0, b.origin), p.sep));

    // クリップ本体。選択だけが黄色（Frost のしるし）。
    for clip in &d.clips {
        let x0 = x_of(clip.start);
        let x1 = x_of(clip.start + clip.duration);
        let cw = (x1 - x0).max(4.0);
        let body = rect(x0, CLIP_Y, cw, CLIP_H, b.origin);
        window.paint_quad(
            fill(body, if clip.selected { p.fill_3 } else { p.fill_2 }).corner_radii(theme::R8),
        );
        window.paint_quad(quad(
            body,
            theme::R8,
            theme::alpha(p.trim, 0.0),
            px(if clip.selected { 2.0 } else { 1.0 }),
            if clip.selected {
                p.accent
            } else {
                p.glass_line
            },
            BorderStyle::Solid,
        ));
        if let Some(img) = &clip.thumbnail {
            let tw = 64.0f32.min((cw - 8.0).max(0.0));
            if tw >= 20.0 {
                let target = rect(x0 + 4.0, CLIP_Y + 4.0, tw, 32.0, b.origin);
                let _ = window.paint_image(
                    target,
                    target,
                    Corners::all(theme::R8),
                    img.clone(),
                    0,
                    false,
                );
            }
        }
        // timeMap の速度曲線をクリップの下辺へ薄く重ねる。
        if cw >= 28.0 {
            let graph_x0 = x0 + 4.0;
            let graph_w = cw - 8.0;
            let graph_y = CLIP_Y + CLIP_H - 13.0;
            let graph_h = 9.0;
            let mut pb = PathBuilder::stroke(px(1.));
            for step in 0..=16 {
                let local = clip.duration * step as f64 / 16.0;
                let speed = clip.time_map.speed_at(local).clamp(0.05, 8.0);
                let norm = ((speed.log2() + 2.0) / 4.0).clamp(0.0, 1.0) as f32;
                let pt = point(
                    b.origin.x + px(graph_x0 + graph_w * step as f32 / 16.0),
                    b.origin.y + px(graph_y + graph_h * (1.0 - norm)),
                );
                if step == 0 {
                    pb.move_to(pt);
                } else {
                    pb.line_to(pt);
                }
            }
            if let Ok(path) = pb.build() {
                window.paint_path(path, theme::alpha(p.accent, 0.72));
            }
        }
        // 端のつまみ。選択中だけ示す。
        if clip.selected {
            for x in [x0, x1 - 4.0] {
                window.paint_quad(
                    fill(rect(x, CLIP_Y, 4.0, CLIP_H, b.origin), p.accent).corner_radii(px(2.)),
                );
            }
        }
        for impact in &clip.impacts {
            if clip.duration <= 0.0 {
                continue;
            }
            let ix = x0 + ((impact.t / clip.duration).clamp(0.0, 1.0) as f32) * cw;
            let color = if impact.selected { p.trim } else { p.label };
            window.paint_quad(
                fill(
                    rect(ix - 1.0, CLIP_Y + 5.0, 2.0, CLIP_H - 10.0, b.origin),
                    color,
                )
                .corner_radii(px(1.)),
            );
            let radius = if impact.selected { 5.0 } else { 4.0 };
            window.paint_quad(
                fill(
                    rect(
                        ix - radius,
                        CLIP_Y + 18.0 - radius,
                        radius * 2.0,
                        radius * 2.0,
                        b.origin,
                    ),
                    theme::alpha(color, (0.35 + impact.intensity * 0.65) as f32),
                )
                .corner_radii(px(radius)),
            );
        }
    }

    // 波形。各クリップの参照するソース区間を、そのクリップ幅へ写す。
    window.paint_quad(fill(
        rect(0.0, WAVE_Y + WAVE_H / 2.0, w, 1.0, b.origin),
        p.sep,
    ));
    for clip in &d.clips {
        let Some(peaks) = &clip.peaks else { continue };
        if clip.source_duration <= 0.0 {
            continue;
        }
        let x0 = x_of(clip.start);
        let x1 = x_of(clip.start + clip.duration);
        let cw = x1 - x0;
        if cw < 2.0 {
            continue;
        }
        let col = 3.0f32;
        let mut x = x0;
        while x < x1.min(w) {
            if x + col < 0.0 {
                x += col;
                continue;
            }
            let u0 = ((x - x0) / cw).clamp(0.0, 1.0) as f64;
            let u1 = ((x + col - x0) / cw).clamp(0.0, 1.0) as f64;
            let st0 = clip.source_start + clip.time_map.map_output_time(u0 * clip.duration);
            let st1 = clip.source_start + clip.time_map.map_output_time(u1 * clip.duration);
            if let Some(a) = peaks.peak_range(st0, st1) {
                let hh = (a * (WAVE_H - 8.0)).max(2.0);
                window.paint_quad(
                    fill(
                        rect(x, WAVE_Y + WAVE_H / 2.0 - hh / 2.0, 2.0, hh, b.origin),
                        p.wave_in,
                    )
                    .corner_radii(px(1.)),
                );
            }
            x += col;
        }
    }

    let audio_lane = rect(0.0, AUDIO_Y, w, AUDIO_H, b.origin);
    window.paint_quad(fill(audio_lane, theme::alpha(p.fill, 0.65)).corner_radii(theme::R8));
    window.paint_quad(fill(
        rect(0.0, AUDIO_Y + AUDIO_H / 2.0, w, 1.0, b.origin),
        p.sep,
    ));
    for track in &d.audio_tracks {
        let x0 = x_of(track.start);
        let x1 = x_of(track.start + track.duration);
        let tw = (x1 - x0).max(4.0);
        let body = rect(x0, AUDIO_Y + 4.0, tw, AUDIO_H - 8.0, b.origin);
        window.paint_quad(
            fill(body, if track.selected { p.fill_3 } else { p.fill_2 }).corner_radii(theme::R8),
        );
        window.paint_quad(quad(
            body,
            theme::R8,
            theme::alpha(p.trim, 0.0),
            px(if track.selected { 2.0 } else { 1.0 }),
            if track.selected { p.trim } else { p.sep },
            BorderStyle::Solid,
        ));
        if let Some(peaks) = &track.peaks
            && track.source_duration > 0.0
            && tw > 2.0
        {
            let col = 3.0f32;
            let mut x = x0;
            while x < x1.min(w) {
                if x + col < 0.0 {
                    x += col;
                    continue;
                }
                let u0 = ((x - x0) / tw).clamp(0.0, 1.0) as f64;
                let u1 = ((x + col - x0) / tw).clamp(0.0, 1.0) as f64;
                let st0 = track.source_start + u0 * track.duration;
                let st1 = track.source_start + u1 * track.duration;
                if let Some(a) = peaks.peak_range(st0, st1) {
                    let hh = (a * (AUDIO_H - 14.0)).max(2.0);
                    window.paint_quad(
                        fill(
                            rect(x, AUDIO_Y + AUDIO_H / 2.0 - hh / 2.0, 2.0, hh, b.origin),
                            p.wave,
                        )
                        .corner_radii(px(1.)),
                    );
                }
                x += col;
            }
        }
        for (start, duration, gain) in &track.ducking {
            let dx0 = x_of(*start).max(x0);
            let dx1 = x_of(*start + *duration).min(x1);
            if dx1 > dx0 {
                window.paint_quad(fill(
                    rect(dx0, AUDIO_Y + 4.0, dx1 - dx0, AUDIO_H - 8.0, b.origin),
                    theme::alpha(p.trim, (0.08 + (1.0 - gain) * 0.16) as f32),
                ));
            }
        }
    }

    let marker = rect(0.0, marker_y, w, marker_h, b.origin);
    window.paint_quad(fill(marker, p.fill).corner_radii(theme::R8));
    window.paint_quad(quad(
        marker,
        theme::R8,
        theme::alpha(p.sep, 0.0),
        px(1.),
        p.sep,
        BorderStyle::Solid,
    ));
    for onset in &d.onset_candidates {
        let x = x_of(*onset);
        if x >= 0.0 && x <= w {
            window.paint_quad(fill(
                rect(x, marker_y + marker_h - 9.0, 1.0, 7.0, b.origin),
                theme::alpha(p.label_3, 0.65),
            ));
        }
    }
    for marker in &d.markers {
        let x = x_of(marker.time);
        if x < -8.0 || x > w + 8.0 {
            continue;
        }
        let color = match marker.deviation_level {
            Some(MarkerDeviationLevel::Green) => p.green,
            Some(MarkerDeviationLevel::Yellow) => p.trim,
            Some(MarkerDeviationLevel::Red) => p.red,
            None => p.label_2,
        };
        let height = match marker.kind {
            MarkerKind::Downbeat => 24.0,
            MarkerKind::Snare => 18.0,
            MarkerKind::BassDrop => 21.0,
            MarkerKind::Manual => 14.0,
        };
        let height = if marker_h > MARKER_H {
            height + 20.0
        } else {
            height
        };
        let width = if marker.selected { 3.0 } else { 2.0 };
        if marker.nearest {
            window.paint_quad(
                fill(rect(x - 5.0, marker_y + 2.0, 10.0, 5.0, b.origin), p.trim)
                    .corner_radii(px(2.)),
            );
        }
        window.paint_quad(
            fill(
                rect(
                    x - width / 2.0,
                    marker_y + marker_h - height - 2.0,
                    width,
                    height,
                    b.origin,
                ),
                color,
            )
            .corner_radii(px(1.)),
        );
        if marker.kind == MarkerKind::BassDrop {
            window.paint_quad(fill(
                rect(x + 3.0, marker_y + 6.0, 2.0, height - 4.0, b.origin),
                theme::alpha(color, 0.65),
            ));
        }
        if marker.selected {
            window.paint_quad(quad(
                rect(x - 5.0, marker_y + 1.0, 10.0, 10.0, b.origin),
                px(5.),
                theme::alpha(p.trim, 0.0),
                px(1.5),
                p.trim,
                BorderStyle::Solid,
            ));
        }
    }

    // 映像解析層（キル候補とシーンチェンジ）。キルは赤、自分のキルは Frost の黄色、
    // シーンチェンジは弱い文字色に分ける。
    let analysis = rect(0.0, analysis_y, w, analysis_h, b.origin);
    window.paint_quad(fill(analysis, theme::alpha(p.fill, 0.78)).corner_radii(theme::R8));
    window.paint_quad(quad(
        analysis,
        theme::R8,
        theme::alpha(p.sep, 0.0),
        px(1.),
        p.sep,
        BorderStyle::Solid,
    ));
    for point in &d.analysis_points {
        if !matches!(
            point.kind,
            AnalysisPointKind::Kill | AnalysisPointKind::OwnKill | AnalysisPointKind::Scene
        ) {
            continue;
        }
        let x = x_of(point.time);
        if x < -8.0 || x > w + 8.0 {
            continue;
        }
        let (color, width, height) = match point.kind {
            AnalysisPointKind::OwnKill => (p.trim, 3.0, 23.0),
            AnalysisPointKind::Kill => (p.red, 2.0, 19.0),
            AnalysisPointKind::Scene => (p.label_2, 1.0, 13.0),
            _ => unreachable!(),
        };
        window.paint_quad(
            fill(
                rect(
                    x - width / 2.0,
                    analysis_y + analysis_h - height - 2.0,
                    width,
                    height,
                    b.origin,
                ),
                color,
            )
            .corner_radii(px(1.)),
        );
        if point.selected {
            window.paint_quad(quad(
                rect(x - 5.0, analysis_y + 2.0, 10.0, 10.0, b.origin),
                px(5.),
                theme::alpha(p.trim, 0.0),
                px(1.5),
                p.trim,
                BorderStyle::Solid,
            ));
        }
    }

    // 音楽解析層（オンセットとビート）。確定マーカーとは別に、解析の生の拍を薄く残す。
    let beats = rect(0.0, beat_y, w, beat_h, b.origin);
    window.paint_quad(fill(beats, theme::alpha(p.fill, 0.78)).corner_radii(theme::R8));
    window.paint_quad(quad(
        beats,
        theme::R8,
        theme::alpha(p.sep, 0.0),
        px(1.),
        p.sep,
        BorderStyle::Solid,
    ));
    for point in &d.analysis_points {
        if !matches!(
            point.kind,
            AnalysisPointKind::Beat | AnalysisPointKind::Downbeat | AnalysisPointKind::Onset
        ) {
            continue;
        }
        let x = x_of(point.time);
        if x < -8.0 || x > w + 8.0 {
            continue;
        }
        let (color, width, height) = match point.kind {
            AnalysisPointKind::Downbeat => (p.green, 2.0, 23.0),
            AnalysisPointKind::Beat => (theme::alpha(p.green, 0.78), 1.5, 17.0),
            AnalysisPointKind::Onset => (theme::alpha(p.label_3, 0.65), 1.0, 8.0),
            _ => unreachable!(),
        };
        window.paint_quad(
            fill(
                rect(
                    x - width / 2.0,
                    beat_y + beat_h - height - 2.0,
                    width,
                    height,
                    b.origin,
                ),
                color,
            )
            .corner_radii(px(1.)),
        );
    }

    // スクロールバー。
    let sb = rect(0.0, scroll_y, w, 8.0, b.origin);
    window.paint_quad(fill(sb, p.fill).corner_radii(px(4.)));
    let dur = d.duration.max(0.001);
    if d.view_len < dur - 1e-6 {
        let sx = ((d.view_start / dur) as f32) * w;
        let sw = (((d.view_len / dur) as f32) * w).max(24.0);
        window
            .paint_quad(fill(rect(sx, scroll_y, sw, 8.0, b.origin), p.fill_3).corner_radii(px(4.)));
    }

    // 再生位置（線 2px、頭 12px）。
    let xp = x_of(d.playhead);
    if xp >= -8.0 && xp <= w + 8.0 {
        window.paint_quad(
            fill(rect(xp - 1.0, 8.0, 2.0, scroll_y - 8.0, b.origin), p.label).corner_radii(px(1.)),
        );
        window.paint_quad(
            fill(rect(xp - 6.0, 4.0, 12.0, 12.0, b.origin), p.label).corner_radii(px(6.)),
        );
    }
}

pub fn speed_to_y(speed: f64, height: f32) -> f32 {
    let min = SPEED_MIN.log2();
    let max = SPEED_MAX.log2();
    let k = ((speed.clamp(SPEED_MIN, SPEED_MAX)).log2() - min) / (max - min);
    height - (k as f32) * height
}

pub fn y_to_speed(y: f32, height: f32) -> f64 {
    let min = SPEED_MIN.log2();
    let max = SPEED_MAX.log2();
    let k = (1.0 - (y / height.max(1.0)).clamp(0.0, 1.0)) as f64;
    2f64.powf(min + k * (max - min))
}

/// 0..1 に正規化済みの小さな線。演出型の速度曲線など、実データから作った系列を描く。
pub fn paint_sparkline(window: &mut Window, b: Bounds<Pixels>, samples: &[f32], color: Hsla) {
    let w = f32::from(b.size.width);
    let h = f32::from(b.size.height);
    if samples.len() < 2 || w <= 1.0 || h <= 1.0 {
        return;
    }
    window.paint_quad(fill(
        rect(0.0, h * 0.5, w, 1.0, b.origin),
        theme::alpha(color, 0.22),
    ));
    let mut pb = PathBuilder::stroke(px(1.5));
    for (index, value) in samples.iter().enumerate() {
        let x = w * index as f32 / (samples.len() - 1) as f32;
        let y = h - 2.0 - value.clamp(0.0, 1.0) * (h - 4.0);
        let pt = point(b.origin.x + px(x), b.origin.y + px(y));
        if index == 0 {
            pb.move_to(pt);
        } else {
            pb.line_to(pt);
        }
    }
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

/// プレビュー下の薄いシークバー。クリップ境界・キル位置・再生位置だけを持つ。
pub struct PreviewScrubPaint {
    pub duration: f64,
    pub spans: Vec<(f64, f64)>,
    pub kills: Vec<f64>,
    pub playhead: f64,
}

pub fn paint_preview_scrub(
    window: &mut Window,
    b: Bounds<Pixels>,
    d: &PreviewScrubPaint,
    p: &Palette,
) {
    let w = f32::from(b.size.width);
    let h = f32::from(b.size.height);
    if w <= 0.0 || h <= 0.0 || d.duration <= 0.0 {
        return;
    }
    let x_of = |t: f64| ((t / d.duration).clamp(0.0, 1.0) as f32) * w;
    let y = h * 0.5 - 1.5;
    window.paint_quad(fill(rect(0.0, y, w, 3.0, b.origin), p.fill_2).corner_radii(px(1.5)));
    for (start, dur) in &d.spans {
        let x = x_of(*start);
        window.paint_quad(fill(rect(x, y - 3.0, 1.0, 9.0, b.origin), p.label_3));
        let end = x_of(*start + *dur);
        window.paint_quad(fill(rect(end, y - 3.0, 1.0, 9.0, b.origin), p.label_3));
    }
    for t in &d.kills {
        let x = x_of(*t);
        let mut pb = PathBuilder::fill();
        pb.move_to(point(b.origin.x + px(x), b.origin.y + px(y - 5.0)));
        pb.line_to(point(b.origin.x + px(x + 4.0), b.origin.y + px(y - 1.0)));
        pb.line_to(point(b.origin.x + px(x), b.origin.y + px(y + 3.0)));
        pb.line_to(point(b.origin.x + px(x - 4.0), b.origin.y + px(y - 1.0)));
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, p.kill);
        }
    }
    let x = x_of(d.playhead);
    window.paint_quad(fill(rect(x - 1.0, 1.0, 2.0, h - 2.0, b.origin), p.accent));
}

pub fn paint_speed_graph(window: &mut Window, b: Bounds<Pixels>, d: &SpeedPaint, p: &Palette) {
    let w = f32::from(b.size.width);
    let h = f32::from(b.size.height);
    if w <= 0.0 || h <= 0.0 || d.duration <= 0.0 {
        return;
    }
    let x_of = |t: f64| ((t / d.duration).clamp(0.0, 1.0) as f32) * w;

    // 1x の線と、実効 fps が出力 fps の半分を下回る速度帯。
    let threshold_speed = d.output_fps * 0.5 / d.source_fps.max(0.001);
    let y_threshold = speed_to_y(threshold_speed, h);
    if y_threshold < h {
        window.paint_quad(fill(
            rect(0.0, y_threshold, w, h - y_threshold, b.origin),
            theme::alpha(p.red, 0.12),
        ));
    }
    let y1 = speed_to_y(1.0, h);
    window.paint_quad(fill(rect(0.0, y1, w, 1.0, b.origin), p.sep));
    for x in (0..=4).map(|i| i as f32 * w / 4.0) {
        window.paint_quad(fill(
            rect(x, 0.0, 1.0, h, b.origin),
            theme::alpha(p.sep, 0.55),
        ));
    }

    // 速度カーブ（timeMap.speed_at をサンプルしたもの）。
    if d.samples.len() >= 2 {
        let mut pb = PathBuilder::stroke(px(2.));
        for (i, (t, speed)) in d.samples.iter().enumerate() {
            let pt = point(
                b.origin.x + px(x_of(*t)),
                b.origin.y + px(speed_to_y(*speed, h)),
            );
            if i == 0 {
                pb.move_to(pt);
            } else {
                pb.line_to(pt);
            }
        }
        if let Ok(path) = pb.build() {
            window.paint_path(path, p.trim);
        }
    }

    if let Some(t) = d.playhead_local {
        let x = x_of(t);
        window.paint_quad(fill(rect(x - 1.0, 0.0, 2.0, h, b.origin), p.label));
    }

    for key in &d.keys {
        let x = x_of(key.t);
        let y = speed_to_y(key.speed, h);
        let r = if key.selected { 6.0 } else { 5.0 };
        window.paint_quad(
            fill(
                rect(x - r, y - r, r * 2.0, r * 2.0, b.origin),
                p.playhead_ring,
            )
            .corner_radii(px(r)),
        );
        window.paint_quad(
            fill(
                rect(
                    x - r + 1.0,
                    y - r + 1.0,
                    r * 2.0 - 2.0,
                    r * 2.0 - 2.0,
                    b.origin,
                ),
                if key.selected { p.trim } else { p.label },
            )
            .corner_radii(px(r - 1.0)),
        );
    }
}

pub fn paint_image_cover(
    window: &mut Window,
    b: Bounds<Pixels>,
    radius: f32,
    img: &Arc<RenderImage>,
) {
    let _ = window.paint_image(b, b, Corners::all(px(radius)), img.clone(), 0, false);
}
