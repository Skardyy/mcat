use crate::{error::ParsingError, parse_text};

use super::sheets;
use quick_xml::events::Event;
use quick_xml::reader::Reader;
use std::collections::HashMap;
use std::io::{BufRead, Cursor, Read};
use zip::ZipArchive;

#[derive(Default, Clone)]
struct RunStyle {
    bold: bool,
    italics: bool,
    strike: bool,
    underline: bool,
}

#[derive(Default)]
struct ParaStyle {
    title: bool,
    heading_level: u8,
    indent: i8,
    num_id: Option<String>,
    order_counters: Vec<u32>,
}

struct DocxContext {
    markdown: String,
    para: ParaStyle,
    run: RunStyle,
    run_buf: String,
    in_table: bool,
    in_cell: bool,
    // no text yet in the current paragraph of the cell
    at_cell_para_start: bool,
    // grid columns the current cell spans (w:gridSpan)
    cell_span: usize,
    table_rows: Vec<Vec<String>>,
    current_row: Vec<String>,
    active_hyperlink_rid: Option<String>,
    hyperlink_text: String,
    relationships: HashMap<String, String>,
    images: HashMap<String, (String, String)>,
    numbering: HashMap<(String, String), bool>,
    style_names: HashMap<String, String>,
    inline: bool,
    in_drawing: bool,
    /// Inside `<w:t>`: the only element whose text is document text (not
    /// `<w:delText>`, `<w:instrText>` or whitespace between elements).
    in_t: bool,
    in_run: bool,
}

impl DocxContext {
    fn new(
        relationships: HashMap<String, String>,
        images: HashMap<String, (String, String)>,
        numbering: HashMap<(String, String), bool>,
        style_names: HashMap<String, String>,
        inline: bool,
    ) -> Self {
        Self {
            markdown: String::new(),
            para: ParaStyle::default(),
            run: RunStyle::default(),
            run_buf: String::new(),
            in_table: false,
            in_cell: false,
            at_cell_para_start: true,
            cell_span: 1,
            table_rows: Vec::new(),
            current_row: Vec::new(),
            active_hyperlink_rid: None,
            hyperlink_text: String::new(),
            relationships,
            images,
            numbering,
            style_names,
            inline,
            in_drawing: false,
            in_t: false,
            in_run: false,
        }
    }

    fn flush_table(&mut self) {
        if !self.table_rows.is_empty() {
            let headers = self.table_rows[0].clone();
            let data_rows = if self.table_rows.len() > 1 {
                self.table_rows[1..].to_vec()
            } else {
                Vec::new()
            };
            self.markdown
                .push_str(&sheets::to_markdown_table(&headers, &data_rows));
            self.markdown.push('\n');
            self.table_rows = Vec::new();
        }
    }

    fn push_text(&mut self, text: &str) {
        if self.active_hyperlink_rid.is_some() {
            self.hyperlink_text.push_str(text);
        } else if self.in_table {
            if self.in_cell
                && let Some(last) = self.current_row.last_mut()
            {
                sheets::push_cell_text(last, &mut self.at_cell_para_start, text);
                return;
            }
            self.current_row.push(text.to_string());
        } else {
            self.markdown.push_str(text);
        }
    }

    fn end_paragraph(&mut self) {
        if self.in_table {
            self.at_cell_para_start = true;
            return;
        }
        if self.para.indent == -1 {
            self.para.indent = 0;
            self.markdown.push_str("  \n");
        } else {
            self.markdown.push_str("\n\n");
        }
        let counters = std::mem::take(&mut self.para.order_counters);
        self.para = ParaStyle::default();
        self.para.order_counters = counters;
    }

    fn apply_run_style(&self, raw: &str) -> String {
        let mut text = raw.to_string();
        if self.run.bold && self.run.italics {
            text = format!("***{}*** ", text.trim());
        } else if self.run.bold {
            text = format!("**{}** ", text.trim());
        } else if self.run.italics {
            text = format!("*{}* ", text.trim());
        }
        if self.run.underline {
            text = format!("<u>{}</u> ", text.trim());
        }
        if self.run.strike {
            text = format!("~~{}~~ ", text.trim());
        }
        text
    }

