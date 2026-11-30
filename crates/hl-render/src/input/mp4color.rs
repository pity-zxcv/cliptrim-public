use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use hl_editlist::OutputTransfer;

const COLR_BOX_SIZE: u64 = 19;
const NCLX_BT709_LIMITED: [u8; 11] = [b'n', b'c', b'l', b'x', 0, 1, 0, 1, 0, 1, 0];
const VIDEO_SAMPLE_ENTRIES: [[u8; 4]; 4] = [*b"avc1", *b"hev1", *b"hvc1", *b"av01"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorTagReport {
    pub video_entries: usize,
    pub inserted: usize,
    pub rewritten: usize,
}

pub fn ensure_bt709_limited_colr(path: &Path) -> Result<ColorTagReport> {
    ensure_colr(path, &NCLX_BT709_LIMITED)
}

pub fn ensure_output_colr(path: &Path, transfer: OutputTransfer) -> Result<ColorTagReport> {
    let nclx = match transfer {
        OutputTransfer::Sdr => NCLX_BT709_LIMITED,
        OutputTransfer::Pq => [b'n', b'c', b'l', b'x', 0, 9, 0, 16, 0, 9, 0],
        OutputTransfer::Hlg => [b'n', b'c', b'l', b'x', 0, 9, 0, 18, 0, 9, 0],
    };
    ensure_colr(path, &nclx)
}

fn ensure_colr(path: &Path, expected_nclx: &[u8; 11]) -> Result<ColorTagReport> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .with_context(|| format!("open MP4 for color tagging {}", path.display()))?;
    let mut inserted = 0usize;
    let mut rewritten = 0usize;
    for _ in 0..64 {
        let scan = scan_file(&mut file, expected_nclx)?;
        let video_entries = scan.entries.len();
        if video_entries == 0 {
            bail!(
                "MP4 has no H.264/HEVC video sample entry: {}",
                path.display()
            );
        }
        if let Some(payload_offset) = scan.entries.iter().find_map(|entry| match entry {
            EntryColor::Incorrect { payload_offset } => Some(*payload_offset),
            _ => None,
        }) {
            file.seek(SeekFrom::Start(payload_offset))?;
            file.write_all(expected_nclx)?;
            rewritten += 1;
            continue;
        }
        if let Some(missing) = scan.entries.iter().find_map(|entry| match entry {
            EntryColor::Missing(missing) => Some(missing.clone()),
            _ => None,
        }) {
            shift_tail_forward(&mut file, missing.insert_at, COLR_BOX_SIZE, scan.file_size)?;
            file.seek(SeekFrom::Start(missing.insert_at))?;
            file.write_all(&colr_box(expected_nclx))?;
            for span in &missing.size_chain {
                add_to_box_size(&mut file, *span, COLR_BOX_SIZE)?;
            }
            inserted += 1;
            continue;
        }
        file.sync_data()?;
        return Ok(ColorTagReport {
            video_entries,
            inserted,
            rewritten,
        });
    }
    bail!(
        "MP4 color tagging did not converge after 64 passes: {}",
        path.display()
    );
}

#[derive(Clone, Copy, Debug)]
struct BoxSpan {
    offset: u64,
    size: u64,
    header_size: u64,
    kind: [u8; 4],
    sized_to_parent: bool,
}

impl BoxSpan {
    fn end(self) -> u64 {
        self.offset + self.size
    }

    fn content_start(self) -> u64 {
        self.offset + self.header_size
    }
}

struct ColorScan {
    file_size: u64,
    entries: Vec<EntryColor>,
}

#[derive(Clone, Debug)]
enum EntryColor {
    Correct,
    Incorrect { payload_offset: u64 },
    Missing(MissingColor),
}

#[derive(Clone, Debug)]
struct MissingColor {
    insert_at: u64,
    size_chain: Vec<BoxSpan>,
}

