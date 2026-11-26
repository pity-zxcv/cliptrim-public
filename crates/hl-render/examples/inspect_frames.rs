use std::path::PathBuf;

use hl_render::synthetic::{decode_nv12_frames, frame_index};

fn main() {
    let path = PathBuf::from(std::env::args().nth(1).expect("path"));
    let frames = decode_nv12_frames(&path, 130).unwrap();
    println!("{} frames", frames.len());
    for (i, frame) in frames.iter().take(32).enumerate() {
        let y = frame.height as usize / 8;
        let samples: Vec<u8> = (0..8)
            .map(|bit| {
                let x = ((bit as f64 + 0.5) / 8.0 * frame.width as f64) as usize;
                frame.y_at(x.min(frame.width as usize - 1), y)
            })
            .collect();
        println!(
            "decode-order {i}: barcode {} lower-mean {:.2} samples {:?}",
            frame_index(frame),
            frame.mean_luma_rows(frame.height as usize / 4, frame.height as usize),
            samples
        );
    }
}
