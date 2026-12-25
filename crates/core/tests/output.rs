use std::io::Write;

use assert_cmd::Command;
use base64::{
    Engine,
    engine::general_purpose::{self},
};
use predicates::prelude::*;
use tempfile::Builder;

/// mcat with what the output depends on pinned, so the machine running the tests doesn't matter
fn headless_mcat() -> Command {
    let mut cmd = Command::cargo_bin("mcat").unwrap();
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("MCAT_") {
            cmd.env_remove(key);
        }
    }
    cmd.env_remove("TMUX").env("TERM", "xterm");
    cmd.args(["--no-probe", "--sc", "100x40", "--spx", "900x720"]);
    cmd.args(["--theme", "github", "--paging", "never"]);
    cmd
}

fn dummy_pdf() -> Vec<u8> {
    general_purpose::STANDARD
        .decode(
            "JVBERi0xLjQKMSAwIG9iago8PC9UeXBlIC9DYXRhbG9nCi9QYWdlcyAyIDAgUgo+PgplbmRvYmoK\
         MiAwIG9iago8PC9UeXBlIC9QYWdlcwovS2lkcyBbMyAwIFJdCi9Db3VudCAxCj4+CmVuZG9iagoz\
         IDAgb2JqCjw8L1R5cGUgL1BhZ2UKL1BhcmVudCAyIDAgUgovTWVkaWFCb3ggWzAgMCA1OTUgODQy\
         XQovQ29udGVudHMgNSAwIFIKL1Jlc291cmNlcyA8PC9Qcm9jU2V0IFsvUERGIC9UZXh0XQovRm9u\
         dCA8PC9GMSA0IDAgUj4+Cj4+Cj4+CmVuZG9iago0IDAgb2JqCjw8L1R5cGUgL0ZvbnQKL1N1YnR5\
         cGUgL1R5cGUxCi9OYW1lIC9GMQovQmFzZUZvbnQgL0hlbHZldGljYQovRW5jb2RpbmcgL01hY1Jv\
         bWFuRW5jb2RpbmcKPj4KZW5kb2JqCjUgMCBvYmoKPDwvTGVuZ3RoIDUzCj4+CnN0cmVhbQpCVAov\
         RjEgMjAgVGYKMjIwIDQwMCBUZAooRHVtbXkgUERGKSBUagpFVAplbmRzdHJlYW0KZW5kb2JqCnhy\
         ZWYKMCA2CjAwMDAwMDAwMDAgNjU1MzUgZgowMDAwMDAwMDA5IDAwMDAwIG4KMDAwMDAwMDA2MyAw\
         MDAwMCBuCjAwMDAwMDAxMjQgMDAwMDAgbgowMDAwMDAwMjc3IDAwMDAwIG4KMDAwMDAwMDM5MiAw\
         MDAwMCBuCnRyYWlsZXIKPDwvU2l6ZSA2Ci9Sb290IDEgMCBSCj4+CnN0YXJ0eHJlZgo0OTUKJSVF\
         T0YK",
        )
        .unwrap()
}

