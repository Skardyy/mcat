/// yeah pptx is pretty bad format, not impl everything here, since it also not structured like
/// docx for instance..
use crate::{error::ParsingError, parse_text};

use super::sheets;
use quick_xml::events::Event;
use quick_xml::reader::Reader;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Cursor, Read};
use zip::ZipArchive;

#[derive(Default, Clone)]
struct RunStyle {
    bold: bool,
    italic: bool,
    strike: bool,
    underline: bool,
}

#[derive(Default)]
struct ParaState {
    is_bullet: bool,
    level: u8,
    ppr_seen: bool,
}

struct PptxContext {
    slide_md: String,
    inline: bool,

    run: RunStyle,
    para: ParaState,

    in_tx_body: bool,
    in_para_pr: bool,
    in_run_pr: bool,
    in_run: bool,
    in_t: bool,
    t_buf: String,

    in_title_shape: bool,

    active_hlink_rid: Option<String>,
    hlink_run_text: Option<String>,

    in_table: bool,
    table_rows: Vec<Vec<String>>,
    current_row: Vec<String>,
    in_cell: bool,
    // no text yet in the current paragraph of the cell
    at_cell_para_start: bool,
    cell_text: String,

    para_buf: String,

    relationships: HashMap<String, String>,
    images: HashMap<String, (String, String)>,
}

impl PptxContext {
    fn new(
        relationships: HashMap<String, String>,
        images: HashMap<String, (String, String)>,
        inline: bool,
    ) -> Self {
        Self {
            slide_md: String::new(),
            inline,
            run: RunStyle::default(),
            para: ParaState::default(),
            in_tx_body: false,
            in_para_pr: false,
            in_run_pr: false,
            in_run: false,
            in_t: false,
            t_buf: String::new(),
            in_title_shape: false,
            active_hlink_rid: None,
            hlink_run_text: None,
            in_table: false,
            table_rows: Vec::new(),
            current_row: Vec::new(),
            in_cell: false,
            at_cell_para_start: true,
            cell_text: String::new(),
            para_buf: String::new(),
            relationships,
            images,
        }
    }

    fn read_run_pr(&mut self, e: &quick_xml::events::BytesStart, reader: &Reader<impl BufRead>) {
        self.run.bold = matches!(get_attr(e, b"b", reader).as_deref(), Some("1" | "true"));
        self.run.italic = matches!(get_attr(e, b"i", reader).as_deref(), Some("1" | "true"));
        self.run.strike = matches!(
            get_attr(e, b"strike", reader).as_deref(),
            Some("sngStrike" | "dblStrike")
        );
        self.run.underline = matches!(
            get_attr(e, b"u", reader).as_deref(),
            Some(u) if u != "none"
        );
    }