    fn reset_run_style(&mut self) {
        self.run = RunStyle::default();
    }
}

fn get_attr(
    e: &quick_xml::events::BytesStart,
    key: &[u8],
    reader: &Reader<impl BufRead>,
) -> Option<String> {
    for attr in e.attributes().with_checks(false).flatten() {
        if attr.key.as_ref() == key {
            return Some(
                attr.decoded_and_normalized_value(
                    quick_xml::XmlVersion::Implicit1_0,
                    reader.decoder(),
                )
                .ok()?
                .into_owned(),
            );
        }
    }
    None
}

/// Whether a property such as `<w:b/>` is switched on. Without `w:val` it is, and
/// `w:val` can be `1`, `true` or `on`, or the line style for `w:u`.
fn is_on(e: &quick_xml::events::BytesStart, reader: &Reader<impl BufRead>) -> bool {
    !matches!(
        get_attr(e, b"w:val", reader).as_deref(),
        Some("0" | "false" | "off" | "none")
    )
}

fn load_relationships(archive: &mut ZipArchive<Cursor<&[u8]>>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut xml = String::new();
    for path in &["word/_rels/document.xml.rels", "_rels/.rels"] {
        if let Ok(mut f) = archive.by_name(path) {
            let _ = f.read_to_string(&mut xml);
            break;
        }
    }
    if xml.is_empty() {
        return map;
    }
    let mut reader = Reader::from_str(&xml);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Empty(e)) if e.name().as_ref() == b"Relationship" => {
                if let (Some(id), Some(target)) = (
                    get_attr(&e, b"Id", &reader),
                    get_attr(&e, b"Target", &reader),
                ) {
                    map.insert(id, target);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    map
}

fn load_numbering(archive: &mut ZipArchive<Cursor<&[u8]>>) -> HashMap<(String, String), bool> {
    let mut xml = String::new();
    if let Ok(mut f) = archive.by_name("word/numbering.xml") {
        let _ = f.read_to_string(&mut xml);
    }
    if xml.is_empty() {
        return HashMap::new();
    }
    let mut abstract_level_ordered: HashMap<(String, String), bool> = HashMap::new();
    let mut num_to_abstract: HashMap<String, String> = HashMap::new();
    let mut reader = Reader::from_str(&xml);
    let mut buf = Vec::new();
    let mut current_abstract_id: Option<String> = None;
    let mut current_ilvl: Option<String> = None;
    let mut current_num_id: Option<String> = None;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.name().as_ref() {
                b"w:abstractNum" => {
                    current_abstract_id = get_attr(&e, b"w:abstractNumId", &reader);
                }
                b"w:lvl" => {
                    current_ilvl = get_attr(&e, b"w:ilvl", &reader);
                }
                b"w:num" => {
                    current_num_id = get_attr(&e, b"w:numId", &reader);
                }
                _ => {}
            },
            Ok(Event::Empty(e)) => match e.name().as_ref() {
                b"w:numFmt" => {
                    if let (Some(abs_id), Some(ilvl), Some(val)) = (
                        current_abstract_id.as_ref(),
                        current_ilvl.as_ref(),
                        get_attr(&e, b"w:val", &reader),
                    ) {
                        abstract_level_ordered
                            .insert((abs_id.clone(), ilvl.clone()), val == "decimal");
                    }
                }
                b"w:abstractNumId" => {
                    if let (Some(num_id), Some(abs_id)) =
                        (current_num_id.as_ref(), get_attr(&e, b"w:val", &reader))
                    {
                        num_to_abstract.insert(num_id.clone(), abs_id);
                    }
                }
                _ => {}
            },
            Ok(Event::End(e)) => match e.name().as_ref() {
                b"w:abstractNum" => current_abstract_id = None,
                b"w:lvl" => current_ilvl = None,
                b"w:num" => current_num_id = None,
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    let mut result = HashMap::new();
    for (num_id, abs_id) in &num_to_abstract {
        for ((a_id, ilvl), ordered) in &abstract_level_ordered {
            if a_id == abs_id {
                result.insert((num_id.clone(), ilvl.clone()), *ordered);
            }
        }
    }
    result
}

/// Style names by style id. The id depends on the language of Word (`berschrift1`,
/// `Titre1`, `1`), the name of a built-in style is `heading 1` in all of them.
fn load_style_names(archive: &mut ZipArchive<Cursor<&[u8]>>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut xml = String::new();
    if let Ok(mut f) = archive.by_name("word/styles.xml") {
        let _ = f.read_to_string(&mut xml);
    }
    if xml.is_empty() {
        return map;
    }
    let mut reader = Reader::from_str(&xml);
    let mut buf = Vec::new();
    let mut current_id: Option<String> = None;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) if e.name().as_ref() == b"w:style" => {
                current_id = get_attr(&e, b"w:styleId", &reader);
            }
            Ok(Event::Empty(e)) if e.name().as_ref() == b"w:name" => {
                if let (Some(id), Some(name)) = (current_id.take(), get_attr(&e, b"w:val", &reader))
                {
                    map.insert(id, name);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    map
}

fn load_images(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    rels: &HashMap<String, String>,
) -> HashMap<String, (String, String)> {
    let mut map = HashMap::new();
    for (rid, target) in rels {
        let path = if target.starts_with("media/") {
            format!("word/{}", target)
        } else {
            target.clone()
        };
        let media_type = if path.ends_with(".png") {
            "image/png"
        } else if path.ends_with(".jpg") || path.ends_with(".jpeg") {
            "image/jpeg"
        } else if path.ends_with(".gif") {
            "image/gif"
        } else if path.ends_with(".svg") {
            "image/svg+xml"
        } else {
            continue;
        };
        if let Ok(mut f) = archive.by_name(&path) {
            let mut bytes = Vec::new();
            if f.read_to_end(&mut bytes).is_ok() {
                use crate::base64_engine;
                use base64::Engine as _;
                map.insert(
                    rid.clone(),
                    (media_type.to_string(), base64_engine().encode(&bytes)),
                );
            }
        }
    }
    map
}

pub fn parse_docx(content: impl AsRef<[u8]>, inline: bool) -> Result<String, ParsingError> {
    let bytes = content.as_ref();
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| ParsingError::ArchiveError(e.to_string()))?;

    let rels = load_relationships(&mut archive);
    let images = load_images(&mut archive, &rels);
    let numbering = load_numbering(&mut archive);
    let style_names = load_style_names(&mut archive);

    let mut xml_content = String::new();
    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|e| ParsingError::ArchiveError(e.to_string()))?;
        if matches!(file.name().as_deref(), Ok("word/document.xml")) {
            file.read_to_string(&mut xml_content)?;
            break;
        }
    }

    let mut ctx = DocxContext::new(rels, images, numbering, style_names, inline);
    let mut reader = Reader::from_str(&xml_content);
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.name().as_ref() {
                b"w:tbl" => {
                    ctx.in_table = true;
                }
                b"w:tc" => {
                    ctx.in_cell = true;
                    ctx.at_cell_para_start = true;
                    ctx.cell_span = 1;
                    ctx.current_row.push(String::new());
                }
                b"w:hyperlink" => {
                    ctx.active_hyperlink_rid = get_attr(&e, b"r:id", &reader);
                    ctx.hyperlink_text.clear();
                }
                b"w:drawing" => {
                    ctx.in_drawing = true;
                }
                b"w:t" => {
                    ctx.in_t = true;
                }
                b"w:r" => {
                    ctx.in_run = true;
                }
                _ => {}
            },

            Ok(Event::Empty(e)) => match e.name().as_ref() {
                b"w:gridSpan" if ctx.in_cell => {
                    if let Some(val) = get_attr(&e, b"w:val", &reader) {
                        ctx.cell_span = val.parse().unwrap_or(1);
                    }
                }
                // Only inside a run: `w:pPr/w:rPr` formats the paragraph mark, not the text.
                b"w:b" if ctx.in_run => {
                    ctx.run.bold = is_on(&e, &reader);
                }
                b"w:i" if ctx.in_run => {
                    ctx.run.italics = is_on(&e, &reader);
                }
                b"w:strike" if ctx.in_run => {
                    ctx.run.strike = is_on(&e, &reader);
                }
                b"w:u" if ctx.in_run => {
                    ctx.run.underline = is_on(&e, &reader);
                }
                b"w:pStyle" => {
                    if let Some(val) = get_attr(&e, b"w:val", &reader) {
                        let mut lower = val.to_lowercase();
                        if !lower.contains("title")
                            && !lower.contains("heading")
                            && let Some(name) = ctx.style_names.get(&val)
                        {
                            lower = name.to_lowercase();
                        }
                        if lower.contains("title") {
                            ctx.para.title = true;
                            ctx.para.heading_level = 0;
                            ctx.para.indent = 0;
                        } else if lower.contains("heading") {
                            let level: u8 = lower
                                .chars()
                                .rev()
                                .find(|c| c.is_ascii_digit())
                                .and_then(|c| c.to_digit(10))
                                .unwrap_or(1) as u8;
                            // markdown has six levels, Word has nine
                            ctx.para.heading_level = level.min(6);
                            ctx.para.indent = 0;
                        }
                    }
                }
                b"w:ilvl" => {
                    if ctx.para.heading_level > 0 || ctx.para.title {
                    } else if let Some(val) = get_attr(&e, b"w:val", &reader)
                        && let Ok(v) = val.parse::<i8>()
                    {
                        ctx.para.indent = v + 1;
                    }
                }
                b"w:numId" => {
                    if let Some(val) = get_attr(&e, b"w:val", &reader) {
                        ctx.para.num_id = Some(val);
                    }
                }
                // Only inside a run: `w:tab` in `w:pPr/w:tabs` defines a tab stop.
                // Kept in the run buffer so they land between the run's words.
                b"w:tab" if ctx.in_run => {
                    ctx.run_buf.push('\t');
                }
                b"w:br" if ctx.in_run => {
                    ctx.run_buf.push('\n');
                }
                b"a:blip" => {
                    if let Some(rid) = get_attr(&e, b"r:embed", &reader)
                        && let Some((media_type, b64)) = ctx.images.get(&rid)
                    {
                        let img = if ctx.inline {
                            format!("![Image](data:{};base64,{})", media_type, b64)
                        } else {
                            "![Image]()".to_string()
                        };
                        ctx.push_text(&img);
                    }
                }
                _ => {}
            },

            Ok(Event::Text(e)) => {
                if ctx.in_drawing || !ctx.in_t {
                    continue;
                }
                let raw = parse_text(&*e)?;
                ctx.run_buf.push_str(&raw);
            }

            Ok(Event::GeneralRef(e)) => {
                if ctx.in_drawing || !ctx.in_t {
                    continue;
                }
                let name = parse_text(&*e)?;
                let replacement = match name.as_ref() {
                    "gt" => ">",
                    "lt" => "<",
                    "amp" => "&",
                    "quot" => "\"",
                    "apos" => "'",
                    _ => continue,
                };
                ctx.run_buf.push_str(replacement);
            }

            Ok(Event::End(e)) => match e.name().as_ref() {
                b"w:tbl" => {
                    ctx.flush_table();
                    ctx.in_table = false;
                    ctx.para = ParaStyle::default();
                }
                b"w:tc" => {
                    ctx.in_cell = false;
                    // a merged cell still takes the columns it spans
                    for _ in 1..ctx.cell_span {
                        ctx.current_row.push(String::new());
                    }
                }
                b"w:tr" => {
                    ctx.table_rows.push(std::mem::take(&mut ctx.current_row));
                }
                b"w:r" => {
                    ctx.in_run = false;
                    let raw = std::mem::take(&mut ctx.run_buf);
                    if !raw.is_empty() {
                        // style only the words
                        let core = raw.trim();
                        let mut styled = if core.is_empty() {
                            raw
                        } else {
                            let (lead, trail) = raw.split_once(core).unwrap_or_default();
                            format!("{lead}{}{trail}", ctx.apply_run_style(core))
                        };
                        // table newlines turns into <br> later, normal text needs two spaces to render as a newline in md
                        if !ctx.in_table {
                            styled = styled.replace('\n', "  \n");
                        }

                        if !ctx.in_table && ctx.para.indent > 0 {
                            let depth = ctx.para.indent as usize;
                            let ilvl = (depth - 1).to_string();
                            let ordered = ctx
                                .para
                                .num_id
                                .as_ref()
                                .and_then(|nid| ctx.numbering.get(&(nid.clone(), ilvl)))
                                .copied()
                                .unwrap_or(false);
                            let indent_str = "  ".repeat(depth);
                            if ordered {
                                while ctx.para.order_counters.len() < depth {
                                    ctx.para.order_counters.push(0);
                                }
                                ctx.para.order_counters[depth - 1] += 1;
                                let n = ctx.para.order_counters[depth - 1];
                                ctx.markdown.push_str(&format!("{}{}. ", indent_str, n));
                            } else {
                                ctx.markdown.push_str(&format!("{}- ", indent_str));
                            }
                            ctx.para.indent = -1;
                        }

                        if ctx.in_table || ctx.active_hyperlink_rid.is_some() {
                            ctx.push_text(&styled);
                        } else if ctx.para.title {
                            ctx.markdown.push_str(&format!("# {}", styled));
                            ctx.para.title = false;
                        } else if ctx.para.heading_level > 0 {
                            let hashes = "#".repeat(ctx.para.heading_level as usize);
                            ctx.markdown.push_str(&format!("{} {}", hashes, styled));
                            ctx.para.heading_level = 0;
                        } else {
                            ctx.markdown.push_str(&styled);
                        }
                    }
                    ctx.reset_run_style();
                }
                b"w:p" => {
                    ctx.end_paragraph();
                }
                b"w:hyperlink" => {
                    if let Some(rid) = ctx.active_hyperlink_rid.take() {
                        let text = std::mem::take(&mut ctx.hyperlink_text);
                        if let Some(url) = ctx.relationships.get(&rid) {
                            let link = format!("[{}]({})", text, url);
                            ctx.push_text(&link);
                        } else {
                            ctx.push_text(&text);
                        }
                    }
                }
                b"w:drawing" => {
                    ctx.in_drawing = false;
                }
                b"w:t" => {
                    ctx.in_t = false;
                }
                _ => {}
            },

            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(ParsingError::ParsingError(format!(
                    "Error at position {}: {:?}",
                    reader.buffer_position(),
                    e
                )));
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(ctx.markdown)
}

