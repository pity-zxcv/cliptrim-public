// elst ボックスの中身を出す診断用（試験・差分調査のみ。製品コードではない）。
use cliptrim_media::native::mp4::read_header;

fn main() {
    for path in std::env::args().skip(1) {
        println!("== {path}");
        match read_header(std::path::Path::new(&path)) {
            Err(e) => println!("  read_header error: {e}"),
            Ok(header) => {
                for (i, trak) in header.moov.trak_boxes.iter().enumerate() {
                    let handler = String::from_utf8_lossy(&trak.mdia_box.hdlr_box.handler_type);
                    match trak.edts_box.as_ref().and_then(|e| e.elst_box.as_ref()) {
                        None => println!("  trak[{i}] {handler}: no elst"),
                        Some(elst) => {
                            println!("  trak[{i}] {handler}: elst entries={}", elst.entries.len());
                            for e in &elst.entries {
                                println!(
                                    "    segment_duration={} media_time={} media_rate={:?}",
                                    e.edit_duration, e.media_time, e.media_rate
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
