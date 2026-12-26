pub mod base64_stash;
pub mod html_preprocessor;
pub mod image_preprocessor;
pub mod render;
pub mod utils;

use crate::{
    markdown_viewer::{
        render::build_toc,
        utils::{embed_blocks, preprocess_ast},
    },
    themes::CustomTheme,
};
use comrak::{Arena, format_html_with_plugins, options, plugins::syntect::SyntectAdapterBuilder};
use image_preprocessor::ImagePreprocessor;
use itertools::Itertools;
use render::{AnsiContext, RESET, parse_node};
use syntect::highlighting::ThemeSet;

use crate::config::{McatConfig, Theme};
use crate::trace;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use tracing::info_span;

pub fn md_to_ansi(
    md: &str,
    mut config: McatConfig,
    markdown_file_path: Option<&Path>,
    merged_dirs: &[PathBuf],
) -> Result<String> {
    let _section = trace::section!("render markdown");
    let (slim, images) = base64_stash::stash(md);
    let slim = html_preprocessor::process(&slim);

    let arena = Arena::new();
    let opts = comrak_options();
    let root = info_span!("markdown parsing").in_scope(|| {
        let root = comrak::parse_document(&arena, &slim, &opts);
        base64_stash::unstash_ast(root, &images);
        preprocess_ast(root);
        root
    });

    let padding = config.padding as usize;

    // changing to forced inline in case of images rendered
    let wininfo = config
        .wininfo
        .as_mut()
        .context("this is likely a bug, wininfo isn't set at the md_to_ansi")?;
    wininfo.needs_inline = true;
    wininfo.sc_width = wininfo.sc_width.saturating_sub((padding * 2) as u16);

    let ps = two_face::syntax::extra_newlines();
    let theme = config.theme.to_custom();
    let image_preprocessor =
        ImagePreprocessor::new(root, &config, markdown_file_path, merged_dirs, &images)?;
    let _rendering = info_span!("rendering").entered();
    let mut ctx = AnsiContext {
        ps,
        theme,
        wininfo: config.wininfo.unwrap(),
        hide_line_numbers: config.no_linenumbers,
        render_kitty_headers: config.md_kitty_headers,
        center: false,
        image_preprocessor,
        show_frontmatter: config.header,
        syntax_map: config.syntax_map.clone(),

        blockquote_fenced_offset: None,
        collecting_depth: 0,
        under_header: false,
        force_simple_code_block: 0,
        list_depth: 0,
    };

    let toc = if config.toc {
        build_toc(root, &mut ctx)
    } else {
        String::new()
    };

    let mut output = String::new();
    if !toc.is_empty() {
        output.push_str(&toc);
        output.push_str("\n\n");
    }
    output.push_str(&ctx.theme.foreground.fg);
    output.push_str(&parse_node(root, &mut ctx));

    let mut res = output.replace(RESET, &format!("{RESET}{}", ctx.theme.foreground.fg));

    // replace images
    res = image_preprocessor::insert_images(&res, ctx.image_preprocessor.mapper.values());

    // apply horizontal padding
    if padding > 0 {
        let pad = " ".repeat(padding);
        res = res.lines().map(|line| format!("{pad}{line}")).join("\n");
    }

    if !res.ends_with('\n') {
        res.push('\n');
    }

    Ok(res)
}

pub fn md_to_html(markdown: &str, theme: &Theme) -> String {
    let options = comrak_options();

    let arena = Arena::new();
    let root = comrak::parse_document(&arena, markdown, &options);
    preprocess_ast(root);
    embed_blocks(root, theme);

    let theme = CustomTheme::from(theme);
    let mut theme_set = ThemeSet::load_defaults();
    let mut plugins = options::Plugins::default();
    theme_set
        .themes
        .insert("dark".to_string(), theme.to_syntect_theme());
    let adapter = SyntectAdapterBuilder::new()
        .theme("dark")
        .theme_set(theme_set)
        .syntax_set(two_face::syntax::extra_newlines())
        .build();
    plugins.render.codefence_syntax_highlighter = Some(&adapter);

    let mut html = String::new();
    format_html_with_plugins(root, &options, &mut html, &plugins).unwrap();
    format!(
        r#"
<!DOCTYPE html>
<html>
<head>
  <meta charset="utf-8">
  <style>{}</style>
</head>
<body>
  {}
</body>
</html>
"#,
        theme.to_html_style(),
        html
    )
}

fn comrak_options<'a>() -> options::Options<'a> {
    let mut options = options::Options::default();

    options.extension.strikethrough = true;
    options.extension.footnotes = true;
    options.extension.front_matter_delimiter = Some("---".to_owned());
    options.extension.superscript = true;
    options.extension.table = true;
    options.extension.autolink = true;
    options.extension.tasklist = true;
    options.extension.description_lists = true;
    options.extension.math_code = true;
    options.extension.math_dollars = true;
    options.extension.alerts = true;
    options.extension.wikilinks_title_after_pipe = true;
    options.extension.spoiler = true;
    options.extension.multiline_block_quotes = true;
    options.extension.block_directive = true;
    options.extension.highlight = true;
    options.parse.smart = true;
    options.parse.relaxed_tasklist_matching = true;
    options.extension.shortcodes = true;

    options.extension.tagfilter = true;
    options.render.r#unsafe = true;

    options
}