#[cfg(test)]
mod tests {
    use crate::docx::parse_docx;
    static FIXTURE: &[u8] = include_bytes!("../fixtures/fixture.docx");

    fn parse() -> String {
        parse_docx(FIXTURE, true).expect("fixture should parse without error")
    }

    fn docx_with_body(body: &str) -> Vec<u8> {
        docx_with_styles("", body)
    }

    fn docx_with_styles(styles: &str, body: &str) -> Vec<u8> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file(
            "word/document.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        write!(
            zip,
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n\
             <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
             <w:body>{body}</w:body></w:document>"
        )
        .unwrap();
        zip.start_file("word/styles.xml", zip::write::SimpleFileOptions::default())
            .unwrap();
        write!(
            zip,
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n\
             <w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
             {styles}</w:styles>"
        )
        .unwrap();
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn merged_cell_keeps_its_columns() {
        let cell = |text: &str| format!("<w:tc><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>");
        let md = parse_docx(
            docx_with_body(&format!(
                "<w:tbl><w:tr>{}{}{}{}</w:tr>\
                 <w:tr><w:tc><w:tcPr><w:gridSpan w:val=\"2\"/></w:tcPr>\
                 <w:p><w:r><w:t>North</w:t></w:r></w:p></w:tc>{}{}</w:tr></w:tbl>",
                cell("Region"),
                cell("Q1"),
                cell("Q2"),
                cell("Q3"),
                cell("120"),
                cell("130"),
            )),
            true,
        )
        .unwrap();
        let row = md.lines().find(|l| l.contains("North")).unwrap();
        assert_eq!(row.matches('|').count(), 5, "wrong column count: {md:?}");
        assert!(row.ends_with("| 120 | 130 |"), "cells shifted: {md:?}");
    }

