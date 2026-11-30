//! GPUI の描画補助。状態遷移は持たず、model から作った描画データを受け取る。

use std::sync::Arc;

use gpui_kit::*;
use hl_editlist::{MarkerKind, TimeMap};

use crate::media::WaveformPeaks;
use crate::model::MarkerDeviationLevel;
use crate::theme::{self, Palette};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrostIcon {
    Moon,
    Sun,
    Undo,
    Redo,
    PrevKill,
    NextKill,
    Play,
    Pause,
}

pub fn frost_icon(kind: FrostIcon, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| paint_frost_icon(window, bounds, kind, color),
    )
    .w(px(16.))
    .h(px(16.))
}

fn icon_point(origin: Point<Pixels>, scale: f32, x: f32, y: f32) -> Point<Pixels> {
    point(origin.x + px(x * scale), origin.y + px(y * scale))
}

fn circular_arc_points(
    start: (f32, f32),
    end: (f32, f32),
    radius: f32,
    large_arc: bool,
    sweep: bool,
) -> Vec<(f32, f32)> {
    let (x1, y1) = start;
    let (x2, y2) = end;
    let dx = (x1 - x2) * 0.5;
    let dy = (y1 - y2) * 0.5;
    let len2 = dx * dx + dy * dy;
    if len2 <= f32::EPSILON || radius <= f32::EPSILON {
        return vec![end];
    }
    let radius = radius.max(len2.sqrt());
    let inner = ((radius * radius - len2) / len2).max(0.0).sqrt();
    let sign = if large_arc == sweep { -1.0 } else { 1.0 };
    let cx = sign * inner * dy + (x1 + x2) * 0.5;
    let cy = -sign * inner * dx + (y1 + y2) * 0.5;
    let start_angle = (y1 - cy).atan2(x1 - cx);
    let end_angle = (y2 - cy).atan2(x2 - cx);
    let mut delta = end_angle - start_angle;
    if sweep && delta < 0.0 {
        delta += std::f32::consts::TAU;
    } else if !sweep && delta > 0.0 {
        delta -= std::f32::consts::TAU;
    }
    let steps = (delta.abs() / 0.12).ceil().max(4.0) as usize;
    (1..=steps)
        .map(|step| {
            let angle = start_angle + delta * step as f32 / steps as f32;
            (cx + radius * angle.cos(), cy + radius * angle.sin())
        })
        .collect()
}