fn scan_file(file: &mut File, expected_nclx: &[u8; 11]) -> Result<ColorScan> {
    let file_size = file.metadata()?.len();
    let moov = find_top_level_moov(file, file_size)?;
    if moov.end() != file_size {
        bail!(
            "MP4 color tagging requires a final moov box (moov ends at {}, file size {})",
            moov.end(),
            file_size
        );
    }
    let mut entries = Vec::new();
    let mut pos = moov.content_start();
    while pos < moov.end() {
        let trak = read_box_header(file, pos, moov.end())?;
        if trak.kind == *b"trak" {
            scan_trak(file, trak, moov, expected_nclx, &mut entries)?;
        }
        pos = trak.end();
    }
    if pos != moov.end() {
        bail!("moov child boxes do not end exactly at the moov boundary");
    }
    Ok(ColorScan { file_size, entries })
}

fn scan_trak(
    file: &mut File,
    trak: BoxSpan,
    moov: BoxSpan,
    expected_nclx: &[u8; 11],
    entries: &mut Vec<EntryColor>,
) -> Result<()> {
    let Some(mdia) = find_child(file, trak, *b"mdia")? else {
        return Ok(());
    };
    let Some(minf) = find_child(file, mdia, *b"minf")? else {
        return Ok(());
    };
    let Some(stbl) = find_child(file, minf, *b"stbl")? else {
        return Ok(());
    };
    let Some(stsd) = find_child(file, stbl, *b"stsd")? else {
        return Ok(());
    };
    scan_stsd(
        file,
        stsd,
        stbl,
        minf,
        mdia,
        trak,
        moov,
        expected_nclx,
        entries,
    )
}

