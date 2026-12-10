use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

/// Structural kind of a parsed markdown block for release notes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Heading1,
    Heading2,
    Heading3,
    Paragraph,
    Bullet,
    Ordered,
    TaskUnchecked,
    TaskChecked,
    Quote,
    Code,
    Rule,
}

/// A single rendered block produced from release-note markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub kind: BlockKind,
    /// Inline markdown subset (`**bold**`, `*italic*`, `~~strike~~`, `` `code` ``, `[text](url)`)
    /// safe to pass to `slint::StyledText::from_markdown`. Empty for `Code` and `Rule`.
    pub inline_markdown: String,
    /// Plain-text representation (used for `Code`, fallback text, and summary bullets).
    pub plain: String,
    /// Ordered list marker such as `"1."`, or empty for other kinds.
    pub marker: String,
    /// Zero-based list nesting depth, clamped to keep narrow layouts readable.
    pub indent: u32,
    /// Whether extra vertical breathing room should precede this block.
    pub spaced: bool,
}

#[derive(Debug, Clone, Copy)]
enum ListKind {
    Unordered,
    Ordered(u64),
}

#[derive(Debug, Clone, Default)]
struct InlineStyle {
    bold: u32,
    italic: u32,
    strike: u32,
    link: Option<String>,
}

#[derive(Debug, Clone)]
enum InlinePiece {
    Text {
        text: String,
        bold: bool,
        italic: bool,
        strike: bool,
        link: Option<String>,
    },
    Code {
        text: String,
        link: Option<String>,
    },
    Break,
}

struct DraftBlock {
    kind: BlockKind,
    marker: String,
    indent: u32,
    pieces: Vec<InlinePiece>,
}

impl DraftBlock {
    fn new(kind: BlockKind, marker: String, indent: u32) -> Self {
        Self {
            kind,
            marker,
            indent,
            pieces: Vec::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.pieces.iter().all(|p| match p {
            InlinePiece::Text { text, .. } | InlinePiece::Code { text, .. } => {
                text.trim().is_empty()
            }
            InlinePiece::Break => true,
        })
    }

    fn finish(self, prev_kind: Option<BlockKind>) -> Option<Block> {
        if self.is_empty() {
            return None;
        }
        let base_bold = matches!(
            self.kind,
            BlockKind::Heading1 | BlockKind::Heading2 | BlockKind::Heading3
        );
        let plain = render_plain(&self.pieces);
        if plain.is_empty() {
            return None;
        }
        let inline_markdown = render_inline_markdown(&self.pieces, base_bold);
        let spaced = needs_spacing(prev_kind, self.kind);
        Some(Block {
            kind: self.kind,
            inline_markdown,
            plain,
            marker: self.marker,
            indent: self.indent,
            spaced,
        })
    }
}

fn is_list_kind(kind: BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Bullet | BlockKind::Ordered | BlockKind::TaskUnchecked | BlockKind::TaskChecked
    )
}

fn needs_spacing(prev: Option<BlockKind>, current: BlockKind) -> bool {
    let Some(prev) = prev else {
        return false;
    };
    if is_list_kind(prev) && is_list_kind(current) {
        return false;
    }
    if prev == BlockKind::Quote && current == BlockKind::Quote {
        return false;
    }
    true
}

