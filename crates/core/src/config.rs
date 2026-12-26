use std::{io::stderr, time::Duration};

use clap::{
    Parser, ValueEnum,
    builder::{
        Styles,
        styling::{AnsiColor, Effects},
    },
};
use clap_complete::Shell;
use crossterm::tty::IsTty;
use rasteroid::{
    RasterEncoder,
    term_misc::{self, EnvIdentifiers, Wininfo},
};
use tracing::debug;

use crate::{prompter::MultiBar, scrapy, themes::CustomTheme};

#[derive(Parser)]
#[command(
    name = "mcat",
    version,
    author,
    about = "Terminal image, video, and Markdown viewer",
    color = clap::ColorChoice::Always,
    styles = get_styles(),
)]
#[derive(Clone, Default)]
pub struct McatConfig {
    /// Input source (file/dir/url/ls)
    #[arg(num_args = 1.., required_unless_present_any = ["report", "generate", "fetch_chromium", "fetch_ffmpeg", "fetch_clean", "stdin_piped"])]
    pub input: Vec<String>,

    #[arg(long, hide = true, env = "MCAT_STDIN_PIPED")]
    stdin_piped: bool,

    #[arg(long, hide = true)]
    pub testing: bool,

    // ## Core Options ##
    /// Color theme
    #[arg(
        long,
        short = 't',
        help_heading = "Core Options",
        env = "MCAT_THEME",
        default_value_t
    )]
    pub theme: Theme,

    /// Output format
    #[arg(
        long,
        short = 'o',
        value_name = "format",
        help_heading = "Core Options",
        default_value_if("inline", "true", "inline"),
        default_value_if("interactive", "true", "interactive"),
        default_value_if("output_md", "true", "md")
    )]
    pub output: Option<OutputFormat>,

    /// Shortcut for --output inline
    #[arg(short = 'i', help_heading = "Core Options")]
    inline: bool,

    /// Shortcut for --output interactive
    #[arg(short = 'I', help_heading = "Core Options")]
    interactive: bool,

    /// Shortcut for --output md
    #[arg(short = 'm', help_heading = "Core Options")]
    output_md: bool,

    /// Show capabilities and terminal info
    #[arg(long, help_heading = "Core Options")]
    pub report: bool,

    /// Don't query the terminal for its capabilities (graphics protocol, background color)
    #[arg(long, help_heading = "Core Options", env = "MCAT_NO_PROBE")]
    pub no_probe: bool,

    /// Extension hint for stdin input (e.g. csv, json, md)
    #[arg(
        short = 'e',
        long = "ext",
        value_name = "ext",
        help_heading = "Core Options"
    )]
    pub stdin_ext: Option<String>,

    /// Remove loading bars
    #[arg(long, help_heading = "Core Options", env = "MCAT_SILENT")]
    pub silent: bool,

    /// Pixel bounding box for image rendering, auto-detected by default
    /// (e.g. 1920x1080, 1920xauto, autox1080)
    #[arg(
        long,
        value_name = "WxH",
        help_heading = "Core Options",
        env = "MCAT_SPX",
        default_value = "autoxauto"
    )]
    pub spx: String,

    /// Bounding box in columns x rows, auto-detected by default, affects both
    /// image sizing and markdown rendering
    /// (e.g. 100x20, 100xauto, autox20)
    #[arg(
        long,
        value_name = "WxH",
        help_heading = "Core Options",
        env = "MCAT_SC",
        default_value = "autoxauto"
    )]
    pub sc: String,

    /// Scale multiplier applied over both spx and sc width
    #[arg(
        long,
        value_name = "float",
        help_heading = "Core Options",
        env = "MCAT_SCALEX",
        default_value_t = 1.0
    )]
    pub scalex: f32,

    /// Scale multiplier applied over both spx and sc height
    #[arg(
        long,
        value_name = "float",
        help_heading = "Core Options",
        env = "MCAT_SCALEY",
        default_value_t = 1.0
    )]
    pub scaley: f32,

    // ## Markdown Viewing ##
    /// Enable Table of content for markdown
    #[arg(long, help_heading = "Markdown Viewing", env = "MCAT_TOC")]
    pub toc: bool,

    /// Enable Experimental support for kitty text-sizing protocol
    #[arg(long, help_heading = "Markdown Viewing", env = "MCAT_MD_KITTY_HEADERS")]
    pub md_kitty_headers: bool,

    /// Disable line numbers in code blocks
    #[arg(long, help_heading = "Markdown Viewing", env = "MCAT_NO_LINENUMBERS")]
    pub no_linenumbers: bool,

    /// What images to render in the markdown
    #[arg(long = "md-image", value_name = "mode", help_heading = "Markdown Viewing",
        default_value_t = MdImageMode::Auto,
        default_value_if("fast", "true", "none"),
        env = "MCAT_MD_IMAGE")]
    pub md_image: MdImageMode,

    /// Map file extensions to syntaxes (e.g. --map-syntax recipe:yaml,plist:xml)
    #[arg(
        long = "map-syntax",
        value_name = "ext:syntax,...",
        help_heading = "Markdown Viewing",
        env = "MCAT_MAP_SYNTAX",
        value_delimiter = ',',
        value_parser = parse_syntax_map
    )]
    pub syntax_map: Vec<(String, String)>,

    /// Shortcut for --md-image none
    #[arg(short = 'f', help_heading = "Markdown Viewing")]
    fast: bool,

    /// timeout for fetching images from urls, the timeout applies on connection and per packet.
    #[arg(
        long,
        help_heading = "Markdown Viewing",
        default_value_t = 5,
        env = "MCAT_TIMEOUT"
    )]
    timeout: u16,

    /// Embed images as base64 in markdown. Images inside archives lack file paths and are
    /// normally dropped. This embeds them as data URIs for a complete output, useful when
    /// saving markdown for an external renderer. Enabled automatically when rendering images.
    #[arg(
        long,
        help_heading = "Markdown Viewing",
        env = "MCAT_FORCE_EMBED_IMAGES"
    )]
    pub force_embed_images: bool,

    /// Shows YAML headers too
    #[arg(long, help_heading = "Markdown Viewing", env = "MCAT_HEADER")]
    pub header: bool,

    /// Horizontal padding
    #[arg(
        long,
        help_heading = "Markdown Viewing",
        env = "MCAT_PADDING",
        default_value_t = 0
    )]
    pub padding: u16,

    #[arg(long = "color", help_heading = "Markdown Viewing",
        hide = true,
        env = "MCAT_COLOR",
        default_value_t = ColorMode::Auto,
        default_value_if("color_always", "true", "always"),
        default_value_if("color_never", "true", "never"))]
    pub color: ColorMode,

    /// Force ANSI formatting on
    #[arg(short = 'c', help_heading = "Markdown Viewing")]
    color_always: bool,

    /// Force ANSI formatting off
    #[arg(short = 'C', help_heading = "Markdown Viewing")]
    color_never: bool,

    /// Modify the default pager
    #[arg(
        long,
        value_name = "command",
        help_heading = "Markdown Viewing",
        env = "MCAT_PAGER",
        default_value = "less -r -+F"
    )]
    pub pager: String,

    #[arg(long = "paging", help_heading = "Markdown Viewing",
        hide = true,
        env = "MCAT_PAGING",
        default_value_t = PagingMode::Auto,
        default_value_if("paging_always", "true", "always"),
        default_value_if("paging_never", "true", "never"))]
    pub paging: PagingMode,

    /// Force paging on
    #[arg(short = 'p', help_heading = "Markdown Viewing")]
    paging_always: bool,

    /// Force paging off
    #[arg(short = 'P', help_heading = "Markdown Viewing")]
    paging_never: bool,

    // ## Image/Video Viewing ##
    /// Use Kitty image protocol
    #[arg(long, help_heading = "Image/Video Viewing")]
    kitty: bool,

    /// Use iTerm2 image protocol
    #[arg(long, help_heading = "Image/Video Viewing")]
    iterm: bool,

    /// Use Sixel image protocol
    #[arg(long, help_heading = "Image/Video Viewing")]
    sixel: bool,

    /// Use ASCII art output
    #[arg(long, help_heading = "Image/Video Viewing")]
    ascii: bool,

    /// Disable centering the image in the terminal
    #[arg(long, help_heading = "Image/Video Viewing", env = "MCAT_NO_CENTER")]
    pub no_center: bool,

    /// Image render width (e.g. 80% of terminal, 40c columns, 1920px pixels)
    #[arg(
        long,
        value_name = "size",
        help_heading = "Image/Video Viewing",
        env = "MCAT_IMG_WIDTH",
        default_value = "80%"
    )]
    pub img_width: String,

    /// Image render height (e.g. 80% of terminal, 40c rows, 1080px pixels)
    #[arg(
        long,
        value_name = "size",
        help_heading = "Image/Video Viewing",
        env = "MCAT_IMG_HEIGHT",
        default_value = "40%"
    )]
    pub img_height: String,

    // ## Directory Listing ##
    /// Include hidden files
    #[arg(
        long,
        short = 'a',
        help_heading = "Directory Listing",
        env = "MCAT_HIDDEN"
    )]
    pub hidden: bool,

    /// Add hyperlinks to file names
    #[arg(long, help_heading = "Directory Listing", env = "MCAT_HYPRLINK")]
    pub hyprlink: bool,

    /// Sort method
    #[arg(long, help_heading = "Directory Listing",
        env = "MCAT_SORT",
        default_value_t = SortMode::Name,
        default_value_if("sort_type", "true", "type"),
        default_value_if("sort_size", "true", "size"))]
    pub sort: SortMode,

    /// Shortcut for --sort type
    #[arg(short = 'X', help_heading = "Directory Listing")]
    sort_type: bool,

    /// Shortcut for --sort size
    #[arg(short = 'S', help_heading = "Directory Listing")]
    sort_size: bool,

    /// Reverse the order of items
    #[arg(
        long,
        short = 'r',
        help_heading = "Directory Listing",
        env = "MCAT_REVERSE"
    )]
    pub reverse: bool,

    /// Cell x padding (e.g. 3c columns, 10% of the terminal, 100px pixels)
    #[arg(
        long,
        value_name = "size",
        help_heading = "Directory Listing",
        env = "MCAT_LS_X_PADDING",
        default_value = "3c"
    )]
    pub ls_x_padding: String,

    /// Cell y padding (e.g. 2c rows, 10% of the terminal, 100px pixels)
    #[arg(
        long,
        value_name = "size",
        help_heading = "Directory Listing",
        env = "MCAT_LS_Y_PADDING",
        default_value = "2c"
    )]
    pub ls_y_padding: String,

    /// Minimum cell width (e.g. 2c columns, 10% of the terminal, 100px pixels)
    #[arg(
        long,
        value_name = "size",
        help_heading = "Directory Listing",
        env = "MCAT_LS_MIN_WIDTH",
        default_value = "2c"
    )]
    pub ls_min_width: String,

    /// Maximum cell width (e.g. 16c columns, 10% of the terminal, 100px pixels)
    #[arg(
        long,
        value_name = "size",
        help_heading = "Directory Listing",
        env = "MCAT_LS_MAX_WIDTH",
        default_value = "16c"
    )]
    pub ls_max_width: String,

    /// Cell height (e.g. 2c rows, 10% of the terminal, 100px pixels)
    #[arg(
        long,
        value_name = "size",
        help_heading = "Directory Listing",
        env = "MCAT_LS_HEIGHT",
        default_value = "2c"
    )]
    pub ls_height: String,

    /// Maximum items per row
    #[arg(
        long,
        value_name = "count",
        help_heading = "Directory Listing",
        env = "MCAT_LS_ITEMS_PER_ROW",
        default_value_t = 20
    )]
    pub ls_items_per_row: usize,

    // ## Interactive Viewer ##
    /// Thumbnails per page in the viewer's grid, as columns x rows
    #[arg(
        long,
        value_name = "COLSxROWS",
        help_heading = "Interactive Viewer",
        env = "MCAT_GRID",
        default_value = "5x4",
        value_parser = parse_grid
    )]
    pub grid: (u16, u16),

    // ## System Operations ##
    /// Generate shell completions
    #[arg(long, value_name = "shell", help_heading = "System Operations")]
    pub generate: Option<Shell>,

    /// Download and prepare chromium
    #[arg(long, help_heading = "System Operations")]
    pub fetch_chromium: bool,

    /// Download and prepare ffmpeg
    #[arg(long, help_heading = "System Operations")]
    pub fetch_ffmpeg: bool,

    /// Clean up local binaries
    #[arg(long, help_heading = "System Operations")]
    pub fetch_clean: bool,

    /// Enable verbose debug logging
    #[arg(short = 'v', long, help_heading = "Core Options", env = "MCAT_VERBOSE")]
    pub verbose: bool,

    // ## Runtime ##
    #[arg(skip)]
    pub wininfo: Option<Wininfo>,

    #[arg(skip)]
    pub env_id: Option<EnvIdentifiers>,

    #[arg(skip)]
    pub encoder: Option<RasterEncoder>,

    #[arg(skip)]
    pub inline_images_in_md: bool,

    #[arg(skip)]
    pub bar: Option<MultiBar>,
}

