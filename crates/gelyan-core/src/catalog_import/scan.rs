//! Groups the streamed CSV records by SKU (`product-csv-import.md` §3.2).
//!
//! The rows of one SKU are contiguous: the global row (empty store-view code) first, then the
//! store-view overrides. A SKU that reappears later, a row with a different number of fields
//! and a row without SKU are row errors; the file itself is never held in memory (only the set
//! of SKUs already seen, to detect a non-contiguous SKU).

use std::collections::HashSet;
use std::io::Read;

use super::csv_stream::{CsvFileProblem, ImportCsvReader};
use super::magento::{ColumnIndex, SourceRow, col};
use super::model::{MAX_SKU_CHARS, ReportCode, Severity};
use super::report::{ReportEntry, quote};

/// File-level stop of the scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanStop {
    Csv(CsvFileProblem),
    TooManyRows { limit: u64 },
}

/// The rows of one SKU, in file order.
#[derive(Debug, Clone)]
pub struct SkuGroup {
    /// 0-based position of the group among the groups of the file (checkpoint unit).
    pub ordinal: u64,
    pub sku: String,
    pub rows: Vec<SourceRow>,
    /// Row errors found while grouping (the group is not imported when non-empty).
    pub errors: Vec<ReportEntry>,
}

impl SkuGroup {
    #[must_use]
    pub fn first_line(&self) -> u64 {
        self.rows.first().map_or(0, |r| r.line)
    }

    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty() && !self.rows.is_empty()
    }
}

/// Streaming grouper over the import file.
pub struct GroupScanner<R: Read> {
    reader: ImportCsvReader<R>,
    columns: ColumnIndex,
    pending: Option<SourceRow>,
    seen: HashSet<String>,
    rows_read: u64,
    max_rows: u64,
    next_ordinal: u64,
    done: bool,
    /// Limit reached while reading ahead: raised by the next call to `next_group`.
    stop: Option<ScanStop>,
}

impl<R: Read> GroupScanner<R> {
    pub fn new(reader: ImportCsvReader<R>, max_rows: u64) -> Self {
        let columns = ColumnIndex::new(reader.header());
        Self {
            reader,
            columns,
            pending: None,
            seen: HashSet::new(),
            rows_read: 0,
            max_rows,
            next_ordinal: 0,
            done: false,
            stop: None,
        }
    }

    #[must_use]
    pub fn columns(&self) -> &ColumnIndex {
        &self.columns
    }

    #[must_use]
    pub fn rows_read(&self) -> u64 {
        self.rows_read
    }

    fn next_row(&mut self) -> Result<Option<SourceRow>, ScanStop> {
        if let Some(row) = self.pending.take() {
            return Ok(Some(row));
        }
        let Some(record) = self.reader.next_record().map_err(ScanStop::Csv)? else {
            return Ok(None);
        };
        self.rows_read += 1;
        if self.rows_read > self.max_rows {
            self.stop = Some(ScanStop::TooManyRows {
                limit: self.max_rows,
            });
            return Ok(None);
        }
        Ok(Some(SourceRow {
            line: record.line,
            fields: record.fields,
        }))
    }

    /// Next SKU group, or `None` at the end of the file.
    pub fn next_group(&mut self) -> Result<Option<SkuGroup>, ScanStop> {
        if let Some(stop) = self.stop.take() {
            return Err(stop);
        }
        if self.done {
            return Ok(None);
        }
        let Some(first) = self.next_row()? else {
            self.done = true;
            return self.stop.take().map_or(Ok(None), Err);
        };
        let ordinal = self.next_ordinal;
        self.next_ordinal += 1;
        let sku = first.sku(&self.columns).to_owned();
        let mut group = SkuGroup {
            ordinal,
            sku: sku.clone(),
            rows: Vec::new(),
            errors: Vec::new(),
        };
        let mut row = first;
        loop {
            self.check_row(&row, &mut group);
            group.rows.push(row);
            match self.next_row()? {
                None => {
                    self.done = true;
                    break;
                }
                Some(next) => {
                    // A row without SKU is its own (failed) group.
                    if sku.is_empty() || next.sku(&self.columns) != sku {
                        self.pending = Some(next);
                        break;
                    }
                    row = next;
                }
            }
        }
        if sku.is_empty() {
            group.errors.push(ReportEntry::new(
                Severity::Error,
                ReportCode::ValueInvalid,
                Some(group.first_line()),
                None,
                Some(col::SKU),
                "La ligne n'a pas de SKU.",
            ));
        } else if sku.chars().count() > MAX_SKU_CHARS {
            group.errors.push(ReportEntry::new(
                Severity::Error,
                ReportCode::ValueInvalid,
                Some(group.first_line()),
                Some(&sku),
                Some(col::SKU),
                format!("Le SKU dépasse {MAX_SKU_CHARS} caractères."),
            ));
        } else if !sku
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            // Same alphabet as the product service: refused here, not at write time.
            group.errors.push(ReportEntry::new(
                Severity::Error,
                ReportCode::ValueInvalid,
                Some(group.first_line()),
                Some(&sku),
                Some(col::SKU),
                "Le SKU ne peut contenir que des lettres sans accent, des chiffres, « - », « _ » et « . ». Renommez-le dans Magento avant d'exporter à nouveau.",
            ));
        } else if !self.seen.insert(sku.clone()) {
            group.errors.push(ReportEntry::new(
                Severity::Error,
                ReportCode::SkuNotContiguous,
                Some(group.first_line()),
                Some(&sku),
                Some(col::SKU),
                "Ce SKU apparaît plus haut dans le fichier : toutes ses lignes doivent se suivre. Ces lignes sont ignorées.",
            ));
        }
        Ok(Some(group))
    }

    fn check_row(&self, row: &SourceRow, group: &mut SkuGroup) {
        if row.fields.len() != self.columns.len() {
            group.errors.push(ReportEntry::new(
                Severity::Error,
                ReportCode::FieldCountMismatch,
                Some(row.line),
                (!group.sku.is_empty()).then_some(group.sku.as_str()),
                None,
                format!(
                    "La ligne a {} champs au lieu de {} : elle n'est pas lue.",
                    row.fields.len(),
                    self.columns.len()
                ),
            ));
        }
    }
}