fn has_cursor_forward_escape(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == 0x1b && bytes[i + 1] == b'[' {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 2 && j < bytes.len() && bytes[j] == b'C' {
                return true;
            }
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    false
}

#[test]
fn stdin_md_output_is_raw_markdown() {
    headless_mcat()
        .arg("--output")
        .arg("md")
        .write_stdin("# Header\n\nhello world")
        .assert()
        .success()
        .stdout(predicate::str::starts_with("# Header"));
}

#[test]
fn stdin_md_output_is_html() {
    headless_mcat()
        .arg("--output")
        .arg("html")
        .write_stdin("# Header\n\nhello world")
        .assert()
        .success()
        .stdout(predicate::str::contains("<h1>"))
        .stdout(predicate::str::contains("Header"));
}

#[test]
fn stdin_svg_output_is_image() {
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"></svg>"#;
    let output = headless_mcat()
        .arg("--output")
        .arg("image")
        .write_stdin(svg)
        .output()
        .unwrap();

    assert!(output.status.success());
    assert!(output.stdout.starts_with(b"\x89PNG"));
}

#[test]
fn stdin_pdf_output_is_image() {
    let output = headless_mcat()
        .arg("--output")
        .arg("image")
        .write_stdin(dummy_pdf())
        .output()
        .unwrap();

    assert!(output.status.success());
    assert!(output.stdout.starts_with(b"\x89PNG"));
}

#[test]
fn stdin_pdf_inline_ascii_centers_by_default() {
    let output = headless_mcat()
        .args(["-o", "inline", "--ascii"])
        .write_stdin(dummy_pdf())
        .output()
        .unwrap();

    assert!(output.status.success());
    assert!(
        has_cursor_forward_escape(&output.stdout),
        "expected cursor-forward escape (\\x1b[NC) for centering"
    );
}

#[test]
fn stdin_pdf_inline_ascii_no_center_omits_escape() {
    let output = headless_mcat()
        .args(["-o", "inline", "--ascii", "--no-center"])
        .write_stdin(dummy_pdf())
        .output()
        .unwrap();

    assert!(output.status.success());
    assert!(
        !has_cursor_forward_escape(&output.stdout),
        "no cursor-forward escape expected when --no-center is set"
    );
}

// see https://github.com/Skardyy/mcat/issues/86
#[test]
fn rust_file_piped_is_raw() {
    let mut f = Builder::new().suffix(".rs").tempfile().unwrap();
    f.write_all(b"fn main() { println!(\"Hello\"); }\n")
        .unwrap();

    let output = headless_mcat().arg(f.path()).output().unwrap();

    assert!(output.status.success());
    assert_eq!(output.stdout, b"fn main() { println!(\"Hello\"); }\n");
}

#[test]
fn multiple_files_piped_concatenated_raw() {
    let mut a = Builder::new().suffix(".rs").tempfile().unwrap();
    a.write_all(b"fn a() {}\n").unwrap();
    let mut b = Builder::new().suffix(".rs").tempfile().unwrap();
    b.write_all(b"fn b() {}\n").unwrap();

    let output = headless_mcat()
        .arg(a.path())
        .arg(b.path())
        .output()
        .unwrap();

    assert!(output.status.success());
    assert_eq!(output.stdout, b"fn a() {}\nfn b() {}\n");
}

// see https://github.com/Skardyy/mcat/issues/91
#[test]
fn stdin_md_with_color_always_flag_is_rendered_not_raw() {
    let output = headless_mcat()
        .args(["--color", "always"])
        .write_stdin("# Header\n\nhello world")
        .output()
        .unwrap();

    assert!(output.status.success());
    assert!(
        output.stdout.contains(&b'\x1b'),
        "expected ANSI escape sequences in colored output"
    );
}

fn stdout_of(cmd: &mut Command) -> String {
    let output = cmd.output().unwrap();
    assert!(output.status.success());
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn render_tex(source: &str) -> String {
    let mut file = Builder::new().suffix(".tex").tempfile().unwrap();
    file.write_all(source.as_bytes()).unwrap();
    stdout_of(
        headless_mcat()
            .args(["--kitty", "--color", "always"])
            .arg(file.path()),
    )
}

#[test]
fn math_only_tex_is_rendered_as_image() {
    for source in [
        "$$a + b$$",
        r"\[ a \]",
        r"\begin{aligned} a &= b \end{aligned}",
    ] {
        assert!(render_tex(source).contains("\x1b_G"), "{source}");
    }
}

#[test]
fn non_math_tex_shows_as_code() {
    for source in ["plain prose", "$$a$$ prose $$b$$", r"\section{prose} $x$"] {
        let shown = render_tex(source);
        assert!(
            shown.contains("prose") && !shown.contains("\x1b_G"),
            "{source}"
        );
    }
}

fn render_md(source: &str, args: &[&str]) -> String {
    stdout_of(
        headless_mcat()
            .args(args)
            .args(["--ext", "md", "--color", "always"])
            .write_stdin(source),
    )
}

#[test]
fn mermaid_block_is_an_image_or_its_code() {
    let source = "```mermaid\ngraph TD\n  Start --> End\n```\n";

    // kitty should render image
    let kitty = render_md(source, &["--kitty", "--md-image", "all"]);
    assert!(kitty.contains("\x1b_G"));

    // ascii shouldn't
    let ascii = render_md(source, &["--ascii"]);
    assert!(ascii.contains("graph") && ascii.contains("Start") && !ascii.contains("\x1b_G"));
}

#[test]
fn html_embeds_mermaid_and_math() {
    // 4 blocks and 1 inline math
    let source = "```mermaid\ngraph TD\n  a --> b\n```\n\n$$a + b$$\n\n```math\nc\n```\n\n```math\n$$d$$\n```\n\n$x$\n";
    let html = render_md(source, &["--output", "html"]);
    assert_eq!(html.matches("data:image/svg+xml").count(), 5);
}

#[test]
fn svg_keeps_colors_of_transparent_pixels() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="#ff0000" fill-opacity="0.5"/></svg>"##;
    let output = headless_mcat()
        .args(["--output", "image"])
        .write_stdin(svg)
        .output()
        .unwrap();

    let img = image::load_from_memory(&output.stdout).unwrap().to_rgba8();
    assert_eq!(img.get_pixel(5, 5).0, [255, 0, 0, 128]);
}

#[test]
fn small_mermaid_math_renders_as_code_when_mdimage_small() {
    let args = ["--kitty", "--md-image", "small"];

    // the wide one is as tall as a fraction that doesn't fit, but its width makes up for it
    for source in [
        "$$x$$\n",
        "$$\\dfrac{a}{b} + c + d + e + f + g + h + i + j + k + l + m$$\n",
    ] {
        let shown = render_md(source, &args);
        assert!(shown.contains("\x1b_G"), "{source}");
    }

    for source in [
        "$$\\dfrac{a}{b}$$\n",
        "$$\\begin{pmatrix} 1 \\\\ 2 \\\\ 3 \\end{pmatrix}$$\n",
        "```mermaid\ngraph TD\n  Start --> End\n```\n",
    ] {
        let shown = render_md(source, &args);
        assert!(!shown.contains("\x1b_G"), "{source}");
    }
}

#[test]
fn inline_math_renders_as_image_if_it_fits_a_row() {
    for mode in ["small", "all"] {
        let args = ["--kitty", "--md-image", mode];

        let short = render_md("a $x^2$ b\n", &args);
        assert!(short.contains("\x1b_G"), "{mode}");

        let tall = render_md("a $\\dfrac{a}{b}$ b\n", &args);
        assert!(!tall.contains("\x1b_G"), "{mode}");
    }
}

#[test]
fn html_aligns_inline_math_to_the_baseline() {
    let html = render_md("a $\\frac{1}{2}$ b\n", &["--output", "html"]);
    assert!(html.contains("style=\"vertical-align: -"));

    let block = render_md("$$x$$\n", &["--output", "html"]);
    assert!(!block.contains("style=\"vertical-align: -"));
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

#[test]
fn compressed_file_is_read_by_the_extension_under_it() {
    for (suffix, source, expected) in [
        (".md.gz", "# Title\n", "# Title"),
        (".csv.gz", "name,age\nalice,30\n", "| name | age |"),
    ] {
        let mut file = Builder::new().suffix(suffix).tempfile().unwrap();
        file.write_all(&gzip(source.as_bytes())).unwrap();
        let shown = stdout_of(headless_mcat().args(["-o", "md"]).arg(file.path()));
        assert!(
            shown.starts_with(expected) && !shown.contains("```"),
            "{suffix}: {shown}"
        );
    }
}

#[test]
fn bad_inputs_are_reported_and_the_rest_still_shown() {
    let dir = tempfile::tempdir().unwrap();
    let good = dir.path().join("good.md");
    let bad = dir.path().join("bad.docx");
    std::fs::write(&good, "# Title\n").unwrap();
    std::fs::write(&bad, "not a zip").unwrap();
    let missing = dir.path().join("missing.md");

    for args in [&[][..], &["-o", "md"][..]] {
        headless_mcat()
            .args(args)
            .args([dir.path(), &missing, &good])
            .assert()
            .code(1)
            .stdout(predicate::str::contains("Title"))
            .stderr(predicate::str::contains("Is a directory"))
            .stderr(predicate::str::contains("missing.md': "));
    }

    headless_mcat()
        .args(["-o", "md"])
        .args([&bad, &good])
        .assert()
        .code(1)
        .stdout(predicate::str::contains("Title"))
        .stderr(predicate::str::contains("bad.docx': "));

    headless_mcat()
        .args(["-o", "md"])
        .arg(&bad)
        .assert()
        .code(1)
        .stderr(predicate::str::contains("bad.docx': "));
}