    #[test]
    fn paragraphs_of_a_cell_get_their_own_lines() {
        let para = |text: &str| format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>");
        let md = parse_docx(
            docx_with_body(&format!(
                "<w:tbl><w:tr><w:tc>{}</w:tc><w:tc>{}</w:tc></w:tr>\
                 <w:tr><w:tc>{}<w:p/>{}</w:tc><w:tc><w:p/>{}</w:tc></w:tr></w:tbl>{}",
                para("Contact"),
                para("Phone"),
                para("Jane Doe"),
                para("12 Main St"),
                para("555"),
                para("After"),
            )),
            true,
        )
        .unwrap();
        assert_eq!(
            md,
            "| Contact | Phone |\n|---|---|\n| Jane Doe<br>12 Main St | 555 |\n\nAfter\n\n"
        );
    }

    #[test]
    fn run_properties_can_be_switched_on_and_off() {
        let run = |props: &str| {
            parse_docx(
                docx_with_body(&format!(
                    "<w:p><w:r><w:rPr>{props}</w:rPr><w:t>word</w:t></w:r></w:p>"
                )),
                true,
            )
            .unwrap()
        };
        for (tag, styled) in [
            ("b", "**word**"),
            ("i", "*word*"),
            ("strike", "~~word~~"),
            ("u", "<u>word</u>"),
        ] {
            for on in ["1", "true", "on"] {
                let props = format!("<w:{tag} w:val=\"{on}\"/>");
                assert_eq!(run(&props).trim(), styled, "{props}");
            }
            for off in ["0", "false", "off"] {
                let props = format!("<w:{tag} w:val=\"{off}\"/>");
                assert_eq!(run(&props).trim(), "word", "{props}");
            }
        }
        assert_eq!(run("<w:u w:val=\"single\"/>").trim(), "<u>word</u>");
        assert_eq!(run("<w:u w:val=\"none\"/>").trim(), "word");
    }

