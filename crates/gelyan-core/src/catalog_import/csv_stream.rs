//! Streaming RFC 4180 reader for the import file (`product-csv-import.md` §3.1).
//!
//! - The file is never loaded in memory: records are read one at a time with the `csv` crate.
//! - A UTF-8 byte-order mark is removed; any byte sequence that is not UTF-8 is a file error.
//! - Records may end with LF or CRLF; line breaks inside quoted fields are kept as they are.
//! - Each record carries the **physical line number** where it starts, so a report line matches
//!   what a text editor shows even after multi-line descriptions.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use csv::{ByteRecord, ReaderBuilder};

/// File-level problem found while streaming the CSV.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CsvFileProblem {
    /// Not UTF-8 (`encoding_invalid`), at the physical line where it was found.
    Encoding { line: u64 },
    /// No header line, or no `sku` column (`header_missing_sku`).
    MissingSku,
    /// Empty or duplicated column name (`header_invalid`).
    InvalidHeader { column: String },
    /// I/O or unrecoverable parse failure.
    Unreadable { line: u64 },
}

/// One CSV record with the physical line where it starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvRecord {
    pub line: u64,
    pub fields: Vec<String>,
}

/// Streaming reader over a UTF-8 import file.
pub struct ImportCsvReader<R: Read> {
    inner: csv::Reader<LineCounter<BomSkipper<R>>>,
    lines: Arc<Mutex<LineState>>,
    header: Vec<String>,
    record: ByteRecord,
}

impl ImportCsvReader<File> {
    /// Open `path` and read its header line.
    pub fn open(path: &Path) -> Result<Self, CsvFileProblem> {
        let file = File::open(path).map_err(|_| CsvFileProblem::Unreadable { line: 0 })?;
        Self::new(file)
    }
}

impl<R: Read> ImportCsvReader<R> {
    /// Wrap `reader` and read its header line.
    pub fn new(reader: R) -> Result<Self, CsvFileProblem> {
        let lines = Arc::new(Mutex::new(LineState::default()));
        let mut inner = ReaderBuilder::new()
            .has_headers(false)
            .flexible(true)
            .delimiter(b',')
            .quote(b'"')
            .double_quote(true)
            .from_reader(LineCounter {
                inner: BomSkipper::new(reader),
                state: Arc::clone(&lines),
                offset: 0,
            });
        let mut record = ByteRecord::new();
        let has_header = inner
            .read_byte_record(&mut record)
            .map_err(|err| map_csv_error(&err))?;
        if !has_header {
            return Err(CsvFileProblem::MissingSku);
        }
        let line = 1;
        let mut header = Vec::with_capacity(record.len());
        for raw in &record {
            let name = std::str::from_utf8(raw)
                .map_err(|_| CsvFileProblem::Encoding { line })?
                .trim()
                .to_owned();
            if name.is_empty() || header.contains(&name) {
                return Err(CsvFileProblem::InvalidHeader { column: name });
            }
            header.push(name);
        }
        if !header.iter().any(|h| h == "sku") {
            return Err(CsvFileProblem::MissingSku);
        }
        Ok(Self {
            inner,
            lines,
            header,
            record,
        })
    }

    /// Column names of the header line, trimmed.
    #[must_use]
    pub fn header(&self) -> &[String] {
        &self.header
    }

    /// Next record, or `Ok(None)` at the end of the file.
    pub fn next_record(&mut self) -> Result<Option<CsvRecord>, CsvFileProblem> {
        loop {
            let more = self
                .inner
                .read_byte_record(&mut self.record)
                .map_err(|err| self.map_error(&err))?;
            if !more {
                return Ok(None);
            }
            let start = self.record.position().map_or(0, csv::Position::byte);
            let line = lock(&self.lines).line_at(start);
            // A blank physical line between records is not a record.
            if self.record.len() == 1 && self.record.get(0).is_some_and(<[u8]>::is_empty) {
                continue;
            }
            let mut fields = Vec::with_capacity(self.record.len());
            for raw in &self.record {
                let text = std::str::from_utf8(raw).map_err(|err| CsvFileProblem::Encoding {
                    line: line + count_newlines(raw, err.valid_up_to()),
                })?;
                fields.push(text.to_owned());
            }
            return Ok(Some(CsvRecord { line, fields }));
        }
    }
}

fn count_newlines(raw: &[u8], up_to: usize) -> u64 {
    raw.get(..up_to)
        .map_or(0, |b| b.iter().filter(|c| **c == b'\n').count() as u64)
}

impl<R: Read> ImportCsvReader<R> {
    fn map_error(&self, err: &csv::Error) -> CsvFileProblem {
        let line = err
            .position()
            .map_or(0, |pos| lock(&self.lines).line_at(pos.byte()));
        match err.kind() {
            csv::ErrorKind::Utf8 { .. } => CsvFileProblem::Encoding { line },
            _ => CsvFileProblem::Unreadable { line },
        }
    }
}

fn map_csv_error(err: &csv::Error) -> CsvFileProblem {
    let line = err.position().map_or(0, csv::Position::line);
    match err.kind() {
        csv::ErrorKind::Utf8 { .. } => CsvFileProblem::Encoding { line },
        _ => CsvFileProblem::Unreadable { line },
    }
}

/// Physical-line bookkeeping: offsets of the LF bytes read ahead by the CSV parser that are
/// not yet behind the current record, plus the count of those already passed. The `csv`
/// crate's own line counter does not count every CRLF, so lines are counted here.
#[derive(Default)]
struct LineState {
    pending: VecDeque<u64>,
    passed: u64,
}