    fn apply_run_style(&self, text: &str) -> String {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return text.to_string();
        }
        let lead = if text.starts_with(' ') { " " } else { "" };
        let trail = if text.ends_with(' ') { " " } else { "" };
        let s = match (self.run.bold, self.run.italic) {
            (true, true) => format!("***{}***", trimmed),
            (true, false) => format!("**{}**", trimmed),
            (false, true) => format!("*{}*", trimmed),
            _ => trimmed.to_string(),
        };
        let s = if self.run.strike {
            format!("~~{}~~", s.trim())
        } else {
            s
        };
        let s = if self.run.underline {
            format!("<u>{}</u>", s.trim())
        } else {
            s
        };
        format!("{}{}{}", lead, s, trail)
    }

    fn push_run_text(&mut self, styled: &str, raw: &str) {
        if self.in_cell {
            sheets::push_cell_text(&mut self.cell_text, &mut self.at_cell_para_start, styled);
        } else if let Some(ref mut buf) = self.hlink_run_text {
            buf.push_str(raw.trim());
        } else {
            self.para_buf.push_str(styled);
        }
    }

    fn flush_para(&mut self) {
        let text = std::mem::take(&mut self.para_buf);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            self.slide_md.push('\n');
        } else if self.in_title_shape {
            let clean = trimmed.trim_matches('*').trim_matches('~').trim();
            self.slide_md.push_str(&format!("# {}\n", clean));
        } else if self.para.is_bullet {
            let indent = "  ".repeat(self.para.level as usize);
            self.slide_md
                .push_str(&format!("{}- {}\n", indent, trimmed));
        } else {
            self.slide_md.push_str(&format!("{}\n", trimmed));
        }
        self.para = ParaState::default();
    }

    fn flush_table(&mut self) {
        if !self.table_rows.is_empty() {
            let headers = self.table_rows[0].clone();
            let data = if self.table_rows.len() > 1 {
                self.table_rows[1..].to_vec()
            } else {
                Vec::new()
            };
            self.slide_md
                .push_str(&sheets::to_markdown_table(&headers, &data));
            self.slide_md.push('\n');
            self.table_rows.clear();
        }
    }

    fn emit_image(&mut self, rid: &str) {
        if let Some((mt, b64)) = self.images.get(rid) {
            let img = if self.inline {
                format!("![Image](data:{};base64,{})\n", mt, b64)
            } else {
                "![Image]()\n".to_string()
            };
            self.slide_md.push_str(&img);
        }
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

// yeah im just guessing..
fn mar_l_to_level(mar_l: u32) -> u8 {
    match mar_l {
        0..=400_000 => 0,
        400_001..=800_000 => 1,
        _ => 2,
    }
}

fn load_slide_rels(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    slide_path: &str,
) -> HashMap<String, String> {
    let file_name = slide_path.split('/').next_back().unwrap_or("");
    let rels_path = format!("ppt/slides/_rels/{}.rels", file_name);
    let mut xml = String::new();
    if let Ok(mut f) = archive.by_name(&rels_path) {
        let _ = f.read_to_string(&mut xml);
    }
    let mut map = HashMap::new();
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

fn load_slide_images(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    rels: &HashMap<String, String>,
) -> HashMap<String, (String, String)> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let mut map = HashMap::new();
    for (rid, target) in rels {
        let path = if target.starts_with("../") {
            format!("ppt/{}", target.strip_prefix("../").unwrap_or(target))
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
                map.insert(
                    rid.clone(),
                    (media_type.to_string(), STANDARD.encode(&bytes)),
                );
            }
        }
    }
    map
}

/// The target of a slide's `notesSlide` relationship, if it has one.
fn named_notes_path(archive: &mut ZipArchive<Cursor<&[u8]>>, slide_path: &str) -> Option<String> {
    let file_name = slide_path.split('/').next_back().unwrap_or("");
    let rels_path = format!("ppt/slides/_rels/{}.rels", file_name);
    let mut xml = String::new();
    archive
        .by_name(&rels_path)
        .ok()?
        .read_to_string(&mut xml)
        .ok()?;

    let mut reader = Reader::from_str(&xml);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Empty(e) | Event::Start(e)) if e.name().as_ref() == b"Relationship" => {
                let is_notes = get_attr(&e, b"Type", &reader)
                    .is_some_and(|kind| kind.ends_with("/notesSlide"));
                if is_notes && let Some(target) = get_attr(&e, b"Target", &reader) {
                    return Some(if let Some(rest) = target.strip_prefix("../") {
                        format!("ppt/{}", rest)
                    } else if let Some(rest) = target.strip_prefix('/') {
                        rest.to_string()
                    } else {
                        format!("ppt/slides/{}", target)
                    });
                }
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
        buf.clear();
    }
}