    #[test]
    fn paragraph_mark_formatting_is_not_applied_to_the_text() {
        let mark = "<w:pPr><w:rPr><w:b/><w:i/><w:strike/><w:u w:val=\"single\"/></w:rPr></w:pPr>";
        let md = parse_docx(
            docx_with_body(&format!(
                "<w:p>{mark}<w:r><w:t>same paragraph</w:t></w:r></w:p>\
                 <w:p>{mark}</w:p>\
                 <w:p><w:r><w:t>next paragraph</w:t></w:r></w:p>"
            )),
            true,
        )
        .unwrap();
        assert_eq!(
            md.split_whitespace().collect::<Vec<_>>().join(" "),
            "same paragraph next paragraph"
        );
    }

    #[test]
    fn line_breaks_and_tabs_stay_in_place() {
        let md = parse_docx(
            docx_with_body(
                "<w:p><w:r><w:t>Jane Doe</w:t><w:br/><w:t>12 Main Street</w:t></w:r></w:p>\
                 <w:p><w:pPr><w:tabs><w:tab w:val=\"left\" w:pos=\"2880\"/></w:tabs></w:pPr>\
                 <w:r><w:t>Total:</w:t><w:tab/><w:t>$1,200</w:t></w:r></w:p>",
            ),
            true,
        )
        .unwrap();
        assert!(
            md.contains("Jane Doe  \n12 Main Street"),
            "line break lost: {md:?}"
        );
        assert!(md.contains("\nTotal:\t$1,200"), "tab misplaced: {md:?}");
    }