impl LineState {
    /// Physical line (1-based) of a record whose parser position is `offset`. After a CRLF
    /// terminator the parser reports the record as starting on that terminator's LF, so an LF
    /// *at* `offset` is already behind the record (a record never starts with a real LF).
    fn line_at(&mut self, offset: u64) -> u64 {
        while self.pending.front().is_some_and(|lf| *lf <= offset) {
            self.pending.pop_front();
            self.passed += 1;
        }
        self.passed + 1
    }
}

/// Records the absolute offset of every LF byte it hands to the CSV parser.
struct LineCounter<R: Read> {
    inner: R,
    state: Arc<Mutex<LineState>>,
    offset: u64,
}

impl<R: Read> Read for LineCounter<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        let mut state = lock(&self.state);
        for (i, byte) in buf[..n].iter().enumerate() {
            if *byte == b'\n' {
                state.pending.push_back(self.offset + i as u64);
            }
        }
        self.offset += n as u64;
        Ok(n)
    }
}

/// The line state is only touched by the reader's own thread; a poisoned lock still holds
/// consistent counters.
fn lock(state: &Mutex<LineState>) -> MutexGuard<'_, LineState> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Removes a leading UTF-8 byte-order mark.
struct BomSkipper<R: Read> {
    inner: BufReader<R>,
    checked: bool,
}

impl<R: Read> BomSkipper<R> {
    fn new(inner: R) -> Self {
        Self {
            inner: BufReader::with_capacity(64 * 1024, inner),
            checked: false,
        }
    }
}

impl<R: Read> Read for BomSkipper<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !self.checked {
            self.checked = true;
            let head = self.inner.fill_buf()?;
            if head.starts_with(&[0xEF, 0xBB, 0xBF]) {
                self.inner.consume(3);
            }
        }
        self.inner.read(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(data: &[u8]) -> Result<(Vec<String>, Vec<CsvRecord>), CsvFileProblem> {
        let mut reader = ImportCsvReader::new(data)?;
        let header = reader.header().to_vec();
        let mut out = Vec::new();
        while let Some(rec) = reader.next_record()? {
            out.push(rec);
        }
        Ok((header, out))
    }

    #[test]
    fn bom_is_removed_and_header_is_trimmed() {
        let (header, rows) = read_all(b"\xEF\xBB\xBFsku, name \nA,B\n").unwrap();
        assert_eq!(header, vec!["sku", "name"]);
        assert_eq!(rows[0].fields, vec!["A", "B"]);
        assert_eq!(rows[0].line, 2);
    }

    #[test]
    fn physical_lines_count_line_breaks_inside_quoted_fields() {
        let data = b"sku,description\nA,\"<p>un</p>\r\n<p>deux</p>\r\n<p>trois</p>\"\nB,simple\r\nC,\"x\ny\"\n";
        let (_, rows) = read_all(data).unwrap();
        assert_eq!(
            rows.iter().map(|r| r.line).collect::<Vec<_>>(),
            vec![2, 5, 6]
        );
        assert_eq!(
            rows[0].fields[1],
            "<p>un</p>\r\n<p>deux</p>\r\n<p>trois</p>"
        );
        assert_eq!(rows[2].fields[1], "x\ny");
    }

    #[test]
    fn doubled_quotes_and_commas_inside_quotes() {
        let (_, rows) = read_all(b"sku,name\nA,\"Pull \"\"doux\"\", laine\"\n").unwrap();
        assert_eq!(rows[0].fields[1], "Pull \"doux\", laine");
    }

    #[test]
    fn ragged_rows_are_returned_for_the_caller_to_report() {
        let (_, rows) = read_all(b"sku,name,price\nA,B\nC,D,1,extra\n").unwrap();
        assert_eq!(rows[0].fields.len(), 2);
        assert_eq!(rows[1].fields.len(), 4);
    }

    #[test]
    fn latin1_is_an_encoding_error_with_its_line() {
        let err = read_all(b"sku,name\nA,ok\nB,caf\xE9\n").unwrap_err();
        assert_eq!(err, CsvFileProblem::Encoding { line: 3 });
    }

    #[test]
    fn header_without_sku_or_duplicated() {
        assert_eq!(
            read_all(b"name\nA\n").unwrap_err(),
            CsvFileProblem::MissingSku
        );
        assert_eq!(read_all(b"").unwrap_err(), CsvFileProblem::MissingSku);
        assert_eq!(
            read_all(b"sku,name,name\n").unwrap_err(),
            CsvFileProblem::InvalidHeader {
                column: "name".to_owned()
            }
        );
    }

    proptest::proptest! {
        /// The physical line of each record equals 1 + the number of LF before it, whatever
        /// the multi-line fields in between.
        #[test]
        fn record_lines_match_a_text_editor(cells in proptest::collection::vec(
            proptest::collection::vec("[a-z\\r\\n\",]{0,6}", 2..=2), 1..12
        ), crlf in proptest::bool::ANY) {
            let eol = if crlf { "\r\n" } else { "\n" };
            let mut text = format!("sku,v{eol}");
            let mut expected = Vec::new();
            for (i, row) in cells.iter().enumerate() {
                expected.push(1 + text.matches('\n').count() as u64);
                let quoted: Vec<String> = std::iter::once(format!("S{i}"))
                    .chain(row.iter().skip(1).map(|c| format!("\"{}\"", c.replace('"', "\"\""))))
                    .collect();
                text.push_str(&quoted.join(","));
                text.push_str(eol);
            }
            let (_, rows) = read_all(text.as_bytes()).unwrap();
            proptest::prop_assert_eq!(rows.iter().map(|r| r.line).collect::<Vec<_>>(), expected);
            for (row, cell) in rows.iter().zip(cells.iter()) {
                proptest::prop_assert_eq!(&row.fields[1], &cell[1]);
            }
        }
    }
}
