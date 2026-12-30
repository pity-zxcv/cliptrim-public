//! alhazen による再生（mpv 代替の移行スパイク）。
//!
//! mpv との違い: 子 HWND に映すのではなく、復号済みフレームを `current_frame` で受け取り
//! GPUI が直接描く（ちらつきの根源である子 HWND 合成が不要）。alhazen の Player は内部に
//! スレッドを持ちハンドルはスレッド安全なので、mpv.rs のような専用スレッドは要らない。
//!
//! 残っている統合（スパイク未完）:
//! - 画面側で `current_frame` を RenderImage にして映像領域に描く経路（paint.rs の
//!   サムネイルと同じ仕組み。描画が無い間は映像は見えないが再生・計測は動く）
//! - シーク完了の正確な追跡（alhazen は seek がクロックを即時に進める。mpv の seek_done
//!   に相当する厳密な「映像が追いついた」は PlayerEvent か current_frame の pts で見る）

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use alhazen_core::{Player as AzPlayer, PlayerConfig, Source, VideoFrame};

/// ローダーワーカーへの仕事。開く・捨てるは全部この直列スレッドで行い、
/// UI スレッドでは待たない（alhazen 自身の文档も open は UI スレッド外でと
/// 案内している。終了待ちは最大 500ms、プローブはファイルを開いて読む）。
enum LoaderMsg {
    /// 開く仕事。大きいので Box（clippy::large_enum_variant）。
    Open(Box<OpenJob>),
    /// プレイヤーを捨てるだけ（unload）。
    Retire(Option<Box<AzPlayer>>),
}

/// open に必要な一式。
struct OpenJob {
    path: PathBuf,
    generation: u64,
    config: PlayerConfig,
    volume: (u8, bool),
    /// 前のプレイヤー。ここで捨てるので終了待ちが UI に乗らない。
    retire: Option<AzPlayer>,
}

/// ローダーから UI への開けた報告。
enum OpenedMsg {
    Opened {
        generation: u64,
        player: Box<AzPlayer>,
    },
    Failed {
        generation: u64,
        message: String,
    },
}