fn paint_frost_icon(window: &mut Window, b: Bounds<Pixels>, kind: FrostIcon, color: Hsla) {
    let scale = (f32::from(b.size.width) / 16.0).min(f32::from(b.size.height) / 16.0);
    if scale <= 0.0 {
        return;
    }
    let p = |x: f32, y: f32| icon_point(b.origin, scale, x, y);
    match kind {
        FrostIcon::Moon => {
            let mut pb = PathBuilder::fill();
            let start = (13.0, 9.6);
            let middle = (6.4, 3.0);
            pb.move_to(p(start.0, start.1));
            for (x, y) in circular_arc_points(start, middle, 5.5, false, true) {
                pb.line_to(p(x, y));
            }
            for (x, y) in circular_arc_points(middle, start, 5.5, true, false) {
                pb.line_to(p(x, y));
            }
            pb.close();
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        }
        FrostIcon::Sun => {
            let center = rect(5.4 * scale, 5.4 * scale, 5.2 * scale, 5.2 * scale, b.origin);
            window.paint_quad(fill(center, color).corner_radii(px(2.6 * scale)));
            let mut pb = PathBuilder::stroke(px(1.5 * scale));
            for (x0, y0, x1, y1) in [
                (8.0, 1.2, 8.0, 2.8),
                (8.0, 13.2, 8.0, 14.8),
                (1.2, 8.0, 2.8, 8.0),
                (13.2, 8.0, 14.8, 8.0),
                (3.2, 3.2, 4.3, 4.3),
                (11.7, 11.7, 12.8, 12.8),
                (3.2, 12.8, 4.3, 11.7),
                (11.7, 4.3, 12.8, 3.2),
            ] {
                pb.move_to(p(x0, y0));
                pb.line_to(p(x1, y1));
            }
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        }
        FrostIcon::Undo | FrostIcon::Redo => {
            let mirror = kind == FrostIcon::Redo;
            let x = |v: f32| if mirror { 16.0 - v } else { v };
            let mut pb = PathBuilder::stroke(px(1.7 * scale));
            pb.move_to(p(x(5.5), 4.0));
            pb.line_to(p(x(2.5), 7.0));
            pb.line_to(p(x(5.5), 10.0));
            pb.move_to(p(x(3.0), 7.0));
            pb.line_to(p(x(9.5), 7.0));
            pb.cubic_bezier_to(p(x(9.5), 14.0), p(x(13.0), 7.0), p(x(13.0), 10.5));
            pb.line_to(p(x(8.0), 14.0));
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        }
        FrostIcon::PrevKill | FrostIcon::NextKill => {
            let mirror = kind == FrostIcon::NextKill;
            let x = |v: f32| if mirror { 16.0 - v } else { v };
            let mut pb = PathBuilder::fill();
            pb.move_to(p(x(3.5), 3.0));
            pb.line_to(p(x(5.0), 3.0));
            pb.line_to(p(x(5.0), 13.0));
            pb.line_to(p(x(3.5), 13.0));
            pb.close();
            pb.move_to(p(x(13.0), 3.2));
            pb.line_to(p(x(13.0), 12.8));
            pb.line_to(p(x(6.0), 8.0));
            pb.close();
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        }
        FrostIcon::Play => {
            let mut pb = PathBuilder::fill();
            pb.move_to(p(5.0, 3.0));
            pb.line_to(p(5.0, 13.0));
            pb.line_to(p(12.5, 8.0));
            pb.close();
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        }
        FrostIcon::Pause => {
            window.paint_quad(fill(
                rect(
                    4.0 * scale,
                    3.0 * scale,
                    3.0 * scale,
                    10.0 * scale,
                    b.origin,
                ),
                color,
            ));
            window.paint_quad(fill(
                rect(
                    9.0 * scale,
                    3.0 * scale,
                    3.0 * scale,
                    10.0 * scale,
                    b.origin,
                ),
                color,
            ));
        }
    }
}

pub const TIMELINE_H: f32 = 248.0;
pub const TL_HEADER_H: f32 = 32.0;
pub const RULER_H: f32 = 24.0;
pub const CLIP_Y: f32 = 24.0;
pub const CLIP_H: f32 = 76.0;
pub const KILL_Y: f32 = 100.0;
pub const KILL_H: f32 = 28.0;
pub const BEAT_Y: f32 = 128.0;
pub const BEAT_H: f32 = 28.0;
pub const BGM_Y: f32 = 156.0;
pub const BGM_H: f32 = 40.0;
pub const SCROLL_Y: f32 = 196.0;
pub const LANES_END: f32 = 196.0;
pub const SPEED_H: f32 = 168.0;
// 旧い hit test が参照する名前。新しい固定レーンでは BGM レーンへ写す。
pub const AUDIO_Y: f32 = BGM_Y;
pub const AUDIO_H: f32 = BGM_H;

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

