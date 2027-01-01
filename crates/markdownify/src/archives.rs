use crate::{MarkdownifyInput, error::ParsingError, inline_image_len, push_inline_image};
use std::{
    collections::BTreeMap,
    io::{Cursor, Read},
    path::Path,
};
use tar::Archive;
use zip::ZipArchive;

pub fn parse_zip(
    content: impl AsRef<[u8]>,
    allow_inline_images: bool,
) -> Result<String, ParsingError> {
    let mut archive = ZipArchive::new(Cursor::new(content))
        .map_err(|e| ParsingError::ArchiveError(e.to_string()))?;
    let mut tree = FileTree::default();

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| ParsingError::ArchiveError(e.to_string()))?;

        if entry.is_dir() {
            continue;
        }

        let name = entry
            .name()
            .map_err(|e| ParsingError::ArchiveError(e.to_string()))?;
        if should_skip_file(&name) {
            continue;
        }
        let ext = Path::new(&*name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase());
        let name = name.into_owned();

        let mut contents = Vec::new();
        entry
            .read_to_end(&mut contents)
            .map_err(|e| ParsingError::ArchiveError(e.to_string()))?;

        let mut input = MarkdownifyInput::from_bytes(contents, name.clone())?;
        input.allow_inline_images(allow_inline_images);
        input.ext = ext;
        let text = input.convert()?;
        tree.add_file(name, text);
    }

    tree.render()
}

pub fn parse_tar(
    content: impl AsRef<[u8]>,
    allow_inline_images: bool,
) -> Result<String, ParsingError> {
    let mut archive = Archive::new(Cursor::new(content));
    let mut tree = FileTree::default();

    for entry in archive
        .entries()
        .map_err(|e| ParsingError::ArchiveError(e.to_string()))?
    {
        let mut entry = entry.map_err(|e| ParsingError::ArchiveError(e.to_string()))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }

        let name = entry
            .path()
            .map_err(|e| ParsingError::ArchiveError(e.to_string()))?
            .to_string_lossy()
            .to_string();
        if should_skip_file(&name) {
            continue;
        }

        let mut contents = Vec::new();
        entry
            .read_to_end(&mut contents)
            .map_err(|e| ParsingError::ArchiveError(e.to_string()))?;

        let mut input = MarkdownifyInput::from_bytes(contents, name.clone())?;
        input.allow_inline_images(allow_inline_images);
        input.ext = Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase());
        let text = input.convert()?;
        tree.add_file(name, text);
    }

    tree.render()
}

fn should_skip_file(name: &str) -> bool {
    name.starts_with("__MACOSX/")
        || name.contains("/._")
        || Path::new(name)
            .file_name()
            .is_some_and(|f| f.to_string_lossy().starts_with("._"))
}

enum Content {
    Markdown(String),
    /// kept as bytes until rendering
    Image(Vec<u8>),
}

#[derive(Default)]
pub struct FileTree {
    files: BTreeMap<String, Content>,
}

impl FileTree {
    pub fn add_file(&mut self, path: String, content: String) {
        self.files.insert(path, Content::Markdown(content));
    }

    pub fn add_image(&mut self, path: String, bytes: Vec<u8>) {
        self.files.insert(path, Content::Image(bytes));
    }

    pub fn render(self) -> Result<String, ParsingError> {
        if self.files.is_empty() {
            return Ok(String::new());
        }

        let size = self
            .files
            .values()
            .map(|content| match content {
                Content::Markdown(md) => md.len(),
                Content::Image(bytes) => inline_image_len(bytes),
            })
            .sum::<usize>();
        let mut output = String::with_capacity(size + self.files.len() * 256);
        output.push_str("```file-tree\n");
        self.render_tree(&mut output);
        output.push_str("```\n\n");

        for (name, content) in self.files {
            output.push_str("# File: ");
            output.push_str(&name);
            output.push_str("\n\n");
            match content {
                Content::Markdown(md) => output.push_str(&md),
                Content::Image(bytes) => push_inline_image(&mut output, &bytes),
            }
            output.push_str("\n\n");
        }
        Ok(output)
    }

    fn render_tree(&self, output: &mut String) {
        let mut root: BTreeMap<String, Node> = BTreeMap::new();

        for path in self.files.keys() {
            let parts: Vec<&str> = if path.contains("://") {
                vec![path.as_str()]
            } else {
                path.split('/').collect()
            };
            let mut current = &mut root;

            for (i, &part) in parts.iter().enumerate() {
                let is_file = i == parts.len() - 1;
                current = &mut current
                    .entry(part.to_string())
                    .or_insert(Node {
                        children: BTreeMap::new(),
                        is_file,
                    })
                    .children;
            }
        }

        render_tree(&root, output, String::new());
    }
}

struct Node {
    children: BTreeMap<String, Node>,
    is_file: bool,
}

fn render_tree(nodes: &BTreeMap<String, Node>, output: &mut String, prefix: String) {
    let items: Vec<_> = nodes.iter().collect();

    for (idx, (name, node)) in items.iter().enumerate() {
        let is_last = idx == items.len() - 1;
        let connector = if is_last { "└── " } else { "├── " };

        output.push_str(&prefix);
        output.push_str(connector);
        output.push_str(name);
        if !node.is_file {
            output.push('/');
        }
        output.push('\n');

        if !node.children.is_empty() {
            let extension = if is_last { "    " } else { "│   " };
            render_tree(&node.children, output, format!("{}{}", prefix, extension));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_tar;

    #[test]
    fn tar_skips_macos_metadata_files() {
        let mut builder = tar::Builder::new(Vec::new());
        for name in ["a.txt", "._a.txt", "docs/._b.txt"] {
            let mut header = tar::Header::new_gnu();
            header.set_size(5);
            header.set_mode(0o644);
            builder
                .append_data(&mut header, name, &b"hello"[..])
                .unwrap();
        }
        let md = parse_tar(builder.into_inner().unwrap(), false).unwrap();
        assert_eq!(
            md,
            "```file-tree\n└── a.txt\n```\n\n# File: a.txt\n\n```txt\nhello\n```\n\n"
        );
    }
}