    #[test]
    fn only_document_text_is_kept() {
        let md = parse_docx(
            docx_with_body(
                "<w:p><w:pPr><w:pStyle w:val=\"Title\"/></w:pPr><w:r><w:t>Report</w:t></w:r></w:p>\
                 <w:p><w:r><w:t xml:space=\"preserve\">Page </w:t></w:r>\
                 <w:r><w:fldChar w:fldCharType=\"begin\"/></w:r>\
                 <w:r><w:instrText xml:space=\"preserve\"> PAGE \\* MERGEFORMAT </w:instrText></w:r>\
                 <w:r><w:fldChar w:fldCharType=\"separate\"/></w:r><w:r><w:t>3</w:t></w:r>\
                 <w:r><w:fldChar w:fldCharType=\"end\"/></w:r></w:p>\
                 <w:p><w:r><w:t xml:space=\"preserve\">Price is </w:t></w:r>\
                 <w:del><w:r><w:delText>$100</w:delText></w:r></w:del>\
                 <w:ins><w:r><w:t>$200</w:t></w:r></w:ins><w:r><w:t>.</w:t></w:r></w:p>",
            ),
            true,
        )
        .unwrap();
        assert!(md.contains("# Report"), "title lost its heading: {md:?}");
        assert!(md.contains("Page 3"), "field code in output: {md:?}");
        assert!(
            md.contains("Price is $200."),
            "deleted text in output: {md:?}"
        );
    }