#[allow(clippy::too_many_arguments)]
fn scan_stsd(
    file: &mut File,
    stsd: BoxSpan,
    stbl: BoxSpan,
    minf: BoxSpan,
    mdia: BoxSpan,
    trak: BoxSpan,
    moov: BoxSpan,
    expected_nclx: &[u8; 11],
    entries: &mut Vec<EntryColor>,
) -> Result<()> {
    let fullbox_len = 8u64;
    if stsd.content_start() + fullbox_len > stsd.end() {
        bail!("stsd is too short for its full-box header and entry count");
    }
    file.seek(SeekFrom::Start(stsd.content_start()))?;
    let mut fullbox = [0u8; 8];
    file.read_exact(&mut fullbox)?;
    let entry_count = u32::from_be_bytes(fullbox[4..8].try_into().expect("fixed slice"));
    let mut pos = stsd.content_start() + fullbox_len;
    for _ in 0..entry_count {
        if pos + 8 > stsd.end() {
            bail!("stsd entry count exceeds the stsd box size");
        }
        let entry = read_box_header(file, pos, stsd.end())?;
        if VIDEO_SAMPLE_ENTRIES.contains(&entry.kind) {
            entries.push(scan_sample_entry(
                file,
                entry,
                stsd,
                stbl,
                minf,
                mdia,
                trak,
                moov,
                expected_nclx,
            )?);
        }
        pos = entry.end();
    }
    if pos != stsd.end() {
        bail!("stsd sample entries do not end exactly at the stsd boundary");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn scan_sample_entry(
    file: &mut File,
    entry: BoxSpan,
    stsd: BoxSpan,
    stbl: BoxSpan,
    minf: BoxSpan,
    mdia: BoxSpan,
    trak: BoxSpan,
    moov: BoxSpan,
    expected_nclx: &[u8; 11],
) -> Result<EntryColor> {
    const VISUAL_SAMPLE_ENTRY_FIELDS_LEN: u64 = 78;
    if entry.content_start() + VISUAL_SAMPLE_ENTRY_FIELDS_LEN > entry.end() {
        bail!(
            "video sample entry {} is too short",
            String::from_utf8_lossy(&entry.kind)
        );
    }
    let mut pos = entry.content_start() + VISUAL_SAMPLE_ENTRY_FIELDS_LEN;
    while pos < entry.end() {
        let child = read_box_header(file, pos, entry.end())?;
        if child.kind == *b"colr" {
            return classify_colr(file, child, expected_nclx);
        }
        pos = child.end();
    }
    if pos != entry.end() {
        bail!("video sample entry child boxes do not end exactly at the entry boundary");
    }
    Ok(EntryColor::Missing(MissingColor {
        insert_at: entry.end(),
        size_chain: vec![entry, stsd, stbl, minf, mdia, trak, moov],
    }))
}

fn classify_colr(file: &mut File, colr: BoxSpan, expected_nclx: &[u8; 11]) -> Result<EntryColor> {
    let payload_len = colr.size - colr.header_size;
    if payload_len < 11 {
        bail!("colr box is too short for nclx color information");
    }
    let payload_offset = colr.content_start();
    file.seek(SeekFrom::Start(payload_offset))?;
    let mut payload = [0u8; 11];
    file.read_exact(&mut payload)?;
    if payload[..4] != NCLX_BT709_LIMITED[..4] {
        bail!("colr box is not nclx; refusing to replace opaque color data");
    }
    if payload == *expected_nclx {
        Ok(EntryColor::Correct)
    } else {
        Ok(EntryColor::Incorrect { payload_offset })
    }
}

fn find_top_level_moov(file: &mut File, file_size: u64) -> Result<BoxSpan> {
    let mut pos = 0u64;
    while pos + 8 <= file_size {
        let span = read_box_header(file, pos, file_size)?;
        if span.kind == *b"moov" {
            return Ok(span);
        }
        pos = span.end();
    }
    bail!("MP4 has no top-level moov box")
}

fn find_child(file: &mut File, parent: BoxSpan, kind: [u8; 4]) -> Result<Option<BoxSpan>> {
    let mut pos = parent.content_start();
    while pos < parent.end() {
        let child = read_box_header(file, pos, parent.end())?;
        if child.kind == kind {
            return Ok(Some(child));
        }
        pos = child.end();
    }
    if pos != parent.end() {
        bail!(
            "{} child boxes do not end exactly at the box boundary",
            String::from_utf8_lossy(&parent.kind)
        );
    }
    Ok(None)
}

fn read_box_header(file: &mut File, offset: u64, parent_end: u64) -> Result<BoxSpan> {
    if offset + 8 > parent_end {
        bail!("truncated box header at byte {offset}");
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut head = [0u8; 8];
    file.read_exact(&mut head)?;
    let size32 = u32::from_be_bytes(head[0..4].try_into().expect("fixed slice"));
    let kind: [u8; 4] = head[4..8].try_into().expect("fixed slice");
    let (size, header_size, sized_to_parent) = match size32 {
        0 => (parent_end - offset, 8, true),
        1 => {
            let mut extended = [0u8; 8];
            file.read_exact(&mut extended)?;
            (u64::from_be_bytes(extended), 16, false)
        }
        value => (u64::from(value), 8, false),
    };
    if size < header_size {
        bail!(
            "{} box at byte {offset} has invalid size {size}",
            String::from_utf8_lossy(&kind)
        );
    }
    if offset + size > parent_end {
        bail!(
            "{} box at byte {offset} extends beyond its parent",
            String::from_utf8_lossy(&kind)
        );
    }
    Ok(BoxSpan {
        offset,
        size,
        header_size,
        kind,
        sized_to_parent,
    })
}

fn colr_box(expected_nclx: &[u8; 11]) -> [u8; COLR_BOX_SIZE as usize] {
    let mut out = [0u8; COLR_BOX_SIZE as usize];
    out[..4].copy_from_slice(&(COLR_BOX_SIZE as u32).to_be_bytes());
    out[4..8].copy_from_slice(b"colr");
    out[8..].copy_from_slice(expected_nclx);
    out
}

fn add_to_box_size(file: &mut File, span: BoxSpan, delta: u64) -> Result<()> {
    if span.sized_to_parent {
        return Ok(());
    }
    let new_size = span
        .size
        .checked_add(delta)
        .ok_or_else(|| anyhow::anyhow!("box size overflow"))?;
    match span.header_size {
        8 => {
            let value = u32::try_from(new_size).context("32-bit box size overflow")?;
            file.seek(SeekFrom::Start(span.offset))?;
            file.write_all(&value.to_be_bytes())?;
        }
        16 => {
            file.seek(SeekFrom::Start(span.offset + 8))?;
            file.write_all(&new_size.to_be_bytes())?;
        }
        other => bail!("unsupported box header size {other}"),
    }
    Ok(())
}

fn shift_tail_forward(file: &mut File, insert_at: u64, delta: u64, file_size: u64) -> Result<()> {
    if insert_at > file_size {
        bail!("insert position {insert_at} is beyond file size {file_size}");
    }
    let mut remaining = file_size - insert_at;
    let mut buffer = vec![0u8; 64 * 1024];
    while remaining > 0 {
        let chunk_len = remaining.min(buffer.len() as u64) as usize;
        let read_start = insert_at + remaining - chunk_len as u64;
        file.seek(SeekFrom::Start(read_start))?;
        file.read_exact(&mut buffer[..chunk_len])?;
        file.seek(SeekFrom::Start(read_start + delta))?;
        file.write_all(&buffer[..chunk_len])?;
        remaining -= chunk_len as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bx(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let size = payload.len() as u32 + 8;
        let mut out = Vec::new();
        out.extend_from_slice(&size.to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        out
    }

    fn video_entry(colr: Option<&[u8]>) -> Vec<u8> {
        let mut payload = vec![0u8; 78];
        payload.extend_from_slice(&bx(b"avcC", &[1, 66, 0, 42]));
        if let Some(colr) = colr {
            payload.extend_from_slice(colr);
        }
        bx(b"avc1", &payload)
    }

    fn test_mp4(entries: &[Vec<u8>]) -> Vec<u8> {
        let mut stsd_payload = vec![0u8; 4];
        stsd_payload.extend_from_slice(&(entries.len() as u32).to_be_bytes());
        for entry in entries {
            stsd_payload.extend_from_slice(entry);
        }
        let stsd = bx(b"stsd", &stsd_payload);
        let stbl = bx(b"stbl", &stsd);
        let minf = bx(b"minf", &stbl);
        let mdia = bx(b"mdia", &minf);
        let trak = bx(b"trak", &mdia);
        let moov = bx(b"moov", &trak);
        let mut file = bx(b"ftyp", b"isom\0\0\0\0isom");
        file.extend_from_slice(&bx(b"mdat", &[0u8; 8]));
        file.extend_from_slice(&moov);
        file
    }

    fn write_temp(bytes: &[u8]) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "hl-render-mp4color-test-{}-{}.mp4",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    use std::path::PathBuf;

    #[test]
    fn inserts_bt709_limited_colr_into_every_video_entry() {
        let path = write_temp(&test_mp4(&[video_entry(None), video_entry(None)]));
        let report = ensure_bt709_limited_colr(&path).unwrap();
        assert_eq!(report.video_entries, 2);
        assert_eq!(report.inserted, 2);
        assert_eq!(report.rewritten, 0);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.windows(4).filter(|w| *w == b"colr").count(), 2);
        let report = ensure_bt709_limited_colr(&path).unwrap();
        assert_eq!(report.inserted, 0);
        assert_eq!(report.rewritten, 0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn rewrites_wrong_nclx_without_changing_the_file_length() {
        let mut wrong = colr_box(&NCLX_BT709_LIMITED);
        wrong[8 + 10] = 0x80;
        let path = write_temp(&test_mp4(&[video_entry(Some(&wrong))]));
        let before = std::fs::metadata(&path).unwrap().len();
        let report = ensure_bt709_limited_colr(&path).unwrap();
        assert_eq!(report.inserted, 0);
        assert_eq!(report.rewritten, 1);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), before);
        let report = ensure_bt709_limited_colr(&path).unwrap();
        assert_eq!(report.rewritten, 0);
        let _ = std::fs::remove_file(path);
    }
}
