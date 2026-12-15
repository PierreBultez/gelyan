//! Import report (`product-csv-import.md` §6).
//!
//! Entries are buffered per batch and appended to `report.jsonl` in the import's private folder
//! only when the batch commits, so a resumed run never shows the lines of a rolled-back batch.
//! Repeated warnings (an ignored column, an unknown attribute code…) are **grouped**: one entry
//! with the first line and a count. The downloadable `report.csv` escapes every cell that a
//! spreadsheet would run as a formula. Messages are French and never contain server paths or
//! unsanitised HTML.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;

use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};

use super::model::{ReportCode, Severity};

/// Longest cell value quoted in a message.
const MAX_QUOTED_CHARS: usize = 80;

/// One report line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportEntry {
    /// Physical line of the CSV (`None` for file-level entries).
    pub line: Option<u64>,
    pub sku: Option<String>,
    pub column: Option<String>,
    pub severity: Severity,
    pub code: ReportCode,
    pub message: String,
    /// Occurrences represented by this entry (> 1 for grouped warnings).
    pub count: u64,
}

impl ReportEntry {
    #[must_use]
    pub fn new(
        severity: Severity,
        code: ReportCode,
        line: Option<u64>,
        sku: Option<&str>,
        column: Option<&str>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            line,
            sku: sku.map(str::to_owned),
            column: column.map(str::to_owned),
            severity,
            code,
            message: message.into(),
            count: 1,
        }
    }
}

/// Quote a cell value in a message, shortened and without control characters.
#[must_use]
pub fn quote(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    let mut short: String = trimmed.chars().take(MAX_QUOTED_CHARS).collect();
    if trimmed.chars().count() > MAX_QUOTED_CHARS {
        short.push('…');
    }
    format!("« {short} »")
}

/// Entries of one batch (or one check pass), with grouped warnings merged by key.
#[derive(Debug, Default, Clone)]
pub struct ReportBuffer {
    pub entries: Vec<ReportEntry>,
    /// Grouped entries keyed by `(code, column, message)`.
    pub grouped: BTreeMap<(ReportCode, String, String), ReportEntry>,
}

impl ReportBuffer {
    pub fn push(&mut self, entry: ReportEntry) {
        self.entries.push(entry);
    }

    /// Add an entry that is shown once with a count (§6 "Repeated warnings are grouped").
    pub fn push_grouped(&mut self, entry: ReportEntry) {
        let key = (
            entry.code,
            entry.column.clone().unwrap_or_default(),
            entry.message.clone(),
        );
        self.grouped
            .entry(key)
            .and_modify(|e| e.count += entry.count)
            .or_insert(entry);
    }

    #[must_use]
    pub fn error_count(&self) -> u64 {
        self.entries
            .iter()
            .chain(self.grouped.values())
            .filter(|e| e.severity == Severity::Error)
            .map(|e| e.count)
            .sum()
    }

    /// Merge another buffer into this one (per-SKU buffers into the batch buffer).
    pub fn absorb(&mut self, other: ReportBuffer) {
        self.entries.extend(other.entries);
        for (_, entry) in other.grouped {
            self.push_grouped(entry);
        }
    }

    /// Fold `grouped` into a persisted list (checkpoint) and return the merged list.
    #[must_use]
    pub fn merge_grouped_into(&self, persisted: &[ReportEntry]) -> Vec<ReportEntry> {
        let mut merged: BTreeMap<(ReportCode, String, String), ReportEntry> = persisted
            .iter()
            .map(|e| {
                (
                    (
                        e.code,
                        e.column.clone().unwrap_or_default(),
                        e.message.clone(),
                    ),
                    e.clone(),
                )
            })
            .collect();
        for (key, entry) in &self.grouped {
            merged
                .entry(key.clone())
                .and_modify(|e| e.count += entry.count)
                .or_insert_with(|| entry.clone());
        }
        merged.into_values().collect()
    }
}

/// Severity totals of a list of entries.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SeverityTotals {
    pub errors: u64,
    pub warnings: u64,
    pub infos: u64,
}

impl SeverityTotals {
    pub fn add(&mut self, entry: &ReportEntry) {
        match entry.severity {
            Severity::Error => self.errors += entry.count,
            Severity::Warning => self.warnings += entry.count,
            Severity::Info => self.infos += entry.count,
        }
    }
}