fn load_notes(archive: &mut ZipArchive<Cursor<&[u8]>>, path: &str) -> Option<String> {
    let mut xml = String::new();
    archive.by_name(path).ok()?.read_to_string(&mut xml).ok()?;

    let mut reader = Reader::from_str(&xml);
    let mut buf = Vec::new();
    let mut in_notes_body = false;
    let mut in_tx_body = false;
    let mut ph_is_body = false;
    let mut text = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.name().as_ref() {
                b"p:sp" => {
                    ph_is_body = false;
                }
                b"p:txBody" => {
                    if ph_is_body {
                        in_notes_body = true;
                    }
                    in_tx_body = true;
                }
                _ => {}
            },
            Ok(Event::Empty(e)) if e.name().as_ref() == b"p:ph" => {
                ph_is_body = get_attr(&e, b"type", &reader).as_deref() == Some("body");
            }
            Ok(Event::Text(e)) => {
                if in_notes_body
                    && in_tx_body
                    && let Ok(t) = parse_text(&*e)
                {
                    let t = t.trim();
                    if !t.is_empty() {
                        if !text.is_empty() {
                            text.push(' ');
                        }
                        text.push_str(t);
                    }
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if in_notes_body
                    && in_tx_body
                    && let Ok(name) = parse_text(&*e)
                {
                    let replacement = match name.as_ref() {
                        "gt" => ">",
                        "lt" => "<",
                        "amp" => "&",
                        "quot" => "\"",
                        "apos" => "'",
                        _ => continue,
                    };
                    text.push_str(replacement);
                }
            }
            Ok(Event::End(e)) => match e.name().as_ref() {
                b"p:sp" => {
                    in_notes_body = false;
                    ph_is_body = false;
                }
                b"p:txBody" => {
                    in_tx_body = false;
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    if text.is_empty() { None } else { Some(text) }
}

fn collect_slide_paths(archive: &mut ZipArchive<Cursor<&[u8]>>) -> Vec<String> {
    let mut paths: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            let file = archive.by_index(i).ok()?;
            let name = file.name().ok()?;
            (name.starts_with("ppt/slides/slide") && name.ends_with(".xml"))
                .then(|| name.into_owned())
        })
        .collect();
    paths.sort_by_key(|p| {
        p.trim_start_matches("ppt/slides/slide")
            .trim_end_matches(".xml")
            .parse::<u32>()
            .unwrap_or(0)
    });
    paths
}

fn detect_title_shape_id(xml: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let mut current_sp_id: Option<String> = None;
    let mut best_id: Option<String> = None;
    let mut best_sz: u32 = 0;
    let mut in_ph = false;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e) | Event::Empty(e)) => match e.name().as_ref() {
                b"p:sp" => {
                    current_sp_id = None;
                    in_ph = false;
                }
                b"p:cNvPr" => {
                    current_sp_id = get_attr(&e, b"id", &reader);
                }
                b"p:ph" => {
                    let t = get_attr(&e, b"type", &reader);
                    if matches!(t.as_deref(), Some("title") | Some("ctrTitle")) {
                        return current_sp_id;
                    }
                    in_ph = true;
                }
                b"a:rPr" => {
                    if !in_ph
                        && let Some(sz) =
                            get_attr(&e, b"sz", &reader).and_then(|v| v.parse::<u32>().ok())
                        && sz > best_sz
                    {
                        best_sz = sz;
                        best_id = current_sp_id.clone();
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    best_id
}

fn parse_slide(xml: &str, mut ctx: PptxContext) -> Result<String, ParsingError> {
    let title_shape_id = detect_title_shape_id(xml);

    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.name().as_ref() {
                // non self closing `<a:br>`, for instance with an `<a:rPr>` child
                b"a:br" if ctx.in_tx_body || ctx.in_cell => {
                    // two spaces before the newline so md renders it as a line break
                    ctx.push_run_text("  \n", "\n");
                }
                b"p:sp" => {
                    ctx.in_title_shape = false;
                }
                b"p:cNvPr" => {
                    let id = get_attr(&e, b"id", &reader);
                    ctx.in_title_shape = title_shape_id.is_some() && id == title_shape_id;
                }
                b"p:ph" => {
                    let t = get_attr(&e, b"type", &reader);
                    ctx.in_title_shape = matches!(t.as_deref(), Some("title") | Some("ctrTitle"));
                }
                b"p:txBody" => {
                    ctx.in_tx_body = true;
                }
                b"a:pPr" if ctx.in_tx_body && !ctx.para.ppr_seen => {
                    ctx.in_para_pr = true;
                    ctx.para.ppr_seen = true;
                    let mar_l = get_attr(&e, b"marL", &reader)
                        .and_then(|v| v.parse::<u32>().ok())
                        .unwrap_or(0);
                    if mar_l > 0 {
                        ctx.para.is_bullet = true;
                        ctx.para.level = mar_l_to_level(mar_l);
                    }
                }
                b"a:r" | b"a:fld" if ctx.in_tx_body || ctx.in_cell => {
                    ctx.in_run = true;
                    ctx.run = RunStyle::default();
                }
                b"a:t" | b"m:t" if ctx.in_tx_body || ctx.in_cell => {
                    ctx.in_t = true;
                    ctx.t_buf.clear();
                }
                // Only inside a run: `<a:br><a:rPr .../></a:br>` must not style the next run.
                b"a:rPr" if ctx.in_run => {
                    ctx.in_run_pr = true;
                    ctx.read_run_pr(&e, &reader);
                }
                b"a:hlinkClick" => {
                    ctx.active_hlink_rid = get_attr(&e, b"r:id", &reader);
                    ctx.hlink_run_text = Some(String::new());
                }
                b"a:tbl" => {
                    ctx.in_table = true;
                    ctx.table_rows.clear();
                }
                b"a:tr" if ctx.in_table => {
                    ctx.current_row.clear();
                }
                b"a:tc" if ctx.in_table => {
                    ctx.in_cell = true;
                    ctx.at_cell_para_start = true;
                    ctx.cell_text.clear();
                }
                b"a:blip" => {
                    if let Some(rid) = get_attr(&e, b"r:embed", &reader) {
                        ctx.emit_image(&rid);
                    }
                }
                _ => {}
            },

            Ok(Event::Empty(e)) => match e.name().as_ref() {
                b"a:br" if ctx.in_tx_body || ctx.in_cell => {
                    // two spaces before the newline so md renders it as a line break
                    ctx.push_run_text("  \n", "\n");
                }
                b"p:cNvPr" => {
                    let id = get_attr(&e, b"id", &reader);
                    ctx.in_title_shape = title_shape_id.is_some() && id == title_shape_id;
                }
                b"p:ph" => {
                    let t = get_attr(&e, b"type", &reader);
                    ctx.in_title_shape = matches!(t.as_deref(), Some("title") | Some("ctrTitle"));
                }
                b"a:buChar" | b"a:buAutoNum" => {
                    ctx.para.is_bullet = true;
                }
                b"a:buNone" if ctx.in_para_pr => {
                    ctx.para.is_bullet = false;
                    ctx.para.level = 0;
                }
                b"a:rPr" if ctx.in_run => {
                    ctx.read_run_pr(&e, &reader);
                }
                b"a:hlinkClick" => {
                    ctx.active_hlink_rid = get_attr(&e, b"r:id", &reader);
                    ctx.hlink_run_text = Some(String::new());
                }
                b"a:blip" => {
                    if let Some(rid) = get_attr(&e, b"r:embed", &reader) {
                        ctx.emit_image(&rid);
                    }
                }
                _ => {}
            },

            Ok(Event::Text(e)) => {
                if !ctx.in_t {
                    continue;
                }
                ctx.t_buf.push_str(&parse_text(&*e)?);
            }

            Ok(Event::GeneralRef(e)) => {
                if !ctx.in_t {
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
                ctx.t_buf.push_str(replacement);
            }

            Ok(Event::End(e)) => match e.name().as_ref() {
                b"p:sp" => {
                    ctx.in_title_shape = false;
                }
                b"p:txBody" => {
                    ctx.in_tx_body = false;
                    ctx.slide_md.push('\n');
                }
                b"a:pPr" => {
                    ctx.in_para_pr = false;
                }
                b"a:rPr" => {
                    ctx.in_run_pr = false;
                }
                b"a:t" | b"m:t" if ctx.in_t => {
                    ctx.in_t = false;
                    let raw = std::mem::take(&mut ctx.t_buf);
                    let styled = if ctx.in_title_shape && !ctx.in_cell {
                        raw.clone()
                    } else {
                        ctx.apply_run_style(&raw)
                    };
                    ctx.push_run_text(&styled, &raw);
                }
                b"a:r" | b"a:fld" => {
                    ctx.in_run = false;
                    if let Some(htext) = ctx.hlink_run_text.take() {
                        let url = ctx
                            .active_hlink_rid
                            .take()
                            .and_then(|rid| ctx.relationships.get(&rid))
                            .cloned()
                            .unwrap_or_default();
                        ctx.para_buf
                            .push_str(&format!("[{}]({})", htext.trim(), url));
                    }
                    ctx.active_hlink_rid = None;
                    ctx.run = RunStyle::default();
                }
                b"a:p" if ctx.in_tx_body => {
                    ctx.flush_para();
                }
                b"a:p" if ctx.in_cell => {
                    ctx.at_cell_para_start = true;
                }
                b"a:tbl" => {
                    ctx.flush_table();
                    ctx.in_table = false;
                }
                b"a:tr" if ctx.in_table => {
                    ctx.table_rows.push(std::mem::take(&mut ctx.current_row));
                }
                b"a:tc" if ctx.in_table => {
                    ctx.current_row.push(ctx.cell_text.trim().to_string());
                    ctx.cell_text.clear();
                    ctx.in_cell = false;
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

    Ok(ctx.slide_md)
}

pub fn parse_pptx(content: impl AsRef<[u8]>, inline: bool) -> Result<String, ParsingError> {
    let bytes = content.as_ref();
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| ParsingError::ArchiveError(e.to_string()))?;

    let slide_paths = collect_slide_paths(&mut archive);
    let mut slides: Vec<String> = Vec::new();

    // A slide's notesSlide relationship names its notes. Notes parts are numbered in the order
    // the notes were written, not by slide (with notes only on slide 2 they are
    // notesSlide1.xml), so a slide without that relationship falls back to the part with its
    // own number only when no other slide's relationship names that part.
    let named_notes: Vec<Option<String>> = slide_paths
        .iter()
        .map(|path| named_notes_path(&mut archive, path))
        .collect();
    let claimed_notes: HashSet<&str> = named_notes.iter().flatten().map(String::as_str).collect();

    for (idx, path) in slide_paths.iter().enumerate() {
        let slide_num = idx + 1;
        let rels = load_slide_rels(&mut archive, path);
        let images = load_slide_images(&mut archive, &rels);

        let mut xml = String::new();
        archive
            .by_name(path)
            .map_err(|e| ParsingError::ArchiveError(e.to_string()))?
            .read_to_string(&mut xml)?;

        let ctx = PptxContext::new(rels, images, inline);
        let mut slide_md = parse_slide(&xml, ctx)?;

        let notes_path = named_notes[idx].clone().or_else(|| {
            let numbered = format!("ppt/notesSlides/notesSlide{}.xml", slide_num);
            (!claimed_notes.contains(numbered.as_str())).then_some(numbered)
        });
        if let Some(notes) = notes_path.and_then(|notes_path| load_notes(&mut archive, &notes_path))
        {
            slide_md.push_str(&format!("\n> {}\n", notes));
        }

        let trimmed = slide_md.trim().to_string();
        if !trimmed.is_empty() {
            slides.push(trimmed);
        }
    }

    Ok(slides.join("\n\n---\n\n"))
}

#[cfg(test)]
mod tests {
    use super::{PptxContext, parse_pptx, parse_slide};
    use std::collections::HashMap;
    static FIXTURE: &[u8] = include_bytes!("../fixtures/fixture.pptx");

    fn parse() -> String {
        parse_pptx(FIXTURE, true).expect("fixture should parse without error")
    }

    #[test]
    fn slide_structure() {
        let md = parse();
        assert_eq!(
            md.matches("\n---\n").count(),
            6,
            "expected 6 slide separators"
        );
        assert!(
            !md.trim_end().ends_with("---"),
            "must not end with separator"
        );
    }

    #[test]
    fn slide1_title_and_subtitle() {
        let md = parse();
        assert!(md.contains("# Comprehensive PPTX Fixture"), "title missing");
        assert!(
            md.contains("Subtitle text on title slide"),
            "subtitle missing"
        );
    }

    /// A three-slide deck whose only notes part is `notesSlide1.xml`, named by the
    /// `notesSlide` relationship of `notes_slide` (or by no slide), split into slides.
    fn deck_with_one_notes_part(notes_slide: Option<usize>) -> Vec<String> {
        use std::io::Write;
        use zip::write::{SimpleFileOptions, ZipWriter};

        const SLIDE: &str = r#"<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr id="2" name="Body"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:txBody><a:bodyPr/><a:p><a:r><a:t>TEXT</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
        const RELS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        let rels = |extra: &str| {
            format!(
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{RELS}/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>{extra}</Relationships>"#
            )
        };
        let notes = r#"<p:notes xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr id="3" name="Notes"/><p:cNvSpPr/><p:nvPr><p:ph type="body" idx="1"/></p:nvPr></p:nvSpPr><p:txBody><a:bodyPr/><a:p><a:r><a:t>The only note</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:notes>"#;

        let mut bytes = Vec::new();
        {
            let mut zip = ZipWriter::new(std::io::Cursor::new(&mut bytes));
            let options = SimpleFileOptions::default();
            let notes_rel = format!(
                r#"<Relationship Id="rId2" Type="{RELS}/notesSlide" Target="../notesSlides/notesSlide1.xml"/>"#
            );
            for n in 1..=3 {
                zip.start_file(format!("ppt/slides/slide{n}.xml"), options)
                    .unwrap();
                zip.write_all(SLIDE.replace("TEXT", &format!("Slide {n}")).as_bytes())
                    .unwrap();
                zip.start_file(format!("ppt/slides/_rels/slide{n}.xml.rels"), options)
                    .unwrap();
                let extra = if notes_slide == Some(n) {
                    notes_rel.as_str()
                } else {
                    ""
                };
                zip.write_all(rels(extra).as_bytes()).unwrap();
            }
            zip.start_file("ppt/notesSlides/notesSlide1.xml", options)
                .unwrap();
            zip.write_all(notes.as_bytes()).unwrap();
            zip.finish().unwrap();
        }

        let md = parse_pptx(&bytes, true).expect("deck should parse");
        md.split("\n\n---\n\n").map(str::to_string).collect()
    }

    /// Only slide 2 has notes, so they are `notesSlide1.xml`: the slide's relationship, not
    /// the file number, says which slide they belong to.
    #[test]
    fn speaker_notes_follow_the_slide_relationship() {
        let slides = deck_with_one_notes_part(Some(2));
        assert_eq!(slides.len(), 3, "{slides:?}");
        assert!(!slides[0].contains("The only note"), "{slides:?}");
        assert!(slides[1].contains("The only note"), "{slides:?}");
        assert!(!slides[2].contains("The only note"), "{slides:?}");
    }

    /// A deck written without slide-to-notes relationships still pairs `notesSlide1.xml`
    /// with slide 1, because no slide names it.
    #[test]
    fn speaker_notes_no_slide_names_keep_their_number() {
        let slides = deck_with_one_notes_part(None);
        assert_eq!(slides.len(), 3, "{slides:?}");
        assert!(slides[0].contains("The only note"), "{slides:?}");
        assert!(!slides[1].contains("The only note"), "{slides:?}");
    }

    #[test]
    fn speaker_notes() {
        let md = parse();
        assert!(
            md.contains("Speaker notes for slide one."),
            "slide 1 notes missing"
        );
        assert!(
            md.contains("These are the speaker notes for slide seven."),
            "slide 7 notes missing"
        );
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
    fn bullet_lists() {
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
    fn table_structure() {
        let md = parse();
        assert!(md.contains("|---"), "table GFM separator missing");
        assert!(
            md.contains("| Name |") || md.contains("| **Name**"),
            "table header missing"
        );
        assert!(md.contains("| Alice |"), "Alice row missing");
        assert!(md.contains("| New York |"), "New York cell missing");
        assert!(md.contains("| Bob |"), "Bob row missing");
        assert!(md.contains("| Carol |"), "Carol row missing");
    }

    #[test]
    fn image_base64() {
        let md = parse();
        assert!(
            md.contains("![Image](data:image/png;base64,"),
            "base64 image missing"
        );
    }

    #[test]
    fn unicode() {
        let md = parse();
        assert!(md.contains("中文"), "CJK missing");
        assert!(md.contains("שלום"), "Hebrew missing");
    }

    #[test]
    fn no_raw_xml() {
        let md = parse();
        assert!(!md.contains("<p:"), "PresentationML leaked");
        assert!(!md.contains("<a:"), "DrawingML leaked");
    }

    #[test]
    fn paragraphs_of_a_cell_get_their_own_lines() {
        let row = |paras: &str| format!("<a:tr><a:tc><a:txBody>{paras}</a:txBody></a:tc></a:tr>");
        let xml = format!(
            "<p:sld><p:cSld><p:spTree><p:graphicFrame><a:tbl>{}{}</a:tbl></p:graphicFrame>\
             </p:spTree></p:cSld></p:sld>",
            row("<a:p><a:r><a:t>Contact</a:t></a:r></a:p>"),
            row("<a:p><a:r><a:t>Jane Doe</a:t></a:r></a:p><a:p/>\
                 <a:p><a:r><a:t>12 Main St</a:t></a:r></a:p>"),
        );
        let md = parse_slide(&xml, PptxContext::new(HashMap::new(), HashMap::new(), true)).unwrap();
        assert!(
            md.contains("| Jane Doe<br>12 Main St |"),
            "paragraphs run together: {md:?}"
        );
    }

    #[test]
    fn soft_line_break_is_kept() {
        let xml = "<p:sld><p:cSld><p:spTree><p:sp><p:txBody><a:p>\
                   <a:r><a:t>First line</a:t></a:r><a:br/><a:r><a:t>Second line</a:t></a:r>\
                   <a:br><a:rPr/></a:br><a:r><a:t>Third line</a:t></a:r>\
                   </a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>";
        let md = parse_slide(xml, PptxContext::new(HashMap::new(), HashMap::new(), true)).unwrap();
        assert!(
            md.contains("First line  \nSecond line  \nThird line"),
            "line break lost: {md:?}"
        );
    }

    fn slide_with_body(body: &str) -> String {
        let xml = format!(
            "<p:sld><p:cSld><p:spTree><p:sp><p:txBody>{body}</p:txBody></p:sp>\
             </p:spTree></p:cSld></p:sld>"
        );
        parse_slide(&xml, PptxContext::new(HashMap::new(), HashMap::new(), true)).unwrap()
    }

    #[test]
    fn run_properties_work_for_self_closing_rpr_and_boolean_attrs() {
        let run = |rpr: &str| {
            slide_with_body(&format!("<a:p><a:r>{rpr}<a:t>word</a:t></a:r></a:p>"))
                .trim()
                .to_string()
        };

        for (attr, styled) in [("b", "**word**"), ("i", "*word*")] {
            for on in ["1", "true"] {
                assert_eq!(run(&format!(r#"<a:rPr {attr}="{on}"/>"#)), styled);
                assert_eq!(run(&format!(r#"<a:rPr {attr}="{on}"></a:rPr>"#)), styled);
            }
            for off in ["0", "false"] {
                assert_eq!(run(&format!(r#"<a:rPr {attr}="{off}"/>"#)), "word");
            }
        }
        assert_eq!(run(r#"<a:rPr b="true" i="1"/>"#), "***word***");
        assert_eq!(run(r#"<a:rPr u="sng"/>"#), "<u>word</u>");
        assert_eq!(run(r#"<a:rPr u="none"/>"#), "word");
        assert_eq!(run(r#"<a:rPr strike="sngStrike"/>"#), "~~word~~");
        assert_eq!(run(r#"<a:rPr strike="dblStrike"/>"#), "~~word~~");
        assert_eq!(run(r#"<a:rPr strike="noStrike"/>"#), "word");

        // Formatting survives tag whitespace and XML entities, and ends with the run.
        let md = slide_with_body(
            "<a:p>\n\
               <a:r>\n  <a:rPr b=\"1\"/>\n  <a:t>R&amp;D &lt; 10</a:t>\n</a:r>\n\
               <a:r><a:t> plain</a:t></a:r>\n\
               <a:r><a:rPr b=\"1\" i=\"1\" u=\"sng\" strike=\"sngStrike\"/></a:r>\n\
               <a:r><a:t> after</a:t></a:r>\n\
             </a:p>",
        );
        assert_eq!(md.trim(), "**R&D < 10** plain after", "{md:?}");
    }

    #[test]
    fn run_formatting_is_applied_inside_table_cells() {
        let cell = |body: &str| format!("<a:tc><a:txBody>{body}</a:txBody></a:tc>");
        let xml = format!(
            "<p:sld><p:cSld><p:spTree><p:graphicFrame>\
               <p:nvGraphicFramePr><p:cNvPr id=\"5\" name=\"Table 0\"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr>\
               <a:tbl>\
                 <a:tr>{}{}</a:tr>\
                 <a:tr>{}{}</a:tr>\
               </a:tbl></p:graphicFrame></p:spTree></p:cSld></p:sld>",
            cell(r#"<a:p><a:r><a:rPr sz="2400" b="1"/><a:t>Header</a:t></a:r></a:p>"#),
            cell(r#"<a:p><a:r><a:rPr b="true"></a:rPr><a:t>Notes</a:t></a:r></a:p>"#),
            cell(
                r#"<a:p><a:r><a:rPr i="1"/><a:t>A | B</a:t></a:r><a:r><a:t> plain</a:t></a:r></a:p>
                   <a:p><a:r><a:rPr b="1"/><a:t>Line 2</a:t></a:r></a:p>"#,
            ),
            cell(
                r#"<a:p><a:r><a:rPr u="sng"/><a:t>R&amp;D</a:t></a:r>
                   <a:r><a:rPr strike="sngStrike"/><a:t> old</a:t></a:r>
                   <a:r><a:rPr b="0" i="false"/><a:t> ok</a:t></a:r>
                   <a:br><a:rPr b="1"/></a:br>
                   <a:r><a:t>next</a:t></a:r></a:p>"#,
            ),
        );
        let md = parse_slide(&xml, PptxContext::new(HashMap::new(), HashMap::new(), true)).unwrap();
        assert!(
            md.contains("| **Header** | **Notes** |"),
            "table header formatting lost: {md:?}"
        );
        assert!(
            md.contains("| *A \\| B* plain<br>**Line 2** | <u>R&D</u> ~~old~~ ok  <br>next |"),
            "table cell formatting or escaping wrong: {md:?}"
        );
    }

    #[test]
    fn non_run_rpr_does_not_leak_formatting_to_next_run() {
        let md = slide_with_body(
            "<a:p>\
               <a:r><a:t>one</a:t></a:r>\
               <a:br><a:rPr b=\"1\" i=\"1\" u=\"sng\" strike=\"sngStrike\"/></a:br>\
               <a:r><a:t>two</a:t></a:r>\
               <a:br><a:rPr b=\"1\" i=\"1\" u=\"sng\" strike=\"sngStrike\"></a:rPr></a:br>\
               <a:r><a:t>three</a:t></a:r>\
               <a:endParaRPr b=\"1\" i=\"1\" u=\"sng\" strike=\"sngStrike\"/>\
             </a:p>\
             <a:p>\
               <a:r><a:t>next</a:t></a:r>\
               <a:endParaRPr b=\"1\"><a:solidFill/></a:endParaRPr>\
             </a:p>\
             <a:p><a:r><a:t>last</a:t></a:r></a:p>",
        );
        assert_eq!(md.trim(), "one  \ntwo  \nthree\nnext\nlast", "{md:?}");
    }

    #[test]
    fn hyperlink_with_rpr_keeps_link_and_does_not_leak_style() {
        let mut rels = HashMap::new();
        rels.insert("rId1".to_string(), "https://example.com".to_string());
        let xml = "<p:sld><p:cSld><p:spTree><p:sp><p:txBody><a:p>\
                   <a:r><a:rPr b=\"1\" u=\"sng\"><a:hlinkClick r:id=\"rId1\"/></a:rPr><a:t>A &amp; B</a:t></a:r>\
                   <a:r><a:t> after</a:t></a:r>\
                   </a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>";
        let md = parse_slide(xml, PptxContext::new(rels, HashMap::new(), true)).unwrap();
        assert_eq!(md.trim(), "[A & B](https://example.com) after", "{md:?}");
    }

    #[test]
    fn formula_text_is_kept() {
        let md = slide_with_body(
            "<a:p><a:r><a:t>Formula: </a:t></a:r>\
             <a14:m><m:oMathPara><m:oMath><m:r><m:t>E=mc2</m:t></m:r></m:oMath></m:oMathPara></a14:m>\
             </a:p>",
        );
        assert_eq!(md.trim(), "Formula: E=mc2", "{md:?}");
    }

    #[test]
    fn field_formatting_is_kept_and_does_not_leak() {
        let md = slide_with_body(
            "<a:p><a:r><a:t>Date: </a:t></a:r>\
             <a:fld id=\"{1}\" type=\"datetime\"><a:rPr b=\"1\"/><a:t>25.12.2026</a:t></a:fld>\
             <a:r><a:t> tail</a:t></a:r></a:p>",
        );
        assert_eq!(md.trim(), "Date: **25.12.2026** tail", "{md:?}");
    }

    #[test]
    fn styled_runs_in_title_do_not_leave_stray_markdown() {
        let xml = "<p:sld><p:cSld><p:spTree><p:sp>\
                   <p:nvSpPr><p:cNvPr id=\"2\" name=\"Title\"/><p:cNvSpPr/><p:nvPr><p:ph type=\"title\"/></p:nvPr></p:nvSpPr>\
                   <p:txBody>\
                     <a:p><a:r><a:rPr b=\"1\"/><a:t>T</a:t></a:r><a:r><a:rPr b=\"1\"/><a:t>ext</a:t></a:r></a:p>\
                     <a:p><a:r><a:rPr b=\"1\"/><a:t>Bold</a:t></a:r><a:r><a:t> rest</a:t></a:r></a:p>\
                     <a:p><a:r><a:rPr u=\"sng\"/><a:t>Agenda</a:t></a:r></a:p>\
                   </p:txBody></p:sp></p:spTree></p:cSld></p:sld>";
        let md = parse_slide(xml, PptxContext::new(HashMap::new(), HashMap::new(), true)).unwrap();
        assert_eq!(md.trim(), "# Text\n# Bold rest\n# Agenda", "{md:?}");
    }
}