impl McatConfig {
    pub fn finalize(&mut self) -> anyhow::Result<()> {
        // `--report` and `ls` run before catter and print terminal info, so they still need the probe
        let wants_terminal = self.renders()
            || self.report
            || self.input.first().is_some_and(|v| v.to_lowercase() == "ls");
        let env = term_misc::EnvIdentifiers::with_probe(wants_terminal && !self.no_probe);
        let spx = Some(self.spx.as_ref());
        let sc = Some(self.sc.as_ref());
        let wininfo = Wininfo::new(spx, sc, Some(self.scalex), Some(self.scaley), &env)?;
        let encoder = if self.kitty {
            rasteroid::kitty_encoder::is_kitty_capable(&env).unwrap_or(RasterEncoder::Kitty {
                animation_ext: false,
                unicode_placeholder_ext: false,
            })
        } else if self.iterm {
            RasterEncoder::Iterm
        } else if self.sixel {
            RasterEncoder::Sixel
        } else if self.ascii {
            RasterEncoder::Ascii
        } else {
            RasterEncoder::auto_detect(&env)
        };

        if self.theme == Theme::Auto {
            self.theme = CustomTheme::closest_to_bg(env.bg);
        }

        self.inline_images_in_md = self.force_embed_images
            || (self
                .output
                .as_ref()
                .is_none_or(|v| !matches!(v, OutputFormat::Html | OutputFormat::Md))
                && self.color != ColorMode::Never
                && self.md_image != MdImageMode::None
                && std::io::stdout().is_tty());

        debug!(
            ?encoder,
            ?self.output,
            ?self.theme,
            ?self.md_image,
            ?self.color,
            ?self.paging,
            sc_width = wininfo.sc_width,
            sc_height = wininfo.sc_height,
            spx_width = wininfo.spx_width,
            spx_height = wininfo.spx_height,
            is_tmux = wininfo.is_tmux,
            needs_inline = wininfo.needs_inline,
            "config"
        );
        if !self.silent && stderr().is_tty() {
            self.bar = if (env.term_contains("ghostty") || env.term_contains("kitty"))
                && !wininfo.is_tmux
            {
                Some(MultiBar::ghostty())
            } else {
                Some(MultiBar::indicatif())
            };
        }
        self.env_id = Some(env);
        self.wininfo = Some(wininfo);
        self.encoder = Some(encoder);

        scrapy::TIMEOUT
            .set(Duration::from_secs(self.timeout as u64))
            .ok();

        Ok(())
    }