/// Append entries to `report.jsonl`; returns the new file length.
pub fn append_jsonl(path: &Path, entries: &[ReportEntry]) -> Result<u64, GelyanError> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(io_err)?;
    let mut buf = Vec::new();
    for entry in entries {
        serde_json::to_writer(&mut buf, entry).map_err(|err| GelyanError::Internal {
            message: format!("report serialisation failed: {err}"),
        })?;
        buf.push(b'\n');
    }
    file.write_all(&buf).map_err(io_err)?;
    file.sync_data().map_err(io_err)?;
    Ok(file.metadata().map_err(io_err)?.len())
}

/// Truncate `report.jsonl` to a committed length (resumed run) or create it empty.
pub fn truncate_jsonl(path: &Path, len: u64) -> Result<(), GelyanError> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(io_err)?;
    // Only ever shorten: padding a short report with NUL bytes would corrupt it.
    if file.metadata().map_err(io_err)?.len() > len {
        file.set_len(len).map_err(io_err)?;
    }
    file.sync_data().map_err(io_err)
}

/// Filter applied when reading report entries for the Admin table.
#[derive(Debug, Clone, Copy, Default)]
pub struct ReportFilter {
    pub severity: Option<Severity>,
    pub offset: u64,
    pub limit: u64,
}

/// A page of report entries and the total matching the filter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportPage {
    pub total: u64,
    pub entries: Vec<ReportEntry>,
}

/// Read a page of `grouped` then `report.jsonl` entries (streamed, never loaded whole).
/// `committed`: length of `report.jsonl` the checkpoint vouches for (`None`: the whole file).
/// Lines past it belong to a batch that did not commit.
pub fn read_report_page(
    jsonl: &Path,
    grouped: &[ReportEntry],
    filter: ReportFilter,
    committed: Option<u64>,
) -> Result<ReportPage, GelyanError> {
    let mut total = 0_u64;
    let mut entries = Vec::new();
    let mut consider = |entry: ReportEntry| {
        if filter.severity.is_some_and(|s| s != entry.severity) {
            return;
        }
        if total >= filter.offset && (entries.len() as u64) < filter.limit {
            entries.push(entry);
        }
        total += 1;
    };
    for entry in grouped {
        consider(entry.clone());
    }
    if let Ok(file) = std::fs::File::open(jsonl) {
        for line in BufReader::new(file.take(committed.unwrap_or(u64::MAX))).lines() {
            let line = line.map_err(io_err)?;
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(entry) = serde_json::from_str::<ReportEntry>(&line) {
                consider(entry);
            }
        }
    }
    Ok(ReportPage { total, entries })
}

/// Write the downloadable `report.csv` from the grouped entries and `report.jsonl`.
pub fn write_report_csv(
    jsonl: &Path,
    grouped: &[ReportEntry],
    out: &Path,
    committed: Option<u64>,
) -> Result<(), GelyanError> {
    let tmp = out.with_extension("csv.tmp");
    {
        let file = std::fs::File::create(&tmp).map_err(io_err)?;
        let mut writer = csv::WriterBuilder::new()
            .terminator(csv::Terminator::CRLF)
            .from_writer(std::io::BufWriter::new(file));
        // UTF-8 BOM so spreadsheet software opens the French text correctly.
        writer.write_field("\u{feff}ligne").map_err(csv_err)?;
        for h in [
            "sku",
            "colonne",
            "gravité",
            "code",
            "message",
            "occurrences",
        ] {
            writer.write_field(h).map_err(csv_err)?;
        }
        writer.write_record(None::<&[u8]>).map_err(csv_err)?;
        let mut write_entry = |entry: &ReportEntry| -> Result<(), GelyanError> {
            let row = [
                entry.line.map(|l| l.to_string()).unwrap_or_default(),
                entry.sku.clone().unwrap_or_default(),
                entry.column.clone().unwrap_or_default(),
                entry.severity.label_fr().to_owned(),
                entry.code.as_str().to_owned(),
                entry.message.clone(),
                entry.count.to_string(),
            ];
            writer
                .write_record(row.iter().map(|c| escape_formula(c)))
                .map_err(csv_err)
        };
        for entry in grouped {
            write_entry(entry)?;
        }
        if let Ok(file) = std::fs::File::open(jsonl) {
            for line in BufReader::new(file.take(committed.unwrap_or(u64::MAX))).lines() {
                let line = line.map_err(io_err)?;
                if let Ok(entry) = serde_json::from_str::<ReportEntry>(&line) {
                    write_entry(&entry)?;
                }
            }
        }
        writer.flush().map_err(io_err)?;
    }
    std::fs::rename(&tmp, out).map_err(io_err)
}