/// Parses GitHub-flavored release notes markdown into renderable blocks.
#[must_use]
pub fn parse(input: &str) -> Vec<Block> {
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_TABLES;
    let parser = Parser::new_ext(input, options);

    let mut blocks: Vec<Block> = Vec::new();
    let mut list_stack: Vec<ListKind> = Vec::new();
    let mut style = InlineStyle::default();
    let mut quote_depth: u32 = 0;
    let mut in_code_block = false;
    let mut code_buf = String::new();
    let mut draft: Option<DraftBlock> = None;

    // Table state: accumulate rows as compact inline paragraphs.
    let mut in_table = false;
    let mut in_table_head = false;
    let mut table_cell_index: usize = 0;

    let flush = |draft: &mut Option<DraftBlock>, blocks: &mut Vec<Block>| {
        if let Some(d) = draft.take() {
            let prev = blocks.last().map(|b| b.kind);
            if let Some(block) = d.finish(prev) {
                blocks.push(block);
            }
        }
    };

    for event in parser {
        if in_code_block {
            match event {
                Event::Text(text) | Event::Code(text) => code_buf.push_str(&text),
                Event::End(TagEnd::CodeBlock) => {
                    in_code_block = false;
                    let text = code_buf.trim_end_matches('\n').to_owned();
                    code_buf.clear();
                    if !text.trim().is_empty() {
                        let prev = blocks.last().map(|b| b.kind);
                        blocks.push(Block {
                            kind: BlockKind::Code,
                            inline_markdown: String::new(),
                            plain: text,
                            marker: String::new(),
                            indent: 0,
                            spaced: needs_spacing(prev, BlockKind::Code),
                        });
                    }
                }
                _ => {}
            }
            continue;
        }

        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                flush(&mut draft, &mut blocks);
                let kind = match level {
                    HeadingLevel::H1 => BlockKind::Heading1,
                    HeadingLevel::H2 => BlockKind::Heading2,
                    _ => BlockKind::Heading3,
                };
                draft = Some(DraftBlock::new(kind, String::new(), 0));
            }
            Event::End(TagEnd::Heading(_)) => {
                flush(&mut draft, &mut blocks);
            }
            Event::Start(Tag::Paragraph) => {
                if draft.is_none() {
                    let kind = if quote_depth > 0 {
                        BlockKind::Quote
                    } else {
                        BlockKind::Paragraph
                    };
                    let indent = list_stack.len().saturating_sub(1).min(4) as u32;
                    draft = Some(DraftBlock::new(kind, String::new(), indent));
                }
            }
            Event::End(TagEnd::Paragraph) => {
                if list_stack.is_empty() {
                    flush(&mut draft, &mut blocks);
                } else if let Some(d) = &mut draft {
                    // Inside a loose list item with multiple paragraphs, flush the first item
                    // so subsequent paragraphs become continuation paragraphs.
                    if !d.is_empty() {
                        flush(&mut draft, &mut blocks);
                    }
                }
            }
            Event::Start(Tag::BlockQuote(_)) => {
                flush(&mut draft, &mut blocks);
                quote_depth += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                flush(&mut draft, &mut blocks);
                quote_depth = quote_depth.saturating_sub(1);
            }
            Event::Start(Tag::CodeBlock(_)) => {
                flush(&mut draft, &mut blocks);
                in_code_block = true;
                code_buf.clear();
            }
            Event::Start(Tag::List(start)) => {
                flush(&mut draft, &mut blocks);
                list_stack.push(match start {
                    Some(n) => ListKind::Ordered(n),
                    None => ListKind::Unordered,
                });
            }
            Event::End(TagEnd::List(_)) => {
                flush(&mut draft, &mut blocks);
                list_stack.pop();
            }
            Event::Start(Tag::Item) => {
                flush(&mut draft, &mut blocks);
                let indent = list_stack.len().saturating_sub(1).min(4) as u32;
                let (kind, marker) = match list_stack.last_mut() {
                    Some(ListKind::Ordered(n)) => {
                        let m = format!("{n}.");
                        *n = n.saturating_add(1);
                        (BlockKind::Ordered, m)
                    }
                    _ => (BlockKind::Bullet, String::new()),
                };
                draft = Some(DraftBlock::new(kind, marker, indent));
            }
            Event::End(TagEnd::Item) => {
                flush(&mut draft, &mut blocks);
            }
            Event::TaskListMarker(checked) => {
                if let Some(d) = &mut draft {
                    d.kind = if checked {
                        BlockKind::TaskChecked
                    } else {
                        BlockKind::TaskUnchecked
                    };
                    d.marker.clear();
                }
            }
            Event::Rule => {
                flush(&mut draft, &mut blocks);
                let prev = blocks.last().map(|b| b.kind);
                blocks.push(Block {
                    kind: BlockKind::Rule,
                    inline_markdown: String::new(),
                    plain: String::new(),
                    marker: String::new(),
                    indent: 0,
                    spaced: needs_spacing(prev, BlockKind::Rule),
                });
            }
            Event::Start(Tag::Table(_)) => {
                flush(&mut draft, &mut blocks);
                in_table = true;
            }
            Event::End(TagEnd::Table) => {
                flush(&mut draft, &mut blocks);
                in_table = false;
                in_table_head = false;
            }
            Event::Start(Tag::TableHead) => {
                in_table_head = true;
                table_cell_index = 0;
                draft = Some(DraftBlock::new(BlockKind::Paragraph, String::new(), 0));
            }
            Event::End(TagEnd::TableHead) => {
                flush(&mut draft, &mut blocks);
                in_table_head = false;
            }
            Event::Start(Tag::TableRow) => {
                table_cell_index = 0;
                draft = Some(DraftBlock::new(BlockKind::Paragraph, String::new(), 0));
            }
            Event::End(TagEnd::TableRow) => {
                flush(&mut draft, &mut blocks);
            }
            Event::Start(Tag::TableCell) => {
                if in_table && table_cell_index > 0 {
                    if let Some(d) = &mut draft {
                        d.pieces.push(InlinePiece::Text {
                            text: "  ·  ".to_owned(),
                            bold: false,
                            italic: false,
                            strike: false,
                            link: None,
                        });
                    }
                }
                if in_table_head {
                    style.bold += 1;
                }
            }
            Event::End(TagEnd::TableCell) => {
                if in_table_head {
                    style.bold = style.bold.saturating_sub(1);
                }
                table_cell_index += 1;
            }
            Event::Start(Tag::Strong) => style.bold += 1,
            Event::End(TagEnd::Strong) => style.bold = style.bold.saturating_sub(1),
            Event::Start(Tag::Emphasis) => style.italic += 1,
            Event::End(TagEnd::Emphasis) => style.italic = style.italic.saturating_sub(1),
            Event::Start(Tag::Strikethrough) => style.strike += 1,
            Event::End(TagEnd::Strikethrough) => style.strike = style.strike.saturating_sub(1),
            Event::Start(Tag::Link { dest_url, .. }) => {
                let url = dest_url.trim();
                style.link = (!url.is_empty()).then(|| url.to_owned());
            }
            Event::End(TagEnd::Link) => {
                style.link = None;
            }
            Event::Text(text) => {
                let d = draft.get_or_insert_with(|| {
                    let kind = if quote_depth > 0 {
                        BlockKind::Quote
                    } else {
                        BlockKind::Paragraph
                    };
                    DraftBlock::new(kind, String::new(), 0)
                });
                d.pieces.push(InlinePiece::Text {
                    text: text.into_string(),
                    bold: style.bold > 0,
                    italic: style.italic > 0,
                    strike: style.strike > 0,
                    link: style.link.clone(),
                });
            }
            Event::Code(text) => {
                let d = draft.get_or_insert_with(|| {
                    let kind = if quote_depth > 0 {
                        BlockKind::Quote
                    } else {
                        BlockKind::Paragraph
                    };
                    DraftBlock::new(kind, String::new(), 0)
                });
                d.pieces.push(InlinePiece::Code {
                    text: text.into_string(),
                    link: style.link.clone(),
                });
            }
            Event::SoftBreak => {
                if let Some(d) = &mut draft {
                    d.pieces.push(InlinePiece::Text {
                        text: " ".to_owned(),
                        bold: false,
                        italic: false,
                        strike: false,
                        link: None,
                    });
                }
            }
            Event::HardBreak => {
                if let Some(d) = &mut draft {
                    d.pieces.push(InlinePiece::Break);
                }
            }
            Event::InlineHtml(html) | Event::Html(html) => {
                let trimmed = html.trim();
                if trimmed.eq_ignore_ascii_case("<br>")
                    || trimmed.eq_ignore_ascii_case("<br/>")
                    || trimmed.eq_ignore_ascii_case("<br />")
                {
                    if let Some(d) = &mut draft {
                        d.pieces.push(InlinePiece::Break);
                    }
                }
            }
            _ => {}
        }
    }

    flush(&mut draft, &mut blocks);
    blocks
}