    // whatever we can even render something for the user
    pub fn renders(&self) -> bool {
        std::io::stdout().is_tty() || self.output.is_some() || self.color == ColorMode::Always
    }
}

fn get_styles() -> Styles {
    Styles::styled()
        .header(AnsiColor::Green.on_default() | Effects::BOLD)
        .literal(AnsiColor::Blue.on_default())
        .placeholder(AnsiColor::Yellow.on_default())
        .usage(AnsiColor::Magenta.on_default())
}

#[derive(ValueEnum, Clone, Default, Debug, PartialEq, Eq)]
pub enum Theme {
    #[default]
    Auto,
    Catppuccin,
    Nord,
    Monokai,
    Dracula,
    Gruvbox,
    OneDark,
    Solarized,
    TokyoNight,
    MakuraiLight,
    MakuraiDark,
    Ayu,
    AyuMirage,
    Github,
    Synthwave,
    Material,
    RosePine,
    Kanagawa,
    Vscode,
    Everforest,
    Autumn,
    Spring,
    Emby,
}

impl Theme {
    pub fn to_custom(&self) -> CustomTheme {
        CustomTheme::from(self)
    }
}

impl std::fmt::Display for Theme {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.to_possible_value().unwrap().get_name().fmt(f)
    }
}

#[derive(ValueEnum, Clone, PartialEq, Debug)]
pub enum OutputFormat {
    Html,
    Md,
    Image,
    Inline,
    Interactive,
}