    #[test]
    fn headings() {
        let md = parse();
        assert!(md.contains("# Comprehensive DOCX Fixture"), "title missing");
        assert!(md.contains("# Heading 1"), "H1 missing");
        assert!(md.contains("## Heading 2"), "H2 missing");
        assert!(md.contains("### Heading 3"), "H3 missing");
    }

    #[test]
    fn headings_of_a_localized_word() {
        let style = |id: &str, name: &str| {
            format!(
                "<w:style w:type=\"paragraph\" w:styleId=\"{id}\"><w:name w:val=\"{name}\"/></w:style>"
            )
        };
        let para = |id: &str, text: &str| {
            format!(
                "<w:p><w:pPr><w:pStyle w:val=\"{id}\"/></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"
            )
        };
        // German, French and Chinese
        for (title, h1, h2, h7) in [
            ("Titel", "berschrift1", "berschrift2", "berschrift7"),
            ("Titre", "Titre1", "Titre2", "Titre7"),
            ("a3", "1", "2", "7"),
        ] {
            let styles = [
                style(title, "Title"),
                style(h1, "heading 1"),
                style(h2, "heading 2"),
                style(h7, "heading 7"),
                style("Textkrper", "Body Text"),
            ];
            let body = [
                para(title, "Report"),
                para(h1, "Summary"),
                para(h2, "Costs"),
                para(h7, "Details"),
                para("Textkrper", "Nothing changed."),
            ];
            let md = parse_docx(docx_with_styles(&styles.concat(), &body.concat()), true).unwrap();
            assert_eq!(
                md, "# Report\n\n# Summary\n\n## Costs\n\n###### Details\n\nNothing changed.\n\n",
                "{h1}"
            );
        }
    }

    #[test]
    fn inline_formatting() {
        let md = parse();
        assert!(md.contains("Normal text."), "plain text missing");
        assert!(md.contains("**Bold.**"), "bold missing");
        assert!(md.contains("*Italic.*"), "italic missing");
        assert!(
            md.contains("***Bold-italic.***") || md.contains("**_Bold-italic._**"),
            "bold-italic missing"
        );
        assert!(md.contains("~~Strikethrough.~~"), "strikethrough missing");
        assert!(md.contains("<u>Underline.</u>"), "underline missing");
    }

    #[test]
    fn unordered_lists() {
        let md = parse();
        assert!(md.contains("- Bullet item one"), "bullet 1 missing");
        assert!(md.contains("- Bullet item two"), "bullet 2 missing");
        assert!(md.contains("- Bullet item three"), "bullet 3 missing");
        assert!(md.contains("  - Nested bullet A"), "nested A missing");
        assert!(md.contains("  - Nested bullet B"), "nested B missing");
        assert!(
            md.contains("    - Deeply nested bullet"),
            "deeply nested missing"
        );
    }

