use std::{borrow::Cow, sync::LazyLock};

use comrak::nodes::{AstNode, NodeValue};
use regex::Regex;

// U+FDD0 is reserved
static STAND_IN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("\u{FDD0}([0-9]+)\u{FDD0}").unwrap());

#[tracing::instrument(name = "stash base64", skip_all)]
pub fn stash(text: &str) -> (String, Vec<&str>) {
    const MARKER: &str = ";base64,";
    const MIN: usize = 1024;
    let is_base64 = |b: u8| {
        (b.wrapping_sub(b'0') < 10) // 0-9
            | ((b | 32).wrapping_sub(b'a') < 26) // A-Z and a-z
            | (b == b'+')
            | (b == b'/')
            | (b == b'=')
    };
    let mut images = Vec::new();
    let (mut out, mut done) = (String::new(), 0);

    let mut from = 0;
    // start from markers
    while let Some(marker) = text[from..].find(MARKER) {
        let start = from + marker + MARKER.len();
        let rest = &text[start..];
        let bytes = rest.as_bytes();
        // no short circuit inside a block, so the compiler can check it all at once
        // hoping compiler chan will simd it :)
        let whole = 64
            * bytes
                .as_chunks::<64>()
                .0
                .iter()
                .take_while(|c| c.iter().fold(true, |ok, &b| ok & is_base64(b)))
                .count();
        // find where it stops within blocks
        let len = whole + bytes[whole..].iter().take_while(|&&b| is_base64(b)).count();
        from = start + len;
        if len < MIN {
            continue;
        }

        // stash
        out.push_str(&text[done..start]);
        out.push_str(&format!("\u{FDD0}{}\u{FDD0}", images.len()));
        images.push(&rest[..len]);
        done = start + len;
    }
    out.push_str(&text[done..]);
    (out, images)
}

pub fn unstash<'a>(text: &'a str, images: &[&'a str]) -> Cow<'a, str> {
    // text that is only a stand in only
    let only = text
        .strip_prefix('\u{FDD0}')
        .and_then(|t| t.strip_suffix('\u{FDD0}'))
        .and_then(|i| i.parse().ok())
        .and_then(|i: usize| images.get(i));
    if let Some(&image) = only {
        return Cow::Borrowed(image);
    }

    STAND_IN_RE.replace_all(text, |caps: &regex::Captures| {
        // borrowed, so the image is copied once into the result and not twice
        match caps[1].parse().ok().and_then(|i: usize| images.get(i)) {
            Some(&image) => Cow::Borrowed(image),
            None => Cow::Owned(caps[0].to_owned()),
        }
    })
}

// done on the tree and not on the text, so the parser never has to read the images
pub fn unstash_ast<'a>(root: &'a AstNode<'a>, images: &[&str]) {
    let restore = |text: &mut String| {
        if let Cow::Owned(restored) = unstash(text, images) {
            *text = restored;
        }
    };

    for node in root.descendants() {
        match &mut node.data.borrow_mut().value {
            NodeValue::Text(text) => {
                if let Cow::Owned(restored) = unstash(text, images) {
                    *text = restored.into();
                }
            }
            NodeValue::Link(link) => {
                restore(&mut link.url);
                restore(&mut link.title);
            }
            NodeValue::Image(link) => {
                // a data uri keeps its stand in, the image preprocessor reads the stash itself
                if !link.url.starts_with("data:") {
                    restore(&mut link.url);
                }
                restore(&mut link.title);
            }
            NodeValue::WikiLink(link) => restore(&mut link.url),
            NodeValue::CodeBlock(code) => {
                restore(&mut code.info);
                restore(&mut code.literal);
            }
            NodeValue::Code(code) => restore(&mut code.literal),
            NodeValue::Math(math) => restore(&mut math.literal),
            NodeValue::HtmlBlock(html) => restore(&mut html.literal),
            NodeValue::HtmlInline(text) | NodeValue::Raw(text) | NodeValue::FrontMatter(text) => {
                restore(text)
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown_viewer::html_preprocessor;
    use comrak::{Arena, Options, parse_document};

    #[test]
    fn test_base64_comes_back_untouched() {
        let long = "QUJD+/9=".repeat(400);
        let url = format!("data:image/png;base64,{long}");

        for text in [
            format!("![a]({url})\n\n![b]({url}#10x)"),
            format!("```\n<div>{url}</div>\n```\n\n`{url}`"),
            format!("\u{FDD0}7\u{FDD0} ;base64,short ![a]({url})"),
            format!("| {url} |\n\n> {url}\n\n![b](data:x;base64,{long}\n{long})"),
        ] {
            let (slim, images) = stash(&text);
            assert!(slim.len() < text.len());
            assert_eq!(unstash(&slim, &images), text);
        }
    }

    // the stand in has to survive html turning into markdown
    #[test]
    fn test_base64_survives_the_html_preprocessor() {
        let long = "QUJD+/9=".repeat(400);
        let url = format!("data:image/png;base64,{long}");
        let html = format!(r#"<img src="{url}" alt="a" width="10"/>"#);

        let (slim, images) = stash(&html);
        let md = html_preprocessor::process(&slim);
        assert_eq!(unstash(&md, &images), format!("![a]({url}#10x)"));
    }

    #[test]
    fn test_base64_is_put_back_on_the_tree() {
        let long = "QUJD+/9=".repeat(400);
        let url = format!("data:image/png;base64,{long}");
        let text = format!("![a]({url}) [b]({url}) `{url}` {url}\n\n```\n{url}\n```");

        let (slim, images) = stash(&text);
        let arena = Arena::new();
        let root = parse_document(&arena, &slim, &Options::default());
        unstash_ast(root, &images);

        let found: usize = root
            .descendants()
            .map(|node| match &node.data.borrow().value {
                NodeValue::Image(link) | NodeValue::Link(link) => link.url.matches(&long).count(),
                NodeValue::Code(code) => code.literal.matches(&long).count(),
                NodeValue::CodeBlock(code) => code.literal.matches(&long).count(),
                NodeValue::Text(text) => text.matches(&long).count(),
                _ => 0,
            })
            .sum();
        // all but the image, which keeps its stand-in
        assert_eq!(found, 4);
    }
}
