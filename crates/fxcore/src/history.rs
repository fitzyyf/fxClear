use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

use crate::models::{HistoryRecord, RemovalMode, RemovalReport};
use crate::safety::home_dir;

pub fn history_file() -> PathBuf {
    home_dir().join("Library/Application Support/fxClear/history.jsonl")
}

pub fn append_history(rec: &HistoryRecord) -> std::io::Result<()> {
    let path = history_file();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    let line = serde_json::to_string(rec).unwrap_or_default();
    writeln!(f, "{line}")
}

pub fn load_history() -> Vec<HistoryRecord> {
    let path = history_file();
    let Ok(text) = fs::read_to_string(path) else { return Vec::new() };
    let mut items: Vec<HistoryRecord> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<HistoryRecord>(l).ok())
        .collect();
    items.reverse();
    items.truncate(300);
    items
}

pub fn make_record(title: &str, mode: RemovalMode, report: &RemovalReport) -> HistoryRecord {
    let ts = crate::fsutil::now_timestamp();
    let id = format!("{}-{}", ts, std::process::id());
    HistoryRecord {
        id,
        timestamp: ts,
        date_text: crate::fsutil::format_local_datetime(ts),
        title: title.to_string(),
        mode: mode.label().to_string(),
        requested_count: report.requested_count,
        trashed_count: report.trashed_count,
        deleted_count: report.deleted_count,
        failed_count: report.failed_count,
        freed_bytes: report.freed_bytes,
        trashed_bytes: report.trashed_bytes,
        failures: report.failures.clone(),
    }
}
