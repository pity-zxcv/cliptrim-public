//! `AtomicJsonFileTests` の Rust 移植（technical-spec §10: 一時ファイル→置換）。

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cliptrim_storage::atomic_json;
use common::TempRoot;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
struct Payload {
    #[serde(rename = "Value")]
    value: String,
    #[serde(rename = "Number")]
    number: i32,
}

fn payload(value: &str, number: i32) -> Payload {
    Payload {
        value: value.to_string(),
        number,
    }
}

#[test]
fn write_then_read_round_trips() {
    let root = TempRoot::new("atomic");
    let path = root.join("a.json");

    atomic_json::write(&path, &payload("abc", 42)).unwrap();

    let read: Option<Payload> = atomic_json::read(&path).unwrap();
    let read = read.unwrap();
    assert_eq!("abc", read.value);
    assert_eq!(42, read.number);
}

#[test]
fn read_accepts_utf8_bom() {
    // BOM 付き UTF-8 で保存された JSON も読める（C# File.ReadAllText と同じ扱い）。
    let root = TempRoot::new("atomic");
    let path = root.join("bom.json");
    std::fs::write(&path, "\u{feff}{\"Value\":\"b\",\"Number\":7}").unwrap();

    let read: Option<Payload> = atomic_json::read(&path).unwrap();
    let read = read.unwrap();
    assert_eq!("b", read.value);
    assert_eq!(7, read.number);
}

#[test]
fn read_empty_or_whitespace_returns_none() {
    let root = TempRoot::new("atomic");
    for (name, bytes) in [("empty.json", &b""[..]), ("space.json", &b" \r\n\t"[..])] {
        let path = root.join(name);
        std::fs::write(&path, bytes).unwrap();
        let read: Option<Payload> = atomic_json::read(&path).unwrap();
        assert!(read.is_none());
    }
}

#[test]
fn read_invalid_utf8_is_invalid_data() {
    let root = TempRoot::new("atomic");
    let path = root.join("invalid.json");
    std::fs::write(&path, [0xFF, 0xFE, 0x00]).unwrap();

    let error = atomic_json::read::<Payload>(&path).unwrap_err();
    assert_eq!(std::io::ErrorKind::InvalidData, error.kind());
}

#[test]
fn write_leaves_no_temp_files() {
    let root = TempRoot::new("atomic");
    atomic_json::write(&root.join("b.json"), &payload("x", 1)).unwrap();

    let mut names: Vec<String> = std::fs::read_dir(root.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(vec!["b.json"], names);
}

#[test]
fn write_while_another_handle_is_open_succeeds() {
    // 宛先を共有（ReadWrite|Delete）で開いたまま置換できて、失敗時は retry する。
    let root = TempRoot::new("atomic");
    let path = root.join("c.json");
    atomic_json::write(&path, &payload("before", 1)).unwrap();

    let _handle = std::fs::File::open(&path).unwrap();

    atomic_json::write(&path, &payload("after", 2)).unwrap();

    let read: Option<Payload> = atomic_json::read(&path).unwrap();
    assert_eq!("after", read.unwrap().value);
}

#[test]
fn concurrent_reads_and_writes_do_not_fail() {
    let root = TempRoot::new("atomic");
    let path = root.join("d.json");
    atomic_json::write(&path, &payload("0", 0)).unwrap();

    let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));

    let reader = {
        let (errors, stop, path) = (errors.clone(), stop.clone(), path.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if let Err(e) = atomic_json::read::<Payload>(&path) {
                    errors.lock().unwrap().push(e.to_string());
                }
            }
        })
    };
    let writer = {
        let (errors, stop, path) = (errors.clone(), stop.clone(), path.clone());
        std::thread::spawn(move || {
            let mut counter = 0;
            while !stop.load(Ordering::Relaxed) {
                if let Err(e) = atomic_json::write(&path, &payload(&counter.to_string(), counter)) {
                    errors.lock().unwrap().push(e.to_string());
                }
                counter += 1;
            }
        })
    };

    std::thread::sleep(Duration::from_secs(2));
    stop.store(true, Ordering::Relaxed);
    reader.join().unwrap();
    writer.join().unwrap();

    assert!(errors.lock().unwrap().is_empty());
}