pub fn timeline_layout(_expanded_markers: bool) -> TimelineLayout {
    // highlight-frost モックの固定レーン。見出し列を含めず、描画領域だけの位置。
    TimelineLayout {
        timeline_h: TIMELINE_H,
        marker_y: BEAT_Y,
        marker_h: BEAT_H,
        analysis_y: KILL_Y,
        analysis_h: KILL_H,
        beat_y: BEAT_Y,
        beat_h: BEAT_H,
        scroll_y: SCROLL_Y,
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

pub fn timeline_ruler_step(view_len: f64, width: f32) -> f64 {
    let target_px = 96.0f32;
    let steps = [0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0];
    steps
        .iter()
        .copied()
        .find(|s| ((*s / view_len.max(0.001)) as f32) * width >= target_px)
        .unwrap_or(120.0)
}

fn diamond(window: &mut Window, origin: Point<Pixels>, x: f32, y: f32, r: f32, color: Hsla) {
    let mut pb = PathBuilder::fill();
    pb.move_to(point(origin.x + px(x), origin.y + px(y - r)));
    pb.line_to(point(origin.x + px(x + r), origin.y + px(y)));
    pb.line_to(point(origin.x + px(x), origin.y + px(y + r)));
    pb.line_to(point(origin.x + px(x - r), origin.y + px(y)));
    pb.close();
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

pub fn paint_timeline(window: &mut Window, b: Bounds<Pixels>, d: &TimelinePaint, p: &Palette) {
    let layout = d.layout;
    let w = f32::from(b.size.width);
    if w <= 0.0 {
        return;
    }
    let lane_w = 96.0f32;
    let graph_w = (w - lane_w).max(1.0);
    let x_of = |t: f64| lane_w + (((t - d.view_start) / d.view_len) as f32) * graph_w;

    // レーンの地。モックではキル/シーンと BGM だけ薄い面を持つ。
    for (y, h) in [
        (layout.analysis_y, layout.analysis_h),
        (layout.beat_y, layout.beat_h),
        (BGM_Y, BGM_H),
    ] {
        window.paint_quad(
            fill(rect(lane_w, y, graph_w, h, b.origin), p.lane).corner_radii(theme::R8),
        );
    }

    // 目盛り。数字は canvas の外の要素で重ねる。
    let step = timeline_ruler_step(d.view_len, w);
    let first = (d.view_start / step).floor() as i64;
    let last = ((d.view_start + d.view_len) / step).ceil() as i64;
    for k in first..=last {
        let x = x_of(k as f64 * step);
        if x >= 0.0 && x <= w {
            let major = k % 5 == 0;
            window.paint_quad(fill(
                rect(
                    x,
                    if major { 14.0 } else { 18.0 },
                    1.0,
                    if major { 10.0 } else { 6.0 },
                    b.origin,
                ),
                if major { p.label_3 } else { p.sep },
            ));
        }
    }

    // クリップ。実ソースの縮小画像を全長へ敷き、速度曲線と下端の陰を重ねる。
    for clip in &d.clips {
        let x0 = x_of(clip.start);
        let x1 = x_of(clip.start + clip.duration);
        let cw = (x1 - x0).max(4.0);
        let cy = CLIP_Y + 4.0;
        let ch = CLIP_H - 8.0;
        let body = rect(x0 + 1.0, cy, cw - 2.0, ch, b.origin);
        window.paint_quad(fill(body, p.fill_2).corner_radii(theme::R8));
        if let Some(img) = &clip.thumbnail {
            let inset = rect(x0 + 2.0, cy + 1.0, (cw - 4.0).max(1.0), ch - 2.0, b.origin);
            window.with_content_mask(Some(ContentMask { bounds: inset }), |window| {
                let tile_w = 96.0f32;
                let mut tx = x0 + 2.0;
                let end = x0 + cw - 2.0;
                while tx < end {
                    let tw = tile_w.min(end - tx);
                    if tw > 1.0 {
                        let target = rect(tx, cy + 1.0, tw, ch - 2.0, b.origin);
                        let _ = window.paint_image(
                            target,
                            target,
                            Corners::default(),
                            img.clone(),
                            0,
                            false,
                        );
                    }
                    tx += tile_w;
                }
                // 下辺の文字を読むための陰。画像そのものはいじらない。
                window.paint_quad(fill(
                    rect(x0 + 2.0, cy + ch - 25.0, cw - 4.0, 24.0, b.origin),
                    linear_gradient(
                        180.,
                        linear_color_stop(theme::rgba(0, 0, 0, 0.0), 0.),
                        linear_color_stop(theme::rgba(0, 0, 0, 0.62), 1.),
                    ),
                ));
                if !clip.selected {
                    window.paint_quad(fill(
                        rect(x0 + 2.0, cy + 1.0, cw - 4.0, ch - 2.0, b.origin),
                        theme::rgba(0, 0, 0, 0.18),
                    ));
                }
            });
        }

        // timeMap の速度曲線。映像の上で読めるよう、モックと同じく白系で描く。
        if cw >= 28.0 {
            let graph_x0 = x0 + 2.0;
            let graph_w = cw - 4.0;
            let graph_y = cy + 8.0;
            let graph_h = 30.0;
            let mut pb = PathBuilder::stroke(px(if clip.selected { 2.0 } else { 1.25 }));
            for step_i in 0..=48 {
                let u = step_i as f64 / 48.0;
                let local = clip.duration * u;
                let speed = clip.time_map.speed_at(local).clamp(0.05, 8.0);
                let norm = ((speed.log2() + 2.0) / 4.0).clamp(0.0, 1.0) as f32;
                let pt = point(
                    b.origin.x + px(graph_x0 + graph_w * step_i as f32 / 48.0),
                    b.origin.y + px(graph_y + graph_h * (1.0 - norm)),
                );
                if step_i == 0 {
                    pb.move_to(pt);
                } else {
                    pb.line_to(pt);
                }
            }
            if let Ok(path) = pb.build() {
                window.paint_path(
                    path,
                    theme::rgba(255, 255, 255, if clip.selected { 0.95 } else { 0.42 }),
                );
            }
        }

        window.paint_quad(quad(
            body,
            theme::R8,
            theme::alpha(p.fill, 0.0),
            px(if clip.selected { 2.0 } else { 1.0 }),
            if clip.selected {
                p.accent
            } else {
                theme::rgba(255, 255, 255, 0.10)
            },
            BorderStyle::Solid,
        ));
        if clip.selected {
            for x in [x0 - 1.0, x0 + cw - 3.0] {
                window.paint_quad(
                    fill(rect(x, cy + 20.0, 4.0, 28.0, b.origin), p.accent).corner_radii(px(2.)),
                );
            }
        }
        for impact in &clip.impacts {
            if clip.duration <= 0.0 {
                continue;
            }
            let ix = x0 + ((impact.t / clip.duration).clamp(0.0, 1.0) as f32) * cw;
            diamond(
                window,
                b.origin,
                ix,
                layout.analysis_y + layout.analysis_h * 0.5,
                if impact.selected { 5.0 } else { 4.0 },
                p.kill,
            );
        }
    }

    // キル / シーン。キルはひし形、シーンの切り替わりは細い棒。
    for point in &d.analysis_points {
        if !matches!(
            point.kind,
            AnalysisPointKind::Kill | AnalysisPointKind::OwnKill | AnalysisPointKind::Scene
        ) {
            continue;
        }
        let x = x_of(point.time);
        if x < -10.0 || x > w + 10.0 {
            continue;
        }
        match point.kind {
            AnalysisPointKind::Kill | AnalysisPointKind::OwnKill => {
                let y = layout.analysis_y + layout.analysis_h * 0.5;
                window.paint_quad(
                    fill(rect(x - 9.0, y - 9.0, 18.0, 18.0, b.origin), p.kill_soft)
                        .corner_radii(px(9.)),
                );
                diamond(
                    window,
                    b.origin,
                    x,
                    y,
                    if point.selected { 5.5 } else { 4.5 },
                    if point.kind == AnalysisPointKind::OwnKill {
                        p.kill
                    } else {
                        theme::alpha(p.kill, 0.72)
                    },
                );
            }
            AnalysisPointKind::Scene => {
                window.paint_quad(
                    fill(
                        rect(x - 1.0, layout.analysis_y + 8.0, 2.0, 12.0, b.origin),
                        p.label_3,
                    )
                    .corner_radii(px(1.)),
                );
            }
            _ => {}
        }
    }

    // ビート。小節頭を長くし、確定マーカーはずれの色を優先する。
    for point in &d.analysis_points {
        if !matches!(
            point.kind,
            AnalysisPointKind::Beat | AnalysisPointKind::Downbeat
        ) {
            continue;
        }
        let x = x_of(point.time);
        if x < -6.0 || x > w + 6.0 {
            continue;
        }
        let bar = point.kind == AnalysisPointKind::Downbeat;
        window.paint_quad(
            fill(
                rect(
                    x - 0.75,
                    layout.beat_y + if bar { 6.0 } else { 10.0 },
                    1.5,
                    if bar { 16.0 } else { 8.0 },
                    b.origin,
                ),
                if bar { p.beat_bar } else { p.beat },
            )
            .corner_radii(px(0.75)),
        );
    }
    for marker in &d.markers {
        let x = x_of(marker.time);
        if x < -6.0 || x > w + 6.0 {
            continue;
        }
        let color = if marker.kind == MarkerKind::Downbeat {
            p.beat_bar
        } else {
            p.beat
        };
        let bar = marker.kind == MarkerKind::Downbeat;
        window.paint_quad(
            fill(
                rect(
                    x - if marker.selected { 1.5 } else { 0.75 },
                    layout.beat_y + if bar { 5.0 } else { 10.0 },
                    if marker.selected { 3.0 } else { 1.5 },
                    if bar { 18.0 } else { 8.0 },
                    b.origin,
                ),
                color,
            )
            .corner_radii(px(0.75)),
        );
    }

    // BGM。波形の再生済み部分だけを濃くする。
    window.paint_quad(fill(
        rect(lane_w, BGM_Y + BGM_H / 2.0, graph_w, 1.0, b.origin),
        theme::alpha(p.sep, 0.65),
    ));
    for track in &d.audio_tracks {
        let x0 = x_of(track.start);
        let x1 = x_of(track.start + track.duration);
        let tw = x1 - x0;
        if tw < 2.0 {
            continue;
        }
        let col = 3.0f32;
        let mut x = x0.max(0.0);
        while x < x1.min(w) {
            let u0 = ((x - x0) / tw).clamp(0.0, 1.0) as f64;
            let u1 = ((x + col - x0) / tw).clamp(0.0, 1.0) as f64;
            let st0 = track.source_start + u0 * track.duration;
            let st1 = track.source_start + u1 * track.duration;
            let amp = track
                .peaks
                .as_ref()
                .and_then(|peaks| peaks.peak_range(st0, st1))
                .unwrap_or(0.08);
            let shaped = amp.sqrt().clamp(0.08, 1.0);
            let hh = (shaped * (BGM_H - 10.0)).max(2.5);
            let output_t = track.start + u0 * track.duration;
            window.paint_quad(
                fill(
                    rect(x, BGM_Y + BGM_H / 2.0 - hh / 2.0, 2.0, hh, b.origin),
                    if output_t <= d.playhead {
                        p.wave_on
                    } else {
                        p.wave
                    },
                )
                .corner_radii(px(1.)),
            );
            x += col;
        }
        if track.selected {
            window.paint_quad(quad(
                rect(x0, BGM_Y + 3.0, tw, BGM_H - 6.0, b.origin),
                theme::R8,
                theme::alpha(p.fill, 0.0),
                px(1.5),
                p.accent,
                BorderStyle::Solid,
            ));
        }
    }

    // 表示範囲のスクロールバー。
    let sb = rect(lane_w, SCROLL_Y + 4.0, graph_w, 6.0, b.origin);
    window.paint_quad(fill(sb, p.fill).corner_radii(px(3.)));
    let dur = d.duration.max(0.001);
    if d.view_len < dur - 1e-6 {
        let sx = lane_w + ((d.view_start / dur) as f32) * graph_w;
        let sw = (((d.view_len / dur) as f32) * graph_w).max(24.0);
        window.paint_quad(
            fill(rect(sx, SCROLL_Y + 4.0, sw, 6.0, b.origin), p.fill_3).corner_radii(px(3.)),
        );
    }

    // 再生位置。時刻の pill だけ描き、数字は要素側で中央に載せる。
    let xp = x_of(d.playhead);
    if xp >= -8.0 && xp <= w + 8.0 {
        window.paint_quad(
            fill(
                rect(
                    xp - 1.0,
                    RULER_H - 4.0,
                    2.0,
                    LANES_END - RULER_H + 4.0,
                    b.origin,
                ),
                p.accent,
            )
            .corner_radii(px(1.)),
        );
        let lx = (xp - 32.0).clamp(lane_w, (w - 64.0).max(lane_w));
        window
            .paint_quad(fill(rect(lx, 0.0, 64.0, 20.0, b.origin), p.accent).corner_radii(px(10.)));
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
            theme::alpha(p.label_3, 0.10),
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
            window.paint_path(path, p.label);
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
                p.label,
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
