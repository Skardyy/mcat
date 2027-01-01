## Src - V0.8.0

- fix(markdownify): accept csv rows of different widths (#136, @basil-k-aji-dev)
- fix(markdownify): keep the headings of docx files from a localized Word (#134, @Claniel)
- fix(markdownify): show elapsed hours in Excel duration cells (#141, @bishoe01)
- fix(markdownify): leave tracked changes and comments out of odt text (#140, @socaseinpoint)
- fix(markdownify): keep the text of a link inside an odt table cell (#135, @basil-k-aji-dev)
- fix(markdownify): skip macos metadata files in tar archives (#137, @basil-k-aji-dev)
- feat(interactive_viewer): added `c` command to copy the path of the file being viewed
- feat(interactive_viewer): now hides the cursor during the interactive_viewer
- feat(rasteroid): improve the resizing speed of images, also convert 32bit images to 8 bit ones so it can be displayed/converted
- chore(cdp)!: bump the fetched chromium revision
- fix(mcat): stop deadlock when 2 mcats trying to screenshot html at the same time using headless chrome
- fix(markdown_viewer): handle relative path images inside merged markdown better
- perf(markdownify): push images directly into the buffer, saving a needless copy
- perf(mcat): fixing a double copy/convert to markdown on a file that is already markdown
- perf: pick base64 simd engine for platform that support
- perf(markdown_viewer): stash base64 before parsing the markdown, saves alot of time for markdown with embedded images
- perf(html_preprocessor): replace base64 to dummy before processing the html, embedded images add alot of time here
- feat: added new emby theme (#139, im-n1)
- perf(markdown_viewer): split `#` before matching the image for size suffix, base64 image is heavy to regex
- perf(interactive_viewer): load images lazily for less memory and a faster grid
- feat(interactive_viewer): added a new `o` keymap, giving an lsix like viewer (#98)
- feat(interactive_viewer): make the prompt cleaner, showing the file name and having help as a popup
- fix(markdownify): keep the paragraphs of a table cell apart (#133, @Claniel)
- feat(mcat): handle errors like bat/cat, printing them and continuing the rest of the files
- chore(mcat)!: removing the interactive picker
- fix(markdownify): read bold, italic, strike and underline of docx runs correctly (#132, @imeerkhurram)
- fix(markdown_viewer): draw separators between table rows (#130, @mhduiy)
- fix(core): change the default pager to `less -r -+F` (#131)

## V0.7.0

- chore!: removed `--style-html` / `MCAT_STYLE_HTML`, html output is now always styled
- feat(core): render latex math natively, no tectonic or pdflatex needed for formulas
- feat(core): show latex math files as an image by default
- feat(markdown_viewer): add latex math support, both block and inline
- feat(markdown_viewer): render math in html output too
- feat(markdown_viewer): in 1 row mode, keep math and mermaid blocks as source when they'd be unreadable
- feat(lsix): add latex math support
- fix(core): svg with transparency got more dim then it should
- fix(core): compiling latex from stdin failed with pdflatex
- fix(markdown_viewer): mermaid blocks stay as code when images are off
- feat(markdown_viewer): inherit the syntax ext for files without ext/txt (#122)
- perf(markdown_viewer): return the image_preprocessor early if urls is empty
- feat(core): init font db for svg_to_image only once and only if the svg contains text
- feat(markdown_viewer): improve the escaping of html and & in code/block
- fix(markdownify): escape pipes and line breaks in table cells (#121, @jayhemnani9910)
- fix(markdownify): keep line breaks and tabs in docx and pptx (#120, @jayhemnani9910)
- fix(markdownify): keep backticks in a file inside its code block (#123, @Rajvira10)
- fix(markdownify): keep merged table cells in their columns (#127, @jayhemnani9910)
- fix(markdownify): strip xz/gz ext when decompressing, #126
- fix(markdownify): improve the csv delimiter sniffer, #125

## V0.6.9

- fix(markdownify): print xlsx dates as dates, (#118, @jayhemnani9910)
- fix(markdownify): read docx text only from w:t, (#117, @jayhemnani9910)
- fix(rasteroid): stop mcat from leaking terminal control sequences when probe timeout, (#119, #114)

## V0.6.8

- improved image/video encoder logic, now splitted kitty features to do different things according to the depth of support to the kitty protocol rather then just supported binary
- improved tmux support
- imporved the image encoder selection to prefer iterm or sixel over kitty when in tmux and the terminal doesn't support kitty unicode placeholder ext, works better
- added kitty animation support for when the terminal supports kitty but not the animation ext
- added kitty animation support for macos and bsd too, previously was just locked to linux, still only works on kitty terminal
- fixed an issue where video from url/stdin won't be looped
- fixed kitty animation failing on wrong shm name
- fixed an issue where images in markdown won't appear in tmux

## V0.6.7

- Fix the terminal capability probe hanging on macOS or stopping when run as a background job (#109, @bevanjkay)

## V0.6.6

- fixed an regression on kitty animation
- added support for animated avif files in the video route
- added fallback to multi stream container, choosing a stream with more then 1 fps
- added more syntax highlighting support for the interactive mode `-I`
- added OSC query for sixel and kitty graphics support
- added OSC query for the terminal bg, now with auto theme - choosing the best theme according to the terminal bg
- added `OSC 9;4` support for kitty too (terminal progress bar)

## V0.6.5

- added optional avif support, feature `avif`
- added mappings for more exotic file ext (e.g. ots, mdc, ott, dotx, potx, ott..)
- added `-e` flag, gives file ext hint for stdin, helps for when the stdin is something mcat can't know alone, like csv
- imporved the interactive mode (`-I`), now supports zooming out (below 1)
- imporved the interactive mode (`-I`), now syncs using decset 2026, no longer blinks
- imporved the interactive mode (`-I`), now spamming won't buffer input, but will work as if it does all at once, fixing phantom actions continuing after release
- improved the sixel encoder, now faster and should produce better looking images/videos
- improved tmux support for kitty image protocol
- improved iterm and sixel frame encoders, added a scheduler for varying sleep times and frame drop, also no longer saving the results in ram for loop, the video will just redemux and mcat will re render
- improved support for iterm+sixel image protocol for both normal and tmux, video is now rendered inline and doesn't clear the screen, and in tmux the cursor goes after the video
- fixed potential memory leak, if you rendered a kitty animation on a terminal that doesn't support kitty at all (through `--kitty`) flag, the first image would not be cleaned and would sit in /dev/shm (only linux and if the terminal is the tty)
- fixed an issue in the interactive mode (`-I`) where ascii images would've overflowed over the prompt

## V0.6.4

- fixed an regression that made `--no-center` flag ignored sometimes
- fixed an issue where images in markdown toc would be just white
- improved syntect theme detection
- added `--map-syntax` flag for the markdown viewer, helps hint mcat what syntax highlight it should use for files mcat would normally not highlight

## V0.6.3

- added ENV config for more flags
- added fallback for `spx` and `sc`, this will help people with complex setup, like wsl / ci
- fixed a regression on the `-c` flag not working as expected

## V0.6.2

- now when stdout isn't tty, and no output format was asked, mcat will act like a normal cat command, #86
- improved the detection for `mermaid` files, now supports `mmd` ext, and if the content isn't mermaid its treated as mathpix (md)
- added experimental flag `--md_kitty_headers` for rendering headers using kitty text sizing protocol, doesn't work well with pagers.
- added math dollars support for the markdown_viewer, just highlights
- added callout blocks support for the markdown_viewer
- added better support for qmd files, now treated as markdown
- added `--toc` flag, for adding a simple table of content in the markdown_viewer
- fixed an issue in the markdown_viewer where ordered lists weren't auto numbered, now follows CommonMark spec
- fixed an issue in the interactive_viewer where viewport panning underflowed when the container was larger than the image (#83 @Raina-Hardik)
- fixed mermaid rendering in `md_to_html` and quarto style fenced code blocks (e.g. ` ```{r} `) not being highlighted (#81, #83 #84 @Raina-Hardik)

## V0.6.1

- improved the markdown_viewer wrapping logic
- fixed markdown_viewer not appending "\n"

## V0.6.0

- added `mermaid` support to the `ls` command
- added `--timeout` flag, timeout for fetching images from urls, the timeout applies to on connection and per packet, the default is 5s
- added `rpm` and `deb` packaging for the release!
- improved the markdown_viewer, now also renders html tables, span with colors and `<u>` `<ins>` `<mark>` `<kbd>` `<ul>` `<ol>` `<li>` `<sup>` tags
- improved the markdown_viewer, now html is parsed in a more correct way, fixing excessive new lines
- improved the markdown_viewer, now supports description lists, shortcodes (e.g. `:thumbsup:`), and superscript
- improved the markdown_viewer, now nested inline formatting (e.g. bold containing highlight) preserves outer styling
- improved the markdown_viewer, images inside tables now have better logic for their sizing, fixing some images getting wrapped
- improved the markdown_viewer, should be faster for some markdowns with images
- improved the `ls` speed, now no longer auto decompressing
- improved the scraping logic, now does it based on width and height (not content-size) and now also doesn't download candidates (should make it way faster)
- fixed an issue in the markdown_viewer, that certain images would get splitted
- fixed an issue in the markdown_viewer, where images with links would be slightly misaligned on the first row on some terminals
- fixed an issue in the markdown_viewer, where images with width/height containing px, wouldn't be respected

## V0.5.6

- improved the html to image, now upto 3x faster on retries of the same/similar html
- improved markdownify to be more relaxed, instead of failing it will give fallbacks more often.
- fixed an regression where text from stdin will not be considered markdown.
- added `mermaid` support

## V0.5.5

- added support for `JpegXL`
- improved the image_preprocessor at the markdown_viewer, now 10% faster at rendering multiple images
- improved queries from url, now detects types using the ext of the url too if exists (now also when the mime type is app)
- fixed an issue that if an image with the same url will appear multiple times in the markdown_viewer, it will be rendered only once
- fixed an issue where images with sizes (html) in the markdown_viewer will sometimes not be respected for their sizes, sizes currently only support % and px
- fixed an issue where using `-o image` the image would be resized, losing image quality.
- fixed an issue in markdownify where some chars such as ">" won't be rendered into the markdown. effected both docx, opendoc and pptx.
- fixed an issue where files to image, would just be an image of the file text instead of html rendered

## V0.5.4

- added pdf to the ls command, now pdf are printed as image rather then a stub svg
- added ghostty loading bar for ghostty users, replaces the previous loading bar for when fetching images from urls
- added logic to wrap table cells in the markdown_viewer, #63, (@sideshowbarker)
- improved queries from url, now detects types using the ext of the url too if exists
- improved the file tree rendering for when there is multiple files
- fixed an issue where files wouldn't carry over information in the pipeline, e.g. an pdf file would be converted to image, and the original path will be lost and not displayed
- fixed an issue that made the ls command ignore files in .gitignore
- fixed an issue in the markdown_viewer where color won't carry over in wrapped lines after a certain format
- fixed an issue in the markdown_viewer where thematic break would get wrapped in very small screens
- fixed an issue in the markdown_viewer where wrapping of lists inside other blocky elements like alert will be flawed, #72
- fixed an issue in the markdown_viewer where html elements inside "`" and "```" would be consumed as html, #70
- fixed an regression that would make converting an html file to image fail

## V0.5.2

- improved odt,odp to md in markdownify
- improved docx to md in markdownify
- improved pptx to md in markdownify
- fixed regression in markdownify, where zip based formats would be parsed as zip instead of docx for exmp, #71

## V0.5.1

- added `--padding` flag for the markdown viewer, applies horizontal padding
- added two-face for more file type support for syntax highlighting in the markdown viewer
- added pure Rust PDF rendering via hayro, no external tools required, #64
- added images inside archives are now embedded as data URIs for markdown rendering (`--force-embed-images` to force it)
- added `-v` flag for debug logging
- added **interactive viewer** vertical centering for images
- added `scalex` and `scaley` options, for the `--opts` flag
- added musl build to the CI, #57
- added support for viewing tar and zip archives with gz and xz compression.
- added tree view for the **markdown viewer** when viewing multiple files
- improved error messages from the image encoder
- improved argument parsing
- improved **markdownify** now detects file formats via magic bytes, no longer relies solely on file extension, #55
- improved text decoding no longer assumes UTF-8, #59
- improved the HTML to image, its now is slightly faster, and produces better images for small content
- improved the **markdown viewer** rendering, result should feel better formatted. fixes #56, #51
- improved the **markdown_viewer** wrapping logic, fixes #53
- improved the **html_preprocessor** for the **markdown_viewer**, now produces well formatted markdown. fixes #51
- fixed lsix text placement, text was slightly misaligned after a couple of images
- fixed an issue where color would persist after a simple code block in the **markdown viewer**
- fixed th break in markdown not wrapping correctly in the **markdown_viewer**
- fixed an issue in the **html_preprocessor** that caused some tags to not be escaped correctly

## V0.4.6

- **markdown viewer** now renders YAML headers in a box, but now disabled by default - to show the header you supply the `--header` flag
- now `.url` files are also supported for image preview
- now `.exe` files are also supported for image preview
- now `.lnk` files are also supported for image preview
- the `ls` command now supports hyprlinks when supplied with the `--hyprlink` flag, or when the `MCAT_HYPRLINK` env var is set to either true or 1
- `ls` command now supports different sorting methods via the `--sort` flag, also with the `--reverse` flag

## V0.4.5

- **markdown viewer** now supports `<figure>` and `<figcaption>` HTML elements
- added macOS x86_64 build to the release
- fixed an issue in the `ls` command where unicode characters that are more then a single byte could cause a panick

## V0.4.4

- **interactive viewer** now supports albums - passing multiple images with `-o interactive` can now be viewed as an album (n/p to move between images)
- **interactive viewer** now automatically treats pdf/latex/typst as albums so you can view multiple pages.
- **markdown viewer** now handles multi line links better (link images too)
- **markdown viewer** now creates clickable links
- fixed an issue that stopped pdf files from being used with `-o interactive`
- fixed an issue that stopped certain files from being used with `-o image`

## V0.4.2

- now latex/typst files can also be converted into images / inline images
- **markdown viewer** now handles local images too! (#24) by @Alb-O
- **markdown viewer** now also handles footnotes

## V0.4.1

- fixed a cleanup issue that causes the **markdown viewer** to take longer when images are included.

## V0.4.0

- **markdown viewer** now parses some HTML!, including `align=center` attributes on some elements
- **markdown viewer** now includes Images! - can be modified using `--md-image all/small/none/auto` the default is "auto"
- **markdown viewer** improved - better formatting for some elements and now indents content under headers.
- fixed an issue in the **markdown viewer** when certain styles would reset others

## V0.3.8

- added autumn and spring themes
- improved the **markdown viewer** (prettier, comments HTML, better line wrapping in code blocks)
- HTML will now be treated as markdown when no output is specified -- allows for syntax highlighted code blocks instead of just printing it back.
- now removes the background color when converting HTML to image

## V0.3.6

- added ayu, ayu_mirage, synthwave, material, rose_pine, kanagawa, vscode, everforest and github themes!
- **markdown viewer** now uses the theme colors and not terminal colors
- improved the **markdown viewer** - less clutter
- improved the pdf to **markdown parser** -- now maintain layout and draws lines, in the cost of being more text then markdown.
- screenshots of HTML/documents no longer says the filename / arg is too long

## V0.3.4

- now allows selection from the interactive selector along with other inputs
- now converts PDF to images using pdftoppm/pdftocairo (if not installed fallback to markdown parsing)
- optimized build time
- fixed double linebreaks problem in the markdown viewer
- fixed codeblocks inside indented blocks being wider then the screen (markdown viewer).
- fixed an inconsistent box drawing character in codeblock (markdown viewer)
- fixed weird spacing when turning HTML to image in linux

## V0.3.3

- changed the colors in the interactive selector
- added line wrapping for the markdown viewer -- doesn't skip lines in less now

## V0.3.2

- fixed a bug where the names of files in the ls command won't show in windows
- made the interactive selector prettier -- now with icons, colors and more ANSI formatting
- added `--paging, -p, -P` flags to disable / enable paging forcefully
- added `--pager` flag and MCAT_PAGER env, to modify the pager used
- added `--color -c -C` flags to enable / disable ANSI formatting forcefully

## V0.3.1

- fixed an issue that tmux passthrough won't be enabled on the ls command
- made the interactive image viewer blink less ~ to none -- making it easier to the eye
- added a `--no-linenumber` flag to remove line numbers from the markdown viewer
- raw text from stdin now defaults to markdown instead of txt in the markdown viewer
- improved rendering of images in tmux by moving the cursor after the image
- now allows configuring things through env variables
- improved GP support auto detetion -- especially in tmux
- the ls command now combines images by row to fix bugs from quick image printing
- added `--ls-opts` flag, allowing users to configure the ls command
- the `--report` flag now shows more info
- fixed an issue where the interactive selector had special visible in windows
- ascii video play now doesn't blink

## V0.3.0

#### New Features:

- added -a --hidden flag for showing hidden files, along with making hidden files off by default.
- --pretty -p flag removed in favor of auto detecting if stdout is tty
- the pretty print of markdown is significantly improved
- now attempts to send text to a pager when the output is bigger then the screen and stdout is tty
- added catppuccin, nord, monokai, dracula, gruvbox, one_dark, solarized, tokyo_night themes!
- added `--generate` flag for generating shell completions for zsh/bash/fish/powershell
- kitty animation frames are stored in shm objects (writes the animation way faster, and less cpu power)
- added tmux support
- added kitty inline support; allows for having kitty images/animations be scrollable in apps like vim,tmux.
- added `-o interactive` mode to zoom & pan images for more detail

#### Fixes:

- fixed an issue where the zoom / pan aspect ratio would stay the same, making it difficult to see in some cases.
- fixed an issue in the ls command that would make the first item in a row up by 1 cell
- improved Iterm's graphic protocol support-detection
- fixed an issue that restricted rendering HTML into image directly
- fixed an issue where the process will quit when detecting symlink loop instead of just continuing

## V0.2.8

- adding an ls command
- adding parallelism for heavy operations

## V0.2.7

- bumping zip version because it was yanked

## V0.2.6

- adding ascii encoder for images and videos!
- sixel terminals can now use the ascii encoder to view videos too!
- fixed a bug in markdownify pdf parser where certain text would appear twice 1 after the other
- added the --report flag to query info
- added loading bars for long operations
- added --silent flag to remove the loading bars

## V0.2.5

- now expands ~
- naming files better when concatenating
- adding more filters to the recursive walk of dirs

## V0.2.4

- more fixes to the PDF parser, along with attempts to context headers
- improving the -p --pretty flag

## V0.2.3

- fixing issues with the PDF parser, along with improving it.

## V0.2.1

- fixed an issue in the interactive dir selector, where branches with the same name will be confused
- fixed an issue with the sixel encoder failing if the image isn't a png in some cases

## V0.2.0

- improved the PDF parser.
- now accepts from stdin (introspects the file type on its own.)
- handles URLs way better now, with more support for mime types. (including documents like PDF, ZIP, et..)

## V0.1.52

- auto download is now an option through the flags --fetch-chormium, --fetch--ffmpeg. and also adding --fetch-clean to remove after them.
- added a --output pretty and -p for printing markdown as pretty text in the terminal

## V0.1.51

- fixed issue with zombie process of chromium
- removed the --raw flag (chromium sandbox should suffice)

## V0.1.5

- now says when a path doesn't exists instead of saying Failed Reading
- adding zoom, x, y in the inline-options (--inline-options "")

## V0.1.4

now closing kitty animations when interrupted mid way

## V0.1.3

removes feature that requires native-tls (for cross compile)

## V0.1.2

#### new features

- concatenate images (vertical or horizontal)
- concatenate videos (time based, must be same format)
- scale image while maintaining center via --inline-options "scale=<f32>"

#### improved

- text based concatenate

## V0.1.1

now accepts multi input:
mcat file.docx file.pptx file.odt ..

## V0.1.0

First Release