fn render_plain(pieces: &[InlinePiece]) -> String {
    let mut out = String::new();
    for piece in pieces {
        match piece {
            InlinePiece::Text { text, .. } | InlinePiece::Code { text, .. } => {
                out.push_str(text);
            }
            InlinePiece::Break => out.push('\n'),
        }
    }
    out.trim().to_owned()
}

fn render_inline_markdown(pieces: &[InlinePiece], base_bold: bool) -> String {
    let mut out = String::new();
    for piece in pieces {
        match piece {
            InlinePiece::Break => out.push_str("  \n"),
            InlinePiece::Code { text, link } => {
                if let Some(url) = link {
                    out.push('[');
                    push_inline_code(&mut out, text);
                    out.push_str("](");
                    push_link_url(&mut out, url);
                    out.push(')');
                } else {
                    push_inline_code(&mut out, text);
                }
            }
            InlinePiece::Text {
                text,
                bold,
                italic,
                strike,
                link,
            } => {
                let bold = *bold || base_bold;
                push_styled_text(&mut out, text, bold, *italic, *strike, link.as_deref());
            }
        }
    }
    out.trim().to_owned()
}

fn push_styled_text(
    out: &mut String,
    text: &str,
    bold: bool,
    italic: bool,
    strike: bool,
    link: Option<&str>,
) {
    if text.is_empty() {
        return;
    }
    if !bold && !italic && !strike && link.is_none() {
        push_escaped_text(out, text);
        return;
    }

    // Keep leading/trailing whitespace outside emphasis/strong/strike delimiters so
    // CommonMark flanking rules always match.
    let leading_len = text.len() - text.trim_start().len();
    let trimmed_start = &text[leading_len..];
    let core = trimmed_start.trim_end();
    let trailing = &trimmed_start[core.len()..];

    if core.is_empty() {
        out.push_str(text);
        return;
    }

    out.push_str(&text[..leading_len]);

    if link.is_some() {
        out.push('[');
    }
    if strike {
        out.push_str("~~");
    }
    if bold {
        out.push_str("**");
    }
    if italic {
        out.push('*');
    }

    push_escaped_text(out, core);

    if italic {
        out.push('*');
    }
    if bold {
        out.push_str("**");
    }
    if strike {
        out.push_str("~~");
    }
    if let Some(url) = link {
        out.push_str("](");
        push_link_url(out, url);
        out.push(')');
    }

    out.push_str(trailing);
}