/// Prefix a cell with `'` when a spreadsheet would run it as a formula (§6).
#[must_use]
pub fn escape_formula(cell: &str) -> String {
    match cell.chars().next() {
        Some('=' | '+' | '-' | '@' | '\t' | '\r') => format!("'{cell}"),
        _ => cell.to_owned(),
    }
}

fn io_err(err: std::io::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("import report I/O failed: {}", err.kind()),
    }
}

fn csv_err(err: csv::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("import report CSV failed: {}", csv_error_kind(&err)),
    }
}

fn csv_error_kind(err: &csv::Error) -> &'static str {
    match err.kind() {
        csv::ErrorKind::Io(_) => "io",
        _ => "format",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formula_cells_are_escaped() {
        for (raw, expected) in [
            ("=SUM(A1)", "'=SUM(A1)"),
            ("+33", "'+33"),
            ("-2", "'-2"),
            ("@cmd", "'@cmd"),
            ("\tx", "'\tx"),
            ("\rx", "'\rx"),
            ("SKU-1", "SKU-1"),
            ("", ""),
        ] {
            assert_eq!(escape_formula(raw), expected);
        }
    }

    #[test]
    fn grouped_warnings_count_once_per_key() {
        let mut buf = ReportBuffer::default();
        for line in [2, 3, 4] {
            buf.push_grouped(ReportEntry::new(
                Severity::Warning,
                ReportCode::ColumnIgnored,
                Some(line),
                None,
                Some("msrp_price"),
                "Colonne ignorée",
            ));
        }
        assert_eq!(buf.grouped.len(), 1);
        let entry = buf.grouped.values().next().unwrap();
        assert_eq!(entry.count, 3);
        assert_eq!(entry.line, Some(2));
        let merged = buf.merge_grouped_into(std::slice::from_ref(entry));
        assert_eq!(merged[0].count, 6);
    }

    #[test]
    fn quoted_values_are_shortened_and_cleaned() {
        assert_eq!(quote(" Rouge\n"), "« Rouge »");
        assert!(
            quote(&"x".repeat(200)).ends_with("…»") || quote(&"x".repeat(200)).ends_with("… »")
        );
    }

    #[test]
    fn csv_report_round_trip_with_escaping() {
        let dir = std::env::temp_dir().join(format!("gelyan-report-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let jsonl = dir.join("report.jsonl");
        truncate_jsonl(&jsonl, 0).unwrap();
        let entries = vec![ReportEntry::new(
            Severity::Error,
            ReportCode::LabelUnknown,
            Some(7),
            Some("=HYPERLINK(\"x\")"),
            Some("visibility"),
            "Libellé « Partout » inconnu",
        )];
        let len = append_jsonl(&jsonl, &entries).unwrap();
        assert!(len > 0);
        let out = dir.join("report.csv");
        write_report_csv(&jsonl, &[], &out, None).unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.contains("'=HYPERLINK"), "{text}");
        assert!(text.contains("label_unknown"));
        let page = read_report_page(
            &jsonl,
            &[],
            ReportFilter {
                severity: Some(Severity::Error),
                offset: 0,
                limit: 10,
            },
            None,
        )
        .unwrap();
        assert_eq!(page.total, 1);
        // Lines past the committed length are not shown (P14D-019).
        let none = read_report_page(
            &jsonl,
            &[],
            ReportFilter {
                severity: None,
                offset: 0,
                limit: 10,
            },
            Some(0),
        )
        .unwrap();
        assert_eq!(none.total, 0);
        truncate_jsonl(&jsonl, 0).unwrap();
        assert_eq!(std::fs::metadata(&jsonl).unwrap().len(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
