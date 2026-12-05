use std::io::{BufRead, Cursor};

use calamine::{Data, Reader};

use crate::error::ParsingError;

/// Counts the candidates outside quoted fields, so the `;` in a header like
/// `"Street; City",Name` is not taken for the delimiter.
fn detect_delimiter(line: &str) -> u8 {
    let candidates = *b",;\t|";
    let mut counts = [0usize; 4];
    let mut quoted = false;
    for b in line.bytes() {
        if b == b'"' {
            quoted = !quoted;
        } else if !quoted && let Some(i) = candidates.iter().position(|&c| c == b) {
            counts[i] += 1;
        }
    }
    candidates
        .into_iter()
        .zip(counts)
        .max_by_key(|&(_, count)| count)
        .map(|(c, _)| c)
        .unwrap_or(b',')
}

/// Turns headers + rows into a markdown table string.
///
/// ```
/// use markdownify::sheets::to_markdown_table;
///
/// let headers = vec!["Name".into(), "Age".into()];
/// let rows = vec![
///     vec!["Alice".into(), "30".into()],
///     vec!["Bob".into(), "25".into()],
/// ];
/// let table = to_markdown_table(&headers, &rows);
/// assert_eq!(table, "| Name | Age |\n|---|---|\n| Alice | 30 |\n| Bob | 25 |\n");
/// ```
pub fn to_markdown_table(headers: &[String], rows: &[Vec<String>]) -> String {
    let mut output = String::new();
    output += &format!("| {} |\n", join_cells(headers));
    output += &format!("|{}|\n", vec!["---"; headers.len()].join("|"));

    for row in rows {
        output += &format!("| {} |\n", join_cells(row));
    }

    output
}

/// A `|` or a line break inside a cell would end the cell or the row.
fn join_cells(cells: &[String]) -> String {
    cells
        .iter()
        .map(|c| {
            c.replace('|', "\\|")
                .replace("\r\n", "<br>")
                .replace('\n', "<br>")
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

pub fn parse_sheets(content: impl AsRef<[u8]>) -> Result<String, ParsingError> {
    let cursor = Cursor::new(content.as_ref());
    let mut workbook = calamine::open_workbook_auto_from_rs(cursor)
        .map_err(|e| ParsingError::ParsingError(e.to_string()))?;
    let mut output = String::new();

    for sheet_name in workbook.sheet_names() {
        if let Ok(range) = workbook.worksheet_range(&sheet_name) {
            let mut rows = range.rows();
            if let Some(header_row) = rows.next() {
                let headers = header_row.iter().map(cell_text).collect::<Vec<_>>();
                let body = rows
                    .map(|r| r.iter().map(cell_text).collect::<Vec<_>>())
                    .collect::<Vec<_>>();

                output += &format!("## {}\n\n", sheet_name);
                output += &to_markdown_table(&headers, &body);
                output += "\n";
            }
        }
    }

    Ok(output)
}

/// A cell as the spreadsheet shows it. Excel stores dates as serial numbers,
/// which `Data`'s `Display` prints as is (2024-03-15 is 45366).
fn cell_text(cell: &Data) -> String {
    match cell {
        Data::DateTime(dt) if dt.is_datetime() => {
            let (y, mo, d, h, mi, s, _) = dt.to_ymd_hms_milli();
            if (h, mi, s) == (0, 0, 0) {
                format!("{y:04}-{mo:02}-{d:02}")
            } else {
                format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
            }
        }
        _ => cell.to_string(),
    }
}

pub fn parse_csv(content: impl AsRef<[u8]>) -> Result<String, ParsingError> {
    let mut cursor = Cursor::new(&content);
    let mut first_line = String::new();
    cursor.read_line(&mut first_line)?;

    let delimiter = detect_delimiter(&first_line);
    cursor.set_position(0);

    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .from_reader(cursor);

    let headers = reader
        .headers()
        .map_err(|e| ParsingError::ParsingError(e.to_string()))?
        .iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>();

    let rows = reader
        .records()
        .map(|r| r.map(|rec| rec.iter().map(|s| s.to_string()).collect::<Vec<_>>()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| ParsingError::ParsingError(e.to_string()))?;

    Ok(to_markdown_table(&headers, &rows))
}

#[cfg(test)]
mod tests {
    use super::{cell_text, parse_csv, to_markdown_table};
    use calamine::{Data, ExcelDateTime, ExcelDateTimeType};

    #[test]
    fn dates_are_written_as_dates() {
        let date = |v| Data::DateTime(ExcelDateTime::new(v, ExcelDateTimeType::DateTime, false));
        assert_eq!(cell_text(&date(45366.0)), "2024-03-15");
        assert_eq!(cell_text(&date(45367.395833333336)), "2024-03-16 09:30:00");
        assert_eq!(cell_text(&Data::Float(45366.0)), "45366");
    }

    #[test]
    fn pipes_and_line_breaks_stay_in_their_cell() {
        let headers = vec!["name".into(), "address".into()];
        let rows = vec![vec!["Jane | Doe".into(), "12 Main St\nSpringfield".into()]];
        assert_eq!(
            to_markdown_table(&headers, &rows),
            "| name | address |\n|---|---|\n| Jane \\| Doe | 12 Main St<br>Springfield |\n"
        );
    }

    #[test]
    fn delimiters_inside_quoted_headers_are_not_counted() {
        let csv = "\"Street; City; Zip\",Name\n\"1 Main St; Springfield; 12345\",Jane\n";
        assert_eq!(
            parse_csv(csv).unwrap(),
            "| Street; City; Zip | Name |\n|---|---|\n| 1 Main St; Springfield; 12345 | Jane |\n"
        );
    }
}
