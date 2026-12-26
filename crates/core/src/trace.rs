use std::{
    collections::HashMap,
    convert::Infallible,
    io::IsTerminal,
    time::{Duration, Instant},
};

use tracing::{Level, Span, span::EnteredSpan};
use tracing_forest::{
    ForestLayer, Printer,
    printer::Formatter,
    tree::{Field, Tree},
};
use tracing_subscriber::{EnvFilter, layer::SubscriberExt, util::SubscriberInitExt};

// where the durations line up
const TIME_COLUMN: usize = 92;

pub fn init() {
    let formatter = TreeFormatter {
        color: std::io::stderr().is_terminal(),
    };
    let printer = Printer::new().formatter(formatter).writer(std::io::stderr);

    tracing_subscriber::registry()
        .with(ForestLayer::from(printer))
        .with(EnvFilter::new("mcat=debug"))
        .init();
}

macro_rules! section {
    ($name:literal) => {
        $crate::trace::enter_timed(tracing::info_span!($name, took_us = tracing::field::Empty))
    };
}
pub(crate) use section;

pub fn enter_timed(span: Span) -> (EnteredSpan, SectionTimer) {
    let timer = SectionTimer {
        span: span.clone(),
        start: Instant::now(),
    };
    (span.entered(), timer)
}

pub struct SectionTimer {
    span: Span,
    start: Instant,
}

impl Drop for SectionTimer {
    fn drop(&mut self) {
        let took_us = self.start.elapsed().as_micros() as u64;
        self.span.record("took_us", took_us);
    }
}

struct TreeFormatter {
    color: bool,
}

impl Formatter for TreeFormatter {
    type Error = Infallible;

    fn fmt(&self, tree: &Tree) -> Result<String, Infallible> {
        let mut out = String::new();
        self.node(
            &mut out,
            tree,
            "",
            "",
            &column_widths(std::slice::from_ref(tree)),
        );
        Ok(out)
    }
}

impl TreeFormatter {
    fn paint(&self, code: &str, text: &str) -> String {
        match self.color {
            true => format!("\x1b[{code}m{text}\x1b[0m"),
            false => text.to_owned(),
        }
    }

    // `branch` is the tree drawing before this line, e.g. "│  └─ "
    // `trunk` is what the children's drawing starts with, e.g. "│     "
    fn node(
        &self,
        out: &mut String,
        tree: &Tree,
        branch: &str,
        trunk: &str,
        widths: &HashMap<&str, usize>,
    ) {
        let (level, name, fields) = match tree {
            Tree::Event(e) => (e.level(), e.message().unwrap_or_default(), e.fields()),
            Tree::Span(s) => (s.level(), s.name(), s.fields()),
        };
        let level = match level {
            Level::ERROR => Some(("1;31", "error ")),
            Level::WARN => Some(("1;33", "warn ")),
            _ => None,
        };

        let mut line = self.paint("2", branch);
        let mut len = branch.chars().count();
        if let Some((code, text)) = level {
            line.push_str(&self.paint(code, text));
            len += text.len();
        }

        let code = match tree {
            Tree::Span(_) => "1;36",
            Tree::Event(_) => "0",
        };
        line.push_str(&self.paint(code, name));
        len += name.chars().count();

        // a section carries its own time, other spans are timed by the tree
        let mut took = None;
        for field in fields {
            if field.key() == "took_us" {
                took = field.value().parse().ok().map(Duration::from_micros);
                continue;
            }
            let width = widths.get(field.key()).copied().unwrap_or(0);
            let value = format!("{:<width$}", field.value());
            line.push_str("  ");
            line.push_str(&self.paint("2", field.key()));
            line.push(' ');
            line.push_str(&self.paint("32", &value));
            len += 3 + field.key().len() + value.chars().count();
        }

        if let Tree::Span(span) = tree {
            took.get_or_insert(span.total_duration());
        }
        if let Some(took) = took {
            let dots = ".".repeat(TIME_COLUMN.saturating_sub(len).max(2));
            let time = match took.as_secs_f64() {
                secs if secs >= 1.0 => format!("{secs:>7.2}s "),
                secs => format!("{:>7.1}ms", secs * 1000.0),
            };
            line.push_str(&format!(
                " {} {}",
                self.paint("2", &dots),
                self.paint("33", &time)
            ));
        }
        out.push_str(&line);
        out.push('\n');

        let Tree::Span(span) = tree else { return };
        let columns = column_widths(span.nodes());
        for (i, child) in span.nodes().iter().enumerate() {
            let (branch, next) = match i + 1 == span.nodes().len() {
                true => ("└─ ", "   "),
                false => ("├─ ", "│  "),
            };
            self.node(
                out,
                child,
                &format!("{trunk}{branch}"),
                &format!("{trunk}{next}"),
                &columns,
            );
        }
    }
}

// the widest field values among siblings, so their columns line up
fn column_widths(nodes: &[Tree]) -> HashMap<&str, usize> {
    let mut widths = HashMap::new();
    for node in nodes {
        let fields: &[Field] = match node {
            Tree::Event(e) => e.fields(),
            Tree::Span(s) => s.fields(),
        };
        for field in fields {
            let width = widths.entry(field.key()).or_insert(0);
            // one very long value shouldn't push everything else away
            *width = field.value().chars().count().min(64).max(*width);
        }
    }
    widths
}
