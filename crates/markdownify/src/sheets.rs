use std::io::Cursor;

use calamine::{Data, Reader};

use crate::error::ParsingError;

/// The delimiter that gives the most rows the same number of columns (more than one).
/// Falls back to a comma.
fn detect_delimiter(content: &[u8]) -> u8 {
    (*b",;\t|")
        .into_iter()
        .map(|delim| {
            let widths: Vec<usize> = csv::ReaderBuilder::new()
                .delimiter(delim)
                .has_headers(false)
                .from_reader(content)
                .records()
                .take(20)
                .map_while(Result::ok)
                .map(|r| r.len())
                .collect();
            let first = widths.first().copied().unwrap_or(0);
            let same = widths.iter().filter(|&&w| w == first).count();
            (delim, first, same)
        })
        .filter(|&(_, columns, _)| columns > 1)
        .max_by_key(|&(_, columns, same)| (same, columns))
        .map_or(b',', |(delim, _, _)| delim)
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

/// Adds text to the table cell of a document. Every paragraph of the cell gets its own
/// line, the blank ones are left out.
pub(crate) fn push_cell_text(cell: &mut String, at_para_start: &mut bool, text: &str) {
    if *at_para_start {
        if text.trim().is_empty() {
            return;
        }
        if !cell.is_empty() {
            cell.push('\n');
        }
        *at_para_start = false;
    }
    cell.push_str(text);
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
        Data::DateTime(dt) if dt.is_duration() => {
            // Excel stores elapsed time in days. [h]:mm:ss counts all hours across days.
            let millis = (dt.as_f64() * 86_400_000.0).round();
            if !(0.0..u64::MAX as f64).contains(&millis.abs()) {
                return cell.to_string();
            }
            let sign = if millis < 0.0 { "-" } else { "" };
            let millis = millis.abs() as u64;
            let hours = millis / 3_600_000;
            let minutes = millis / 60_000 % 60;
            let seconds = millis / 1_000 % 60;
            let fraction = millis % 1_000;
            if fraction == 0 {
                format!("{sign}{hours:02}:{minutes:02}:{seconds:02}")
            } else {
                format!("{sign}{hours:02}:{minutes:02}:{seconds:02}.{fraction:03}")
            }
        }
        _ => cell.to_string(),
    }
}

pub fn parse_csv(content: impl AsRef<[u8]>) -> Result<String, ParsingError> {
    let bytes = content.as_ref();
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(detect_delimiter(bytes))
        .flexible(true)
        .from_reader(bytes);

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
    use crate::sheets::detect_delimiter;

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
    fn elapsed_hours_do_not_wrap_at_midnight() {
        let elapsed =
            |v| Data::DateTime(ExcelDateTime::new(v, ExcelDateTimeType::TimeDelta, false));
        assert_eq!(cell_text(&elapsed(0.0625)), "01:30:00");
        assert_eq!(cell_text(&elapsed(1.5)), "36:00:00");
        assert_eq!(cell_text(&elapsed(1.5 + 6.789 / 86_400.0)), "36:00:06.789");
        assert_eq!(cell_text(&elapsed(59.9999 / 86_400.0)), "00:01:00");
        assert_eq!(cell_text(&elapsed(-0.25)), "-06:00:00");
        assert_eq!(cell_text(&elapsed(0.0)), "00:00:00");
        assert_eq!(cell_text(&elapsed(-0.0001 / 86_400.0)), "00:00:00");
        assert_eq!(cell_text(&elapsed(f64::MAX)), f64::MAX.to_string());
        assert_eq!(cell_text(&Data::Float(1.5)), "1.5");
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
    fn rows_of_a_different_width_still_parse() {
        assert_eq!(
            parse_csv("a;b;c\n1;2\n4;5;6\n").unwrap(),
            "| a | b | c |\n|---|---|---|\n| 1 | 2 |\n| 4 | 5 | 6 |\n"
        );
    }

    #[test]
    fn delimiter_is_detected_in_hard_files() {
        for (name, content, expected) in [
            (
                "other delimiters inside quotes",
                "\"a;b;c\",x\n\"d;e;f\",y\n",
                b',',
            ),
            (
                "decimal commas",
                "name;price\nbob;1,5\namy;2,75\nzed;10,25\n",
                b';',
            ),
            (
                "thousands separators in quotes",
                "item;price\nbob;\"1,234\"\namy;\"2,500\"\n",
                b';',
            ),
            (
                "commas in free text",
                "name\tnote\nbob\thi, there, you\namy\tok, fine, then, bye\n",
                b'\t',
            ),
            (
                "commas and semicolons in free text",
                "id|text\n1|a, b; c, d\n2|e; f, g; h\n",
                b'|',
            ),
            (
                "quoted header full of commas",
                "id;\"a, b, c, d, e\"\n1;x\n2;y\n",
                b';',
            ),
            (
                "escaped quotes",
                "name,quote\nbob,\"he said \"\"a;b;c\"\"\"\namy,\"x\"\"y\"\n",
                b',',
            ),
            (
                "newline inside a quoted field",
                "name;note\nbob;\"line one,\nline two, more\"\namy;ok\n",
                b';',
            ),
            ("crlf line endings", "a;b;c\r\n1;2;3\r\n4;5;6\r\n", b';'),
            ("byte order mark", "\u{feff}a;b;c\n1;2;3\n", b';'),
            ("trailing delimiters", "a|b|\n1|2|\n3|4|\n", b'|'),
            ("ragged rows", "a;b;c\n1;2\n4;5;6\n", b';'),
            ("blank lines at the end", "a\tb\n1\t2\n\n\n", b'\t'),
            (
                "single column, commas only in quotes",
                "\"a, b\"\n\"c, d\"\n",
                b',',
            ),
            ("single column", "name\nbob\namy\n", b','),
            ("empty", "", b','),
        ] {
            assert_eq!(detect_delimiter(content.as_bytes()), expected, "{name}");
        }

        // more rows than the sample covers
        let long = format!("a;b;c\n{}", "1;2;3\n".repeat(100));
        assert_eq!(detect_delimiter(long.as_bytes()), b';');
    }
}