#[derive(ValueEnum, Clone, PartialEq, Default, Debug)]
pub enum ColorMode {
    Never,
    Always,
    #[default]
    Auto,
}

impl std::fmt::Display for ColorMode {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.to_possible_value().unwrap().get_name().fmt(f)
    }
}

#[derive(ValueEnum, Clone, PartialEq, Default, Debug)]
pub enum PagingMode {
    Never,
    Always,
    #[default]
    Auto,
}

impl std::fmt::Display for PagingMode {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.to_possible_value().unwrap().get_name().fmt(f)
    }
}

#[derive(ValueEnum, Clone, Default, PartialEq, Debug)]
pub enum MdImageMode {
    All,
    Small,
    None,
    #[default]
    Auto,
}

impl std::fmt::Display for MdImageMode {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.to_possible_value().unwrap().get_name().fmt(f)
    }
}

#[derive(ValueEnum, Clone, Default)]
pub enum ImageProtocol {
    #[default]
    Auto,
    Kitty,
    Iterm,
    Sixel,
    Ascii,
}

impl std::fmt::Display for ImageProtocol {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.to_possible_value().unwrap().get_name().fmt(f)
    }
}

#[derive(ValueEnum, Clone, Default, Debug)]
pub enum SortMode {
    #[default]
    Name,
    Size,
    Time,
    Type,
}

impl std::fmt::Display for SortMode {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        self.to_possible_value().unwrap().get_name().fmt(f)
    }
}

fn parse_grid(s: &str) -> Result<(u16, u16), String> {
    s.split_once('x')
        .and_then(|(cols, rows)| Some((cols.parse().ok()?, rows.parse().ok()?)))
        .filter(|&(cols, rows)| cols > 0 && rows > 0)
        .ok_or_else(|| format!("expected COLSxROWS like 5x4, got {s:?}"))
}

fn parse_syntax_map(s: &str) -> Result<(String, String), String> {
    let (ext, syn) = s
        .split_once(':')
        .ok_or_else(|| format!("expected ext:syntax, got {s:?}"))?;
    let ext = ext.trim().trim_start_matches('.').to_lowercase();
    let syn = syn.trim().to_owned();

    if ext.is_empty() || syn.is_empty() {
        return Err(format!("expected ext:syntax, got {s:?}"));
    }

    Ok((ext, syn))
}
