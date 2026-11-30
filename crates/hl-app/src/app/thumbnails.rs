use crate::app::*;

/// RGB の解析フレームを GPUI の BGRA 画像へ写す。
fn rgb_render_image(frame: hl_analysis::TimedRgbFrame) -> Option<Arc<RenderImage>> {
    let rgb = frame.frame;
    let mut bgra = Vec::with_capacity((rgb.width * rgb.height * 4) as usize);
    for [r, g, b] in rgb.rgb.as_chunks::<3>().0 {
        bgra.extend_from_slice(&[*b, *g, *r, 255]);
    }
    let buf = image::RgbaImage::from_raw(rgb.width, rgb.height, bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

impl HlAppView {
    /// 1 枚だけの縮小画像を裏で抜く。同じキーの重複投入と同時 2 件を超える抽出を避ける。
    pub(in crate::app) fn ensure_thumbnail(
        &mut self,
        key: String,
        path: PathBuf,
        time: f64,
        width: u32,
    ) {
        if self.thumbnails.contains_key(&key)
            || self.thumbnail_jobs.contains(&key)
            || self.thumbnail_failed.contains(&key)
        {
            return;
        }
        if self.thumbnail_jobs.len() >= 2 {
            return;
        }
        self.thumbnail_jobs.insert(key.clone());
        let tx = self.wake_tx.clone();
        std::thread::spawn(move || {
            let result = hl_analysis::extract_video_frames(&path, &[time], width)
                .map_err(|e| format!("{e:#}"))
                .and_then(|mut frames| {
                    if frames.is_empty() {
                        Err("縮小画像を作れません".to_string())
                    } else {
                        Ok(frames.remove(0))
                    }
                });
            let _ = tx.send_blocking(WorkEvent::Thumbnail { key, result });
        });
    }

    pub(in crate::app) fn thumbnail(&self, key: &str) -> Option<Arc<RenderImage>> {
        self.thumbnails.get(key).cloned()
    }

    pub(in crate::app) fn finish_thumbnail(
        &mut self,
        key: String,
        result: Result<hl_analysis::TimedRgbFrame, String>,
    ) {
        self.thumbnail_jobs.remove(&key);
        match result {
            Ok(frame) => {
                if let Some(img) = rgb_render_image(frame) {
                    self.thumbnails.insert(key, img);
                } else {
                    self.thumbnail_failed.insert(key);
                }
            }
            Err(_) => {
                self.thumbnail_failed.insert(key);
            }
        }
    }
}