/// 開く・捨てるを引き受ける直列ワーカー。終了待ち・プローブはここに乗る。
/// 開き終わった時点で世代が古ければ、そのままこのスレッドで捨てる
///（UI には送らないので、UI スレッドで Drop が走ることはない）。
fn run_loader(rx: Receiver<LoaderMsg>, done: Sender<OpenedMsg>, current_gen: Arc<AtomicU64>) {
    while let Ok(msg) = rx.recv() {
        match msg {
            LoaderMsg::Retire(p) => drop(p),
            LoaderMsg::Open(job) => {
                let OpenJob {
                    path,
                    generation,
                    config,
                    volume,
                    retire,
                } = *job;
                drop(retire);
                let opened = Source::parse(&path.to_string_lossy())
                    .ok()
                    .and_then(|src| AzPlayer::open(src, config).ok());
                match opened {
                    Some(p) => {
                        p.set_volume(volume.0 as f32 / 100.0);
                        p.set_muted(volume.1);
                        if generation == current_gen.load(Ordering::SeqCst) {
                            let _ = done.send(OpenedMsg::Opened {
                                generation,
                                player: Box::new(p),
                            });
                        }
                        // 世代が古いものはここで落ちる（Drop はこのスレッド）。
                    }
                    None => {
                        if generation == current_gen.load(Ordering::SeqCst) {
                            let _ = done.send(OpenedMsg::Failed {
                                generation,
                                message: "再生を始められません".into(),
                            });
                        }
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct PendingSeek {
    target: f64,
    /// シークを出す前に表示されていたフレーム。alhazen はシーク代を清めるが
    /// `current_frame` は新しいフレームが来るまで直前の映像を返すので、
    /// この PTS のまま変わらないものは新しい映像ではない。
    before: f64,
}

impl PendingSeek {
    fn arrived(self, pts: f64) -> bool {
        // 1 フレームの中へ小さく動くシークでは、正しい新フレームがシーク前と同じ
        // ことがある。その距離までは同じ PTS を完了とみなす（8fps までカバーする）。
        // それより離れているときは、表示フレームの PTS が変わったときだけ完了にする。
        const SAME_PTS_EPS: f64 = 0.0005;
        const TARGET_FRAME_SLACK: f64 = 0.120;
        (pts - self.before).abs() > SAME_PTS_EPS || (pts - self.target).abs() <= TARGET_FRAME_SLACK
    }
}

fn position_from_frame(
    pending: Option<PendingSeek>,
    pts: f64,
) -> (Option<PendingSeek>, Option<f64>) {
    if let Some(p) = pending
        && !p.arrived(pts)
    {
        return (Some(p), None);
    }
    (None, Some(pts))
}

/// 1 ファイルの再生。開き直しで Load/Unload を処理する（alhazen にファイルの
/// 開き直しは無く、プレイヤーごと作り直すのが正しい使い方）。
pub struct Alhazen {
    player: Option<AzPlayer>,
    /// 開く要求の世代。開き直し・unload のたびに進み、古い完了を捨てる鍵になる。
    generation: u64,
    current_gen: Arc<AtomicU64>,
    loader: Sender<LoaderMsg>,
    done_rx: Receiver<OpenedMsg>,
    /// いま開こうとしている最中（player はまだ無い）。
    opening: bool,
    /// 開き終わるまでに届いたシーク・再生状態（開き終わりで反映する）。
    queued_seek: Option<f64>,
    queued_play: Option<bool>,
    /// 開けなかった理由（probe は通ったがデコードできない場合など）。
    open_failed: Option<String>,
    volume: (u8, bool),
    /// まだ映像が追いついていないシーク。mpv の seek_done 相当:
    /// current_frame の pts が目標へ届くまで time() は None にして、確認再生の
    /// 判定がシーク前の古い位置で誤動作しないようにする。
    pending_seek: Option<PendingSeek>,
    max_output_size: (u32, u32),
}

/// 復号済みの最新フレーム（画面が描画に使う）。
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bgra: std::sync::Arc<[u8]>,
    pub pts: f64,
}

impl Default for Alhazen {
    fn default() -> Self {
        let (tx, rx) = channel::<LoaderMsg>();
        let (done_tx, done_rx) = channel::<OpenedMsg>();
        let current_gen = Arc::new(AtomicU64::new(0));
        let worker_gen = Arc::clone(&current_gen);
        std::thread::Builder::new()
            .name("alhazen-loader".into())
            .spawn(move || run_loader(rx, done_tx, worker_gen))
            .expect("alhazen loader thread");
        Self {
            player: None,
            generation: 0,
            current_gen,
            loader: tx,
            done_rx,
            opening: false,
            queued_seek: None,
            queued_play: None,
            open_failed: None,
            volume: (40, false),
            pending_seek: None,
            // 既定は画面の映像領域より少し広い程度に抑え、実際の物理サイズは
            // レイアウト後に set_max_output_size で合わせる。
            max_output_size: (1280, 720),
        }
    }
}

impl Alhazen {
    pub fn new() -> Self {
        Self::default()
    }

    fn config(&self) -> PlayerConfig {
        // ビューの物理サイズに縮小してから BGRA 化する。デコード自体は入力解像度だが、
        // 変換・readback・アプリ側のフレーム保持はこの上限に比例する。
        PlayerConfig {
            max_output_size: Some(self.max_output_size),
            ..Default::default()
        }
    }

    /// 開く。実際のプローブ・デコーダ起動・前のプレイヤーの終了待ちは
    /// ローダーワーカーで行うので、この呼び出し自体は待たない。
    /// 開き終わるまで player は無く、届いたシーク・再生状態は開き終わりで反映する。
    pub fn load(&mut self, path: &std::path::Path) {
        self.generation += 1;
        let generation = self.generation;
        self.current_gen.store(generation, Ordering::SeqCst);
        self.opening = true;
        self.open_failed = None;
        self.pending_seek = None;
        self.queued_seek = None;
        self.queued_play = None;
        let retire = self.player.take();
        let _ = self.loader.send(LoaderMsg::Open(Box::new(OpenJob {
            path: path.to_path_buf(),
            generation,
            config: self.config(),
            volume: self.volume,
            retire,
        })));
    }

    pub fn unload(&mut self) {
        // 世代を進めて、飛んでいる open の完了を無効にする。
        self.generation += 1;
        self.current_gen.store(self.generation, Ordering::SeqCst);
        self.opening = false;
        self.pending_seek = None;
        self.queued_seek = None;
        self.queued_play = None;
        let retire = self.player.take();
        if retire.is_some() {
            let _ = self.loader.send(LoaderMsg::Retire(retire.map(Box::new)));
        }
    }

    /// ローダーからの完了を受け取る。描画・計測の読み口で必ず先に呼ぶ。
    fn pump(&mut self) {
        while let Ok(msg) = self.done_rx.try_recv() {
            match msg {
                OpenedMsg::Opened { generation, player } => {
                    // 世代の確認はワーカー側で済んでいるが、unload と行き違った
                    // ものはここでも弾く（弾いたものの Drop は UI で即座に終わる
                    // わけではない点に注意: まれな行き違い時だけ待ちうる）。
                    if generation == self.generation {
                        player.set_max_output_size(Some(self.max_output_size));
                        self.player = Some(*player);
                        self.opening = false;
                        if let Some(t) = self.queued_seek.take() {
                            self.seek(t);
                        }
                        if let Some(on) = self.queued_play.take() {
                            self.play(on);
                        }
                    } else {
                        // 行き違いはローダーに返して捨てさせる（UI で待たない）。
                        let _ = self.loader.send(LoaderMsg::Retire(Some(Box::new(*player))));
                    }
                }
                OpenedMsg::Failed {
                    generation,
                    message,
                } => {
                    if generation == self.generation {
                        self.opening = false;
                        self.open_failed = Some(message);
                    }
                }
            }
        }
    }

    /// 開けなかった（probe は通ったが再生を始められなかった）か。
    pub fn open_failed(&self) -> bool {
        self.open_failed.is_some()
    }

    /// 画面に実際に並べる物理画素の上限。拡大縮小のたびに読み込み直さず、
    /// alhazen 側の動的な変換先変更に渡す。
    pub fn set_max_output_size(&mut self, width: u32, height: u32) {
        // 動画プロセッサーは奇数幅・高さを拒む環境があるため、表示より最大 1px だけ
        // 小さい偶数へ丸める。
        let size = (width.max(2) & !1, height.max(2) & !1);
        if self.max_output_size == size {
            return;
        }
        self.max_output_size = size;
        // 変換器の作り直しがシーク中の最初の映像を遅らせることがあるため、
        // シーク完了までは新しい上限だけを覚えておく。
        if self.pending_seek.is_none()
            && let Some(p) = &self.player
        {
            p.set_max_output_size(Some(size));
        }
    }

    pub fn loaded(&self) -> bool {
        self.player.is_some()
    }

    pub fn play(&mut self, on: bool) {
        self.pump();
        if let Some(p) = &self.player {
            if on {
                p.play();
            } else {
                p.pause();
            }
        } else if self.opening {
            self.queued_play = Some(on);
        }
    }

    pub fn seek(&mut self, t: f64) {
        self.pump();
        if self.player.is_none() && self.opening {
            // 開き終わってからのシークにする（開く前の位置 0 で確認が進まないように）。
            self.queued_seek = Some(t);
            return;
        }
        if self.player.is_some() {
            let t = t.max(0.0);
            let before = self.frame().map(|f| f.pts);
            if let Some(p) = &self.player {
                p.seek(Duration::from_secs_f64(t));
            }
            // まだ一度もフレームが無いときは、最初に来たフレーム自体が新しい映像なので
            // 待つ必要はない。フレームがあるときだけ、その古い PTS を待ち除く。
            self.pending_seek = before.map(|before| PendingSeek { target: t, before });
        }
    }

    pub fn set_volume(&mut self, percent: u8, muted: bool) {
        self.volume = (percent, muted);
        if let Some(p) = &self.player {
            p.set_volume(percent as f32 / 100.0);
            p.set_muted(muted);
        }
    }

    /// 再生中か（描画の request_animation_frame を回すかの判断に使う）。
    pub fn playing(&mut self) -> bool {
        self.pump();
        // 開いている最中も再生中扱いにする: 描画の request_animation_frame が
        // 止まると pump の読み口自体が回らなくなり、開き終わりの取り込みが
        // 遅れうるため（開く時間はせいぜい数十〜数百 ms。無駄な描画はわずか）。
        if self.opening {
            return true;
        }
        self.player
            .as_ref()
            .is_some_and(|p| matches!(p.state(), alhazen_core::PlayerState::Playing))
    }

    /// 再生位置（秒）。確認に使うのは実際に復号された映像の PTS だけにし、
    /// シークが未完（映像が目標に追いついていない）の間は None。
    pub fn time(&mut self) -> Option<f64> {
        self.pump();
        let frame = self.frame()?;
        let waiting = self.pending_seek.is_some();
        let (pending, position) = position_from_frame(self.pending_seek, frame.pts);
        self.pending_seek = pending;
        if waiting
            && self.pending_seek.is_none()
            && let Some(p) = &self.player
        {
            // シーク中は変換器の作り直しを遅らせた出力サイズを、映像が追いついたところで反映する。
            p.set_max_output_size(Some(self.max_output_size));
        }
        position
    }

    /// 最新の復号済みフレーム（画面の描画用）。まだ無ければ None。
    pub fn frame(&mut self) -> Option<Frame> {
        self.pump();
        match self.player.as_ref()?.current_frame()? {
            VideoFrame::Bgra {
                width,
                height,
                bgra,
                pts,
            } => Some(Frame {
                width,
                height,
                bgra,
                pts: pts.as_secs_f64(),
            }),
            // frame_formats は既定（Bgra のみ）なので来ない。
            _ => None,
        }
    }
}

impl Drop for Alhazen {
    fn drop(&mut self) {
        // 終了待ち（最大 500ms）を UI スレッドで払わない。
        let retire = self.player.take();
        if retire.is_some() {
            let _ = self.loader.send(LoaderMsg::Retire(retire.map(Box::new)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seek_waits_for_a_new_frame_or_the_correct_same_frame() {
        let pending = PendingSeek {
            target: 100.0,
            before: 50.0,
        };
        assert!(!pending.arrived(50.0), "シーク前の古いフレーム");
        assert!(pending.arrived(50.02), "表示フレームが進んだ");
        assert!(
            pending.arrived(49.0),
            "後ろへのシークで表示フレームが戻った"
        );

        // 同じフレームの中への小さなシークでは、正しいフレームが変わらない。
        let subframe = PendingSeek {
            target: 100.05,
            before: 100.0,
        };
        assert!(subframe.arrived(100.0));

        // 目標から離れた同じ PTS は、エンジンがシークできなかった frozen frame なので待つ。
        let failed = PendingSeek {
            target: 100.0,
            before: 99.0,
        };
        assert!(!failed.arrived(99.0));
    }

    #[test]
    fn frozen_frame_pts_never_becomes_a_position() {
        let pending = PendingSeek {
            target: 100.0,
            before: 50.0,
        };
        // いくら時計が進んでも、映像 PTS がシーク前のままなら位置は無い。
        for _ in 0..1000 {
            let (still_pending, position) = position_from_frame(Some(pending), 50.0);
            assert_eq!(position, None);
            assert_eq!(still_pending, Some(pending));
        }
        let (still_pending, position) = position_from_frame(Some(pending), 50.02);
        assert_eq!(still_pending, None);
        assert_eq!(position, Some(50.02));
    }
}
