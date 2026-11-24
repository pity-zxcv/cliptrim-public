//! 邏｢蠑輔・騾溷ｺｦ繧・ffprobe 邨瑚ｷｯ縺ｨ繝阪う繝・ぅ繝也ｵ瑚ｷｯ縺ｧ豈碑ｼ・☆繧区､懆ｨｼ逕ｨ縲・
//! 菴ｿ縺・婿: cargo run -p cliptrim-media --example bench_index -- <mp4>

use cliptrim_media::index::ffprobe_indexer::FfprobePacketIndexer;
use cliptrim_media::native::NativePacketIndexer;
use std::time::Instant;

fn main() {
    let path = std::env::args().nth(1).expect("usage: bench_index <mp4>");

    let mut indexer = FfprobePacketIndexer::create_default();
    indexer.enable_disk_cache = false;
    indexer.enable_in_memory_reuse = false;
    let clock = Instant::now();
    let result = indexer.build(&path, None);
    let ffprobe_elapsed = clock.elapsed();
    match &result {
        Ok(index) => {
            let packets: usize = index.tracks().iter().map(|t| t.packets().len()).sum();
            println!(
                "ffprobe: {:?} ({} tracks, {} packets)",
                ffprobe_elapsed,
                index.tracks().len(),
                packets
            );
        }
        Err(error) => println!("ffprobe: 螟ｱ謨・{error:?}"),
    }

    let native = NativePacketIndexer::new();
    let clock = Instant::now();
    let result = native.build(&path, None);
    let native_elapsed = clock.elapsed();
    match &result {
        Ok(index) => {
            let packets: usize = index.tracks().iter().map(|t| t.packets().len()).sum();
            println!(
                "native:  {:?} ({} tracks, {} packets)",
                native_elapsed,
                index.tracks().len(),
                packets
            );
        }
        Err(error) => println!("native:  螟ｱ謨・{error:?}"),
    }
}