fn push_escaped_text(out: &mut String, text: &str) {
    for ch in text.chars() {
        if matches!(
            ch,
            '\\' | '*'
                | '_'
                | '`'
                | '['
                | ']'
                | '~'
                | '<'
                | '>'
                | '#'
                | '-'
                | '+'
                | '.'
                | '!'
                | '='
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
}

fn push_inline_code(out: &mut String, code: &str) {
    let mut max_run = 0usize;
    let mut run = 0usize;
    for b in code.bytes() {
        if b == b'`' {
            run += 1;
            max_run = max_run.max(run);
        } else {
            run = 0;
        }
    }
    let fence_len = max_run + 1;
    let needs_pad = code.starts_with('`')
        || code.ends_with('`')
        || (code.starts_with(' ') && code.ends_with(' ') && !code.trim().is_empty());
    for _ in 0..fence_len {
        out.push('`');
    }
    if needs_pad {
        out.push(' ');
    }
    out.push_str(code);
    if needs_pad {
        out.push(' ');
    }
    for _ in 0..fence_len {
        out.push('`');
    }
}

fn push_link_url(out: &mut String, url: &str) {
    out.push('<');
    for ch in url.chars() {
        if matches!(ch, '<' | '>' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('>');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_paragraphs_and_lists() {
        let md = "# Mio 0.5.0\n\nIntro with **bold**, *italic*, ~~old~~, and `code`.\n\n## What's new\n- First item\n- Second item\n  - Nested item\n\n1. Step one\n2. Step two\n";
        let blocks = parse(md);

        assert_eq!(blocks.len(), 8);
        assert_eq!(blocks[0].kind, BlockKind::Heading1);
        assert_eq!(blocks[0].plain, "Mio 0.5.0");
        assert!(!blocks[0].spaced);

        assert_eq!(blocks[1].kind, BlockKind::Paragraph);
        assert_eq!(blocks[1].plain, "Intro with bold, italic, old, and code.");
        assert!(blocks[1].inline_markdown.contains("**bold**"));
        assert!(blocks[1].inline_markdown.contains("*italic*"));
        assert!(blocks[1].inline_markdown.contains("~~old~~"));
        assert!(blocks[1].inline_markdown.contains("`code`"));
        assert!(blocks[1].spaced);

        assert_eq!(blocks[2].kind, BlockKind::Heading2);
        assert_eq!(blocks[2].plain, "What's new");

        assert_eq!(blocks[3].kind, BlockKind::Bullet);
        assert_eq!(blocks[3].indent, 0);
        assert!(blocks[3].spaced);

        assert_eq!(blocks[4].kind, BlockKind::Bullet);
        assert_eq!(blocks[4].indent, 0);
        assert!(!blocks[4].spaced);

        assert_eq!(blocks[5].kind, BlockKind::Bullet);
        assert_eq!(blocks[5].indent, 1);
        assert!(!blocks[5].spaced);

        assert_eq!(blocks[6].kind, BlockKind::Ordered);
        assert_eq!(blocks[6].marker, "1.");
        assert_eq!(blocks[7].kind, BlockKind::Ordered);
        assert_eq!(blocks[7].marker, "2.");
    }

    #[test]
    fn parses_ordered_list_numbers_sequentially() {
        let blocks = parse("1. Alpha\n2. Beta\n3. Gamma\n");
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].marker, "1.");
        assert_eq!(blocks[1].marker, "2.");
        assert_eq!(blocks[2].marker, "3.");
    }

    #[test]
    fn parses_quotes_code_blocks_rules_and_tasks() {
        let md = "> Important note\n\n```sh\ncargo x dev\n```\n\n---\n\n- [x] Done\n- [ ] Todo\n";
        let blocks = parse(md);

        assert_eq!(blocks.len(), 5);
        assert_eq!(blocks[0].kind, BlockKind::Quote);
        assert_eq!(blocks[0].plain, "Important note");

        assert_eq!(blocks[1].kind, BlockKind::Code);
        assert_eq!(blocks[1].plain, "cargo x dev");

        assert_eq!(blocks[2].kind, BlockKind::Rule);

        assert_eq!(blocks[3].kind, BlockKind::TaskChecked);
        assert_eq!(blocks[3].plain, "Done");

        assert_eq!(blocks[4].kind, BlockKind::TaskUnchecked);
        assert_eq!(blocks[4].plain, "Todo");
    }

    #[test]
    fn escapes_markdown_syntax_in_plain_runs() {
        let blocks = parse("\\#1 release with \\> 60 fps and [link](https://example.com/a(b))");
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].plain, "#1 release with > 60 fps and link");
        assert!(blocks[0].inline_markdown.starts_with("\\#1"));
        assert!(
            blocks[0]
                .inline_markdown
                .contains("[link](<https://example.com/a(b)>)")
        );
    }

    #[test]
    fn parses_tables_without_losing_content() {
        let md = "| Feature | Status |\n| --- | --- |\n| SFTP | Ready |\n";
        let blocks = parse(md);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].plain, "Feature  ·  Status");
        assert_eq!(blocks[1].plain, "SFTP  ·  Ready");
    }
}