/// French message of a file-level stop.
#[must_use]
pub fn scan_stop_entry(stop: &ScanStop) -> ReportEntry {
    match stop {
        ScanStop::Csv(CsvFileProblem::Encoding { line }) => ReportEntry::new(
            Severity::Error,
            ReportCode::EncodingInvalid,
            Some(*line),
            None,
            None,
            "Le fichier n'est pas encodé en UTF-8. Exportez-le à nouveau depuis Magento sans le modifier.",
        ),
        ScanStop::Csv(CsvFileProblem::MissingSku) => ReportEntry::new(
            Severity::Error,
            ReportCode::HeaderMissingSku,
            Some(1),
            None,
            None,
            "La première ligne doit être l'en-tête de l'export et contenir la colonne « sku ».",
        ),
        ScanStop::Csv(CsvFileProblem::InvalidHeader { column }) => ReportEntry::new(
            Severity::Error,
            ReportCode::HeaderInvalid,
            Some(1),
            None,
            None,
            if column.is_empty() {
                "L'en-tête contient une colonne sans nom.".to_owned()
            } else {
                format!("L'en-tête contient deux fois la colonne {}.", quote(column))
            },
        ),
        ScanStop::Csv(CsvFileProblem::UnclosedQuote { line }) => ReportEntry::new(
            Severity::Error,
            ReportCode::QuoteUnclosed,
            Some(*line),
            None,
            None,
            "Un guillemet ouvert sur cette ligne n'est jamais refermé : le reste du fichier serait lu comme une seule cellule. Corrigez le fichier puis envoyez-le à nouveau.",
        ),
        ScanStop::Csv(CsvFileProblem::Unreadable { line }) => ReportEntry::new(
            Severity::Error,
            ReportCode::EncodingInvalid,
            Some(*line),
            None,
            None,
            "Le fichier n'a pas pu être lu comme un CSV.",
        ),
        ScanStop::TooManyRows { limit } => ReportEntry::new(
            Severity::Error,
            ReportCode::FileTooLarge,
            None,
            None,
            None,
            format!("Le fichier dépasse {limit} lignes. Découpez l'export en plusieurs fichiers."),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn groups(data: &str) -> Vec<SkuGroup> {
        let reader = ImportCsvReader::new(data.as_bytes()).unwrap();
        let mut scanner = GroupScanner::new(reader, 1000);
        let mut out = Vec::new();
        while let Some(g) = scanner.next_group().unwrap() {
            out.push(g);
        }
        out
    }

    #[test]
    fn rows_of_one_sku_are_grouped_and_reappearance_is_an_error() {
        let g = groups("sku,store_view_code,name\nA,,Un\nA,en,One\nB,,Deux\nA,,Encore\n,,Sans\n");
        assert_eq!(g.len(), 4);
        assert_eq!(g[0].rows.len(), 2);
        assert!(g[0].is_valid());
        assert_eq!(g[2].sku, "A");
        assert_eq!(g[2].errors[0].code, ReportCode::SkuNotContiguous);
        assert_eq!(g[2].errors[0].line, Some(5));
        assert_eq!(g[3].errors[0].code, ReportCode::ValueInvalid);
    }

    #[test]
    fn ragged_rows_fail_their_group() {
        let g = groups("sku,name\nA,Un\nB\nC,Trois,extra\n");
        assert!(g[0].is_valid());
        assert_eq!(g[1].errors[0].code, ReportCode::FieldCountMismatch);
        assert_eq!(g[1].errors[0].line, Some(3));
        assert_eq!(g[2].errors[0].code, ReportCode::FieldCountMismatch);
    }

    #[test]
    fn row_limit_stops_the_scan() {
        let reader = ImportCsvReader::new("sku\nA\nB\nC\n".as_bytes()).unwrap();
        let mut scanner = GroupScanner::new(reader, 2);
        assert!(scanner.next_group().unwrap().is_some());
        assert!(scanner.next_group().unwrap().is_some());
        assert_eq!(
            scanner.next_group().unwrap_err(),
            ScanStop::TooManyRows { limit: 2 }
        );
    }
}