    #[test]
    fn ordered_lists() {
        let md = parse();
        assert!(md.contains("1. First item"), "ordered item 1 missing");
        assert!(md.contains("2. Second item"), "ordered item 2 missing");
        assert!(md.contains("3. Third item"), "ordered item 3 missing");
        assert!(md.contains("  - Sub-item a"), "sub-item a missing");
        assert!(md.contains("  - Sub-item b"), "sub-item b missing");
    }

    #[test]
    fn hyperlinks() {
        let md = parse();
        assert!(
            md.contains("[example.com](https://example.com)"),
            "example.com hyperlink missing"
        );
        assert!(
            md.contains("[python-docx on GitHub](https://github.com/python-openxml/python-docx)"),
            "github hyperlink missing"
        );
    }

    #[test]
    fn table_structure() {
        let md = parse();
        assert!(
            md.contains("| Name |") || md.contains("| **Name**"),
            "table header missing"
        );
        assert!(md.contains("|---"), "table GFM separator missing");
        assert!(md.contains("| Alice |"), "Alice row missing");
        assert!(md.contains("| New York |"), "New York cell missing");
        assert!(md.contains("| Bob |"), "Bob row missing");
        assert!(md.contains("| Carol |"), "Carol row missing");
        assert!(md.contains("| 95 |"), "Alice score missing");
        assert!(
            md.contains("| 87 |") || md.contains("| 88 |"),
            "Bob score missing"
        );
        assert!(md.contains("| 92 |"), "Carol score missing");
    }

    #[test]
    fn table_no_blank_lines_inside() {
        let md = parse();
        let table_start = md
            .find("| Name |")
            .or_else(|| md.find("| **Name**"))
            .expect("table header not found");
        let table_end = md[table_start..]
            .find("\n\n")
            .map(|i| table_start + i)
            .unwrap_or(md.len());
        let table = &md[table_start..table_end];
        assert!(
            !table.contains("\n\n"),
            "blank line found inside table:\n{}",
            table
        );
    }

    #[test]
    fn hyperlink_inside_table() {
        let md = parse();
        assert!(
            md.contains("[Hyperlink in cell](https://example.com)"),
            "hyperlink in table cell missing or malformed"
        );
    }

    #[test]
    fn inline_image_base64() {
        let md = parse();
        assert!(
            md.contains("![Image](data:image/png;base64,"),
            "inline base64 image missing"
        );
    }

    #[test]
    fn page_break() {
        let md = parse();
        assert!(md.contains("---"), "page break separator missing");
    }

    #[test]
    fn soft_line_break() {
        let md = parse();
        let pos1 = md.find("Line one.").expect("'Line one.' missing");
        let pos2 = md
            .find("Line two (soft break, same paragraph).")
            .expect("'Line two' missing");
        assert!(pos2 > pos1, "line two should come after line one");
        assert!(
            &md[pos1..pos2].contains('\n'),
            "line one and line two are joined without a break"
        );
        assert!(md.contains("  \n"), "markdown soft line break missing");
    }

    #[test]
    fn tab_character() {
        let md = parse();
        assert!(md.contains("Column A\tColumn B"), "tab character missing");
    }

    #[test]
    fn unicode() {
        let md = parse();
        assert!(md.contains("中文"), "CJK missing");
        assert!(md.contains("שלום"), "Hebrew missing");
    }

    #[test]
    fn empty_paragraphs() {
        let md = parse();
        assert!(
            md.contains("Paragraph before empty."),
            "pre-empty paragraph missing"
        );
        assert!(
            md.contains("Paragraph after two empty paragraphs."),
            "post-empty paragraph missing"
        );
    }

    #[test]
    fn no_raw_xml() {
        let md = parse();
        assert!(!md.contains("<w:"), "WordprocessingML XML leaked");
        assert!(!md.contains("<a:"), "DrawingML XML leaked");
    }
}
