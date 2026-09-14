//! Markdown to DOCX converter.
//!
//! Provides pure-Rust markdown parsing for DOCX generation.
//! Supports: headings (ATX and setext), inline formatting, lists, tables,
//! code blocks, blockquotes, horizontal rules, task lists, and LaTeX blocks.
//!
//! Lists become real `w:numPr` paragraphs carrying their `w:ilvl` when the
//! caller supplies numbering definitions
//! ([`markdown_to_docx_children_numbered`], F3-02).

pub fn markdown_to_docx_children_full(markdown: &str) -> Vec<docx_rs::DocumentChild> {
    markdown_to_docx_children(markdown, None)
}

/// Which numbering definition a markdown list item needs (F3-02).
///
/// The caller owns the definitions — the DOCX writer registers them on the
/// document — so the converter asks for the `numId` instead of inventing one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkdownListKind {
    /// Unordered (and task) list items; one shared definition per document.
    Bullet,
    /// Ordered list items; one fresh definition per list, so every list
    /// restarts at 1 instead of continuing the counter of the previous one.
    Ordered,
}

/// Converts markdown to DOCX children with real list numbering (F3-02).
///
/// `numbering` is asked for a `numId` whenever an item needs one: [`Bullet`]
/// for every unordered/task item (the caller reuses one shared definition) and
/// [`Ordered`] once per ordered list. Bullet and ordered items are written as
/// `w:numPr` paragraphs whose `w:ilvl` carries the nesting depth, exactly like
/// the `blocks` face; without a numbering source (see
/// [`markdown_to_docx_children_full`]) the converter falls back to literal
/// `• `/`1. ` text, which is what it always wrote.
///
/// [`Bullet`]: MarkdownListKind::Bullet
/// [`Ordered`]: MarkdownListKind::Ordered
pub fn markdown_to_docx_children_numbered(
    markdown: &str,
    numbering: &mut dyn FnMut(MarkdownListKind) -> usize,
) -> Vec<docx_rs::DocumentChild> {
    markdown_to_docx_children(markdown, Some(numbering))
}

fn markdown_to_docx_children(
    markdown: &str,
    mut numbering: Option<&mut dyn FnMut(MarkdownListKind) -> usize>,
) -> Vec<docx_rs::DocumentChild> {
    use docx_rs::*;

    let mut children: Vec<DocumentChild> = Vec::new();
    let lines: Vec<&str> = markdown.lines().collect();
    let mut i = 0;
    // List state (F3-02): the nesting stack and the ordered-list run are shared
    // by the unordered/ordered/task branches so an item's level and its
    // numbering instance follow the markdown nesting.
    let mut lists = ListState::default();
    // Index of the line of the last emitted list item: only directly following
    // list lines belong to the same list, a blank or other block in between
    // starts a new one.
    let mut last_list_line: Option<usize> = None;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        if trimmed.starts_with("```") {
            i += 1;
            let mut code_lines: Vec<String> = Vec::new();
            while i < lines.len() && !lines[i].trim().starts_with("```") {
                code_lines.push(lines[i].to_string());
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            for cl in &code_lines {
                let run = Run::new()
                    .add_text(cl)
                    .fonts(RunFonts::new().ascii("Courier New").hi_ansi("Courier New"))
                    .size(20);
                let mut para = Paragraph::new().add_run(run);
                para.property = para
                    .property
                    .shading(Shading::new().fill("F0F0F0").shd_type(ShdType::Clear));
                para.property = para.property.line_spacing(
                    LineSpacing::new()
                        .line_rule(LineSpacingType::Auto)
                        .line(240),
                );
                children.push(DocumentChild::Paragraph(Box::new(para)));
            }
            continue;
        }

        // Setext headings: text followed by === (h1) or --- (h2)
        if i + 1 < lines.len() {
            let next_trimmed = lines[i + 1].trim();
            let is_hr_only =
                trimmed.len() >= 3 && trimmed.chars().all(|c| c == '-' || c == '*' || c == '_');
            if next_trimmed.len() >= 3
                && next_trimmed.chars().all(|c| c == '=')
                && !trimmed.is_empty()
                && !is_hr_only
            {
                let para = append_inline_markdown(
                    Paragraph::new().style("Heading1"),
                    trimmed,
                    |r| r.bold().size(36),
                );
                children.push(DocumentChild::Paragraph(Box::new(para)));
                i += 2;
                continue;
            }
            if next_trimmed.len() >= 3
                && next_trimmed.chars().all(|c| c == '-')
                && !trimmed.is_empty()
                && !is_hr_only
            {
                let para = append_inline_markdown(
                    Paragraph::new().style("Heading2"),
                    trimmed,
                    |r| r.bold().size(30),
                );
                children.push(DocumentChild::Paragraph(Box::new(para)));
                i += 2;
                continue;
            }
        }

        if is_horizontal_rule(trimmed) {
            let mut para = Paragraph::new();
            para = para.add_run(Run::new().add_text("\u{00A0}").size(2));
            let borders = ParagraphBorders::with_empty().set(
                ParagraphBorder::new(ParagraphBorderPosition::Bottom)
                    .size(12)
                    .color("CCCCCC"),
            );
            para.property = para.property.set_borders(borders);
            children.push(DocumentChild::Paragraph(Box::new(para)));
            i += 1;
            continue;
        }

        if let Some((level, text)) = parse_heading_md(trimmed) {
            let style_id = match level {
                1 => "Heading1",
                2 => "Heading2",
                3 => "Heading3",
                4 => "Heading4",
                5 => "Heading5",
                _ => "Heading6",
            };
            let sizes = [36usize, 30, 26, 22, 20, 18];
            let size = sizes[(level - 1).min(5)];
            let para = append_inline_markdown(
                Paragraph::new().style(style_id),
                text,
                |r| r.bold().size(size),
            );
            children.push(DocumentChild::Paragraph(Box::new(para)));
            i += 1;
            continue;
        }

        if trimmed.starts_with(">") {
            let mut bq_lines: Vec<(usize, String)> = Vec::new();
            while i < lines.len() {
                let t = lines[i].trim();
                if t.starts_with(">") {
                    let (nest_level, content) = count_blockquote_nesting(t);
                    bq_lines.push((nest_level, content));
                    i += 1;
                } else if t.is_empty() {
                    i += 1;
                } else {
                    break;
                }
            }
            for (nest_level, bq_line) in &bq_lines {
                if bq_line.is_empty() {
                    continue;
                }
                // D20③: the same `Quote` paragraph style the `blocks` face
                // writes; the nesting depth stays a direct indent so the read
                // face keeps detecting the blockquote level.
                let mut para = append_inline_markdown(Paragraph::new().style("Quote"), bq_line, |r| r);
                let base_indent = 720;
                let nest_indent = base_indent + (*nest_level as i32 - 1) * 360;
                para = para.indent(Some(nest_indent), None, None, None);
                children.push(DocumentChild::Paragraph(Box::new(para)));
            }
            continue;
        }

        if trimmed.starts_with("|") && trimmed.ends_with("|") {
            let mut table_rows: Vec<Vec<String>> = Vec::new();
            while i < lines.len() {
                let t = lines[i].trim();
                if t.starts_with("|") && t.ends_with("|") {
                    table_rows.push(parse_table_row_md(t));
                    i += 1;
                } else {
                    break;
                }
            }
            let data_rows: Vec<&Vec<String>> = table_rows
                .iter()
                .filter(|row| {
                    // Filter out separator rows: every non-empty cell contains only '-', ':', or spaces,
                    // and at least one cell contains a '-'.
                    let is_separator = row.iter().all(|c| {
                        let t = c.trim();
                        t.is_empty() || t.chars().all(|ch| matches!(ch, '-' | ':' | ' '))
                    }) && row.iter().any(|c| c.trim().contains('-'));
                    !is_separator
                })
                .collect();
            if !data_rows.is_empty() {
                let col_count = data_rows.iter().map(|r| r.len()).max().unwrap_or(0);
                let mut table = Table::new(vec![]);
                for (ri, row) in data_rows.iter().enumerate() {
                    let cells: Vec<TableCell> = row
                        .iter()
                        .take(col_count)
                        .map(|cell_text| {
                            let para = append_inline_markdown(
                                Paragraph::new(),
                                cell_text.trim(),
                                |r| if ri == 0 { r.bold() } else { r },
                            );
                            TableCell::new().add_paragraph(para)
                        })
                        .collect();
                    table = table.add_row(TableRow::new(cells));
                }
                // D18: markdown tables used to ship an empty `<w:tblGrid/>`.
                table = table.set_grid(equal_column_grid(col_count));
                children.push(DocumentChild::Table(Box::new(table)));
                children.push(DocumentChild::Paragraph(Box::new(Paragraph::new())));
            }
            continue;
        }

        // F3-02: the list parsers measure the indentation of the *raw* line —
        // passing `trimmed` made every item a top-level one and produced the
        // all-`left=720` paragraphs of the acceptance run.
        if let Some((indent, text)) = parse_unordered_list_md(line) {
            let level = lists.level(indent, last_list_line == i.checked_sub(1));
            lists.note_unordered_item(level);
            let mut para = match numbering.as_deref_mut() {
                Some(sink) => {
                    let num_id = sink(MarkdownListKind::Bullet);
                    Paragraph::new().numbering(NumberingId::new(num_id), IndentLevel::new(level))
                }
                None => literal_list_paragraph(BULLET_CHARS[level % BULLET_CHARS.len()], level),
            };
            para = append_inline_markdown(para, text, |r| r);
            children.push(DocumentChild::Paragraph(Box::new(para)));
            last_list_line = Some(i);
            i += 1;
            continue;
        }

        if let Some((indent, text)) = parse_ordered_list_md(line) {
            let level = lists.level(indent, last_list_line == i.checked_sub(1));
            let dot_pos = text.find('.').unwrap_or(0);
            let number = &text[..dot_pos];
            let rest = text[dot_pos + 1..].trim();
            let mut para = match numbering.as_deref_mut() {
                Some(sink) => {
                    let num_id = lists.ordered_numbering_id(level, sink);
                    Paragraph::new().numbering(NumberingId::new(num_id), IndentLevel::new(level))
                }
                None => literal_list_paragraph(&format!("{}. ", number), level),
            };
            para = append_inline_markdown(para, rest, |r| r);
            children.push(DocumentChild::Paragraph(Box::new(para)));
            last_list_line = Some(i);
            i += 1;
            continue;
        }

        if let Some((nest, checked, text)) = parse_task_list_md(line) {
            let level = lists.level(nest, last_list_line == i.checked_sub(1));
            lists.note_unordered_item(level);
            let checkbox = if checked { "\u{2611} " } else { "\u{2610} " };
            let mut para = Paragraph::new().add_run(Run::new().add_text(checkbox));
            para = append_inline_markdown(para, text, |r| r);
            para = para.indent(
                Some(720 + level as i32 * 360),
                Some(SpecialIndentType::Hanging(360)),
                None,
                None,
            );
            children.push(DocumentChild::Paragraph(Box::new(para)));
            last_list_line = Some(i);
            i += 1;
            continue;
        }

        if trimmed.starts_with("$$") {
            let mut latex_lines: Vec<String> = Vec::new();
            if trimmed.ends_with("$$") && trimmed.len() > 2 {
                // Single-line LaTeX block
                let inner = trimmed
                    .strip_prefix("$$")
                    .unwrap()
                    .strip_suffix("$$")
                    .unwrap();
                if !inner.is_empty() {
                    latex_lines.push(inner.to_string());
                }
                i += 1;
            } else {
                // Multi-line LaTeX block
                i += 1;
                while i < lines.len() {
                    let t = lines[i].trim();
                    if t.ends_with("$$") {
                        let stripped = t.strip_suffix("$$").unwrap();
                        if !stripped.is_empty() {
                            latex_lines.push(stripped.trim().to_string());
                        }
                        i += 1;
                        break;
                    }
                    latex_lines.push(lines[i].to_string());
                    i += 1;
                }
            }
            for ll in &latex_lines {
                let run = Run::new()
                    .add_text(ll)
                    .fonts(RunFonts::new().ascii("Courier New").hi_ansi("Courier New"))
                    .size(20)
                    .italic();
                let mut para = Paragraph::new().add_run(run);
                para.property = para
                    .property
                    .shading(Shading::new().fill("FFF8E1").shd_type(ShdType::Clear));
                children.push(DocumentChild::Paragraph(Box::new(para)));
            }
            if latex_lines.is_empty() {
                let run = Run::new()
                    .add_text(trimmed.trim_start_matches("$$").trim_end_matches("$$"))
                    .fonts(RunFonts::new().ascii("Courier New").hi_ansi("Courier New"))
                    .size(20)
                    .italic();
                let mut para = Paragraph::new().add_run(run);
                para.property = para
                    .property
                    .shading(Shading::new().fill("FFF8E1").shd_type(ShdType::Clear));
                children.push(DocumentChild::Paragraph(Box::new(para)));
            }
            continue;
        }

        let para = append_inline_markdown(Paragraph::new(), trimmed, |r| r);
        children.push(DocumentChild::Paragraph(Box::new(para)));
        i += 1;
    }

    children
}

fn parse_heading_md(trimmed: &str) -> Option<(usize, &str)> {
    if let Some(text) = trimmed.strip_prefix("# ") {
        Some((1, text))
    } else if let Some(text) = trimmed.strip_prefix("## ") {
        Some((2, text))
    } else if let Some(text) = trimmed.strip_prefix("### ") {
        Some((3, text))
    } else if let Some(text) = trimmed.strip_prefix("#### ") {
        Some((4, text))
    } else if let Some(text) = trimmed.strip_prefix("##### ") {
        Some((5, text))
    } else if let Some(text) = trimmed.strip_prefix("###### ") {
        Some((6, text))
    } else {
        // Setext heading level 1: line followed by === (3+ equals)
        // We process setext headings by peeking the next line
        None
    }
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    if trimmed.len() < 3 {
        return false;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let first = chars[0];
    if first != '-' && first != '*' && first != '_' {
        return false;
    }
    for &c in &chars {
        if c != first && c != ' ' {
            return false;
        }
    }
    let count = chars.iter().filter(|&&c| c == first).count();
    let has_spaces = chars.contains(&' ');
    if has_spaces {
        let count_in_groups: usize = trimmed
            .split(' ')
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().filter(|&c| c == first).count())
            .sum();
        count_in_groups >= 3
    } else {
        count >= 3
    }
}

fn count_blockquote_nesting(trimmed: &str) -> (usize, String) {
    let mut level = 0;
    let chars: Vec<char> = trimmed.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '>' {
            level += 1;
            i += 1;
            // Allow optional space after >
            if i < chars.len() && chars[i] == ' ' {
                i += 1;
            }
        } else if chars[i] == ' ' {
            i += 1;
        } else {
            break;
        }
    }
    let content = chars[i..].iter().collect::<String>();
    (level.max(1), content)
}

fn parse_table_row_md(line: &str) -> Vec<String> {
    let content = line
        .strip_prefix('|')
        .unwrap_or(line)
        .strip_suffix('|')
        .unwrap_or(line);
    content.split('|').map(|s| s.to_string()).collect()
}

/// Total width of a markdown-built table in twips: the docx-rs default page
/// (A4, 11906 twips) minus its default left/right margins (1701 each).
const DEFAULT_TABLE_CONTENT_WIDTH: usize = 8504;

/// D18: the `w:gridCol` widths of a table with `columns` columns. A markdown
/// table carries no width information, so the columns share the content width
/// equally; the last column absorbs the rounding remainder so the widths add
/// up. Without a `w:tblGrid` Word guesses the columns and readers such as
/// python-docx report the table as `N x 0`.
fn equal_column_grid(columns: usize) -> Vec<usize> {
    if columns == 0 {
        return Vec::new();
    }
    let width = DEFAULT_TABLE_CONTENT_WIDTH / columns;
    let mut grid = vec![width; columns];
    if let Some(last) = grid.last_mut() {
        *last = DEFAULT_TABLE_CONTENT_WIDTH - width * (columns - 1);
    }
    grid
}

pub fn markdown_table_to_docx_full(markdown: &str) -> docx_rs::Table {
    use docx_rs::*;

    let mut table_rows: Vec<Vec<String>> = Vec::new();
    for line in markdown.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("|---") || trimmed.is_empty() {
            continue;
        }
        let cells = parse_table_row_md(trimmed);
        if !cells.is_empty() && !cells.iter().all(|c| c.trim().is_empty()) {
            table_rows.push(cells);
        }
    }
    let data_rows: Vec<&Vec<String>> = table_rows
        .iter()
        .filter(|row| {
            !row.iter()
                .all(|c| c.trim().chars().all(|ch| matches!(ch, '-' | ' ' | ':')))
        })
        .collect();
    let col_count = data_rows.iter().map(|r| r.len()).max().unwrap_or(0);
    let mut table = Table::new(vec![]);
    for (ri, row) in data_rows.iter().enumerate() {
        let cells: Vec<TableCell> = row
            .iter()
            .take(col_count)
            .map(|cell_text| {
                let para = append_inline_markdown(
                    Paragraph::new(),
                    cell_text.trim(),
                    |r| if ri == 0 { r.bold() } else { r },
                );
                TableCell::new().add_paragraph(para)
            })
            .collect();
        table = table.add_row(TableRow::new(cells));
    }
    // D18: the column definitions the table used to omit.
    table.set_grid(equal_column_grid(col_count))
}

/// One inline markdown span of a paragraph.
// `Run` is a heavy value type (docx-rs keeps the whole run property inline) and
// the parser builds one of these per span: boxing every run would add an
// allocation per span of every paragraph, and this enum only lives inside the
// parser.
#[allow(clippy::large_enum_variant)]
enum InlineItem {
    /// A plain (possibly decorated) run.
    Run(docx_rs::Run),
    /// `[text](url)`: written as a real `<w:hyperlink>` with an external
    /// relationship (D20④ — it used to be only color+underline styled text).
    Link {
        runs: Vec<docx_rs::Run>,
        url: String,
    },
}

/// Appends the inline markdown spans of `text` to `para`, applying `decorate`
/// to every run (heading size, table-header bold, ...).
///
/// `[text](url)` becomes a real `w:hyperlink` child carrying the URL in an
/// external relationship, so the target survives a round trip and Word renders
/// it as a link (D20④).
fn append_inline_markdown(
    mut para: docx_rs::Paragraph,
    text: &str,
    decorate: impl Fn(docx_rs::Run) -> docx_rs::Run,
) -> docx_rs::Paragraph {
    use docx_rs::{Hyperlink, HyperlinkType};
    for item in parse_inline_spans(text) {
        match item {
            InlineItem::Run(run) => para = para.add_run(decorate(run)),
            InlineItem::Link { runs, url } => {
                let mut link = Hyperlink::new(url, HyperlinkType::External);
                for run in runs {
                    link = link.add_run(decorate(run));
                }
                para = para.add_hyperlink(link);
            }
        }
    }
    para
}

/// Flattens inline spans to their runs (used for nested link text, which
/// markdown does not allow to contain another link).
fn inline_runs(items: Vec<InlineItem>) -> Vec<docx_rs::Run> {
    let mut runs: Vec<docx_rs::Run> = Vec::new();
    for item in items {
        match item {
            InlineItem::Run(run) => runs.push(run),
            InlineItem::Link { runs: mut inner, .. } => runs.append(&mut inner),
        }
    }
    runs
}

/// Pushes the runs of a nested span with one decoration applied (bold, italic,
/// strike, ...), keeping the span order.
fn push_decorated(
    runs: &mut Vec<InlineItem>,
    inner: Vec<InlineItem>,
    decorate: impl Fn(docx_rs::Run) -> docx_rs::Run,
) {
    for run in inline_runs(inner) {
        runs.push(InlineItem::Run(decorate(run)));
    }
}

fn visual_indent(line: &str) -> usize {
    line.chars()
        .take_while(|&c| c == ' ' || c == '\t')
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum()
}

fn parse_unordered_list_md(trimmed: &str) -> Option<(usize, &str)> {
    let indent = visual_indent(trimmed);
    let remainder = &trimmed[indent..];
    if remainder.starts_with("- ") || remainder.starts_with("* ") || remainder.starts_with("+ ") {
        Some((indent / 2, &remainder[2..]))
    } else {
        None
    }
}

fn parse_ordered_list_md(trimmed: &str) -> Option<(usize, &str)> {
    let indent = visual_indent(trimmed);
    let remainder = &trimmed[indent..];
    if let Some(dot_pos) = remainder.find('.') {
        if dot_pos > 0 && remainder[..dot_pos].chars().all(|c| c.is_ascii_digit()) {
            return Some((indent / 2, remainder));
        }
    }
    None
}

fn parse_task_list_md(trimmed: &str) -> Option<(usize, bool, &str)> {
    let indent = visual_indent(trimmed);
    let remainder = &trimmed[indent..];
    let after_bullet = if let Some(t) = remainder.strip_prefix("- [ ] ") {
        Some((false, t))
    } else if let Some(t) = remainder.strip_prefix("- [x] ") {
        Some((true, t))
    } else if let Some(t) = remainder.strip_prefix("- [X] ") {
        Some((true, t))
    } else if let Some(t) = remainder.strip_prefix("* [ ] ") {
        Some((false, t))
    } else if let Some(t) = remainder.strip_prefix("* [x] ") {
        Some((true, t))
    } else {
        remainder.strip_prefix("* [X] ").map(|t| (true, t))
    };
    after_bullet.map(|(checked, t)| (indent / 2, checked, t))
}

/// The bullet characters of the literal fallback, by nesting level.
const BULLET_CHARS: [&str; 3] = ["\u{2022} ", "\u{25E6} ", "\u{25AA} "];

/// A paragraph of the literal fallback: the marker text plus the nesting
/// indent, used when no list numbering definitions are available.
fn literal_list_paragraph(marker: &str, level: usize) -> docx_rs::Paragraph {
    docx_rs::Paragraph::new()
        .add_run(docx_rs::Run::new().add_text(marker))
        .indent(
            Some(720 + level as i32 * 360),
            Some(docx_rs::SpecialIndentType::Hanging(360)),
            None,
            None,
        )
}

/// Nesting state of the markdown list items (F3-02).
#[derive(Default)]
struct ListState {
    /// Indentation of every open nesting level, outermost first.
    indents: Vec<usize>,
    /// `numId` and level of the ordered list currently being emitted.
    ordered: Option<(usize, usize)>,
}

impl ListState {
    /// The level of the next item at `indent`. `continues` says whether the
    /// previous line was a list item too: a sibling or ancestor after a blank
    /// line (or any other block) closes the open levels, while an item indented
    /// deeper continues the list it is nested in — so two- and four-space
    /// nesting both map onto one level per depth.
    fn level(&mut self, indent: usize, continues: bool) -> usize {
        let deeper = self.indents.last().is_some_and(|&last| indent > last);
        if !continues && !deeper {
            self.indents.clear();
            self.ordered = None;
        }
        while let Some(&last) = self.indents.last() {
            if indent > last {
                break;
            }
            if indent == last {
                return self.indents.len() - 1;
            }
            self.indents.pop();
        }
        self.indents.push(indent);
        (self.indents.len() - 1).min(8)
    }

    /// An unordered item at `level`: one at or above the level of the current
    /// ordered list ends that list — a different list type at the same depth is
    /// a sibling list, and keeping the `numId` would continue its counter.
    /// An item nested deeper stays part of it.
    fn note_unordered_item(&mut self, level: usize) {
        if self
            .ordered
            .is_some_and(|(_, ordered_level)| level <= ordered_level)
        {
            self.ordered = None;
        }
    }

    /// The `numId` of the ordered list this item belongs to; a fresh instance is
    /// requested only when the item opens a list.
    fn ordered_numbering_id(
        &mut self,
        level: usize,
        sink: &mut dyn FnMut(MarkdownListKind) -> usize,
    ) -> usize {
        match self.ordered {
            Some((num_id, _)) => {
                self.ordered = Some((num_id, level));
                num_id
            }
            None => {
                let num_id = sink(MarkdownListKind::Ordered);
                self.ordered = Some((num_id, level));
                num_id
            }
        }
    }
}

const MAX_INLINE_DEPTH: usize = 50;

fn parse_inline_spans(text: &str) -> Vec<InlineItem> {
    parse_inline_spans_inner(text, 0)
}

fn parse_inline_spans_inner(text: &str, depth: usize) -> Vec<InlineItem> {
    use docx_rs::*;

    if depth > MAX_INLINE_DEPTH {
        return vec![InlineItem::Run(Run::new().add_text(text))];
    }

    let mut runs: Vec<InlineItem> = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let mut i = 0;
    let mut buf = String::new();

    let flush_buf = |runs: &mut Vec<InlineItem>, buf: &mut String| {
        if !buf.is_empty() {
            runs.push(InlineItem::Run(Run::new().add_text(buf.clone())));
            buf.clear();
        }
    };

    while i < len {
        if chars[i] == '\\' && i + 1 < len {
            buf.push(chars[i + 1]);
            i += 2;
            continue;
        }

        if chars[i] == '`' {
            let mut code = String::new();
            i += 1;
            while i < len && chars[i] != '`' {
                code.push(chars[i]);
                i += 1;
            }
            if i < len {
                i += 1;
            }
            flush_buf(&mut runs, &mut buf);
            runs.push(
                InlineItem::Run(
                    Run::new()
                        .add_text(&code)
                        .fonts(RunFonts::new().ascii("Courier New").hi_ansi("Courier New"))
                        .highlight("lightGray")
                        .size(20),
                ),
            );
            continue;
        }

        if i + 1 < len
            && chars[i] == '~'
            && chars[i + 1] == '~'
            && chars.get(i + 2).is_some_and(|&c| c != ' ')
        {
            i += 2;
            let inner_start = i;
            while i + 1 < len && !(chars[i] == '~' && chars[i + 1] == '~') {
                i += 1;
            }
            if i + 1 >= len {
                buf.push_str("~~");
                i = inner_start;
                continue;
            }
            let inner: String = chars[inner_start..i].iter().collect();
            i += 2;
            flush_buf(&mut runs, &mut buf);
            push_decorated(
                &mut runs,
                parse_inline_spans_inner(&inner, depth + 1),
                |r| r.strike(),
            );
            continue;
        }

        if i + 2 < len
            && chars[i] == '*'
            && chars[i + 1] == '*'
            && chars[i + 2] == '*'
            && chars.get(i + 3).is_some_and(|&c| c != ' ')
        {
            i += 3;
            let inner_start = i;
            while i + 2 < len && !(chars[i] == '*' && chars[i + 1] == '*' && chars[i + 2] == '*') {
                i += 1;
            }
            if i + 2 >= len {
                buf.push_str("***");
                i = inner_start;
                continue;
            }
            let inner: String = chars[inner_start..i].iter().collect();
            i += 3;
            flush_buf(&mut runs, &mut buf);
            push_decorated(
                &mut runs,
                parse_inline_spans_inner(&inner, depth + 1),
                |r| r.bold().italic(),
            );
            continue;
        }

        if i + 1 < len
            && chars[i] == '*'
            && chars[i + 1] == '*'
            && chars.get(i + 2).is_some_and(|&c| c != ' ')
        {
            i += 2;
            let inner_start = i;
            while i + 1 < len && !(chars[i] == '*' && chars[i + 1] == '*') {
                i += 1;
            }
            if i + 1 >= len {
                buf.push_str("**");
                i = inner_start;
                continue;
            }
            let inner: String = chars[inner_start..i].iter().collect();
            i += 2;
            flush_buf(&mut runs, &mut buf);
            push_decorated(
                &mut runs,
                parse_inline_spans_inner(&inner, depth + 1),
                |r| r.bold(),
            );
            continue;
        }

        if chars[i] == '*'
            && chars
                .get(i + 1)
                .is_some_and(|&c| c != ' ' && c != '\n' && c != '*')
            && (i == 0
                || chars[i - 1].is_whitespace()
                || chars[i - 1] == '('
                || chars[i - 1] == '['
                || chars[i - 1] == '{')
        {
            i += 1;
            let inner_start = i;
            while i < len && chars[i] != '*' {
                i += 1;
            }
            if i >= len {
                buf.push('*');
                i = inner_start;
                continue;
            }
            let inner: String = chars[inner_start..i].iter().collect();
            if i < len {
                i += 1;
            }
            flush_buf(&mut runs, &mut buf);
            push_decorated(
                &mut runs,
                parse_inline_spans_inner(&inner, depth + 1),
                |r| r.italic(),
            );
            continue;
        }

        if i + 2 < len
            && chars[i] == '_'
            && chars[i + 1] == '_'
            && chars[i + 2] == '_'
            && chars.get(i + 3).is_some_and(|&c| c != ' ')
        {
            i += 3;
            let inner_start = i;
            while i + 2 < len && !(chars[i] == '_' && chars[i + 1] == '_' && chars[i + 2] == '_') {
                i += 1;
            }
            if i + 2 >= len {
                buf.push_str("___");
                i = inner_start;
                continue;
            }
            let inner: String = chars[inner_start..i].iter().collect();
            i += 3;
            flush_buf(&mut runs, &mut buf);
            push_decorated(
                &mut runs,
                parse_inline_spans_inner(&inner, depth + 1),
                |r| r.bold().italic(),
            );
            continue;
        }

        if i + 1 < len
            && chars[i] == '_'
            && chars[i + 1] == '_'
            && chars.get(i + 2).is_some_and(|&c| c != ' ')
        {
            i += 2;
            let inner_start = i;
            while i + 1 < len && !(chars[i] == '_' && chars[i + 1] == '_') {
                i += 1;
            }
            if i + 1 >= len {
                buf.push_str("__");
                i = inner_start;
                continue;
            }
            let inner: String = chars[inner_start..i].iter().collect();
            i += 2;
            flush_buf(&mut runs, &mut buf);
            push_decorated(
                &mut runs,
                parse_inline_spans_inner(&inner, depth + 1),
                |r| r.bold(),
            );
            continue;
        }

        if chars[i] == '_'
            && chars.get(i + 1).is_some_and(|&c| c.is_alphabetic())
            && (i == 0 || !chars[i - 1].is_alphanumeric())
        {
            i += 1;
            let inner_start = i;
            while i < len && chars[i] != '_' {
                i += 1;
            }
            if i >= len {
                buf.push('_');
                i = inner_start;
                continue;
            }
            let inner: String = chars[inner_start..i].iter().collect();
            if i < len {
                i += 1;
            }
            if i >= len || !chars[i].is_alphanumeric() {
                flush_buf(&mut runs, &mut buf);
                push_decorated(
                    &mut runs,
                    parse_inline_spans_inner(&inner, depth + 1),
                    |r| r.italic(),
                );
                continue;
            }
            buf.push('_');
            buf.push_str(&inner);
            buf.push('_');
            continue;
        }

        if chars[i] == '!' && i + 1 < len && chars[i + 1] == '[' {
            i += 2;
            let mut alt = String::new();
            while i < len && chars[i] != ']' {
                alt.push(chars[i]);
                i += 1;
            }
            if i < len {
                i += 1;
            }
            if i < len && chars[i] == '(' {
                i += 1;
                let mut url = String::new();
                while i < len && chars[i] != ')' {
                    url.push(chars[i]);
                    i += 1;
                }
                if i < len {
                    i += 1;
                }
                flush_buf(&mut runs, &mut buf);
                let label = if alt.is_empty() {
                    format!("[Image: {}]", url)
                } else {
                    format!("[Image: {}]", alt)
                };
                runs.push(InlineItem::Run(
                    Run::new().add_text(&label).color("888888").italic(),
                ));
            } else {
                buf.push_str("![");
                buf.push_str(&alt);
                buf.push(']');
            }
            continue;
        }

        if chars[i] == '[' {
            i += 1;
            let link_text_start = i;
            let mut bracket_depth = 1;
            while i < len && bracket_depth > 0 {
                match chars[i] {
                    '[' => bracket_depth += 1,
                    ']' => bracket_depth -= 1,
                    _ => {}
                }
                if bracket_depth > 0 {
                    i += 1;
                }
            }
            let link_text: String = chars[link_text_start..i].iter().collect();
            if i < len {
                i += 1;
            }
            if i < len && chars[i] == '(' {
                i += 1;
                let mut url = String::new();
                while i < len && chars[i] != ')' {
                    url.push(chars[i]);
                    i += 1;
                }
                if i < len {
                    i += 1;
                }
                flush_buf(&mut runs, &mut buf);
                // D20④: a real hyperlink, not just styled text.
                let inner_runs: Vec<Run> = inline_runs(parse_inline_spans_inner(&link_text, depth + 1))
                    .into_iter()
                    .map(|r| r.style("Hyperlink"))
                    .collect();
                let url = url.trim().to_string();
                if url.is_empty() {
                    for run in inner_runs {
                        runs.push(InlineItem::Run(run));
                    }
                } else {
                    runs.push(InlineItem::Link {
                        runs: inner_runs,
                        url,
                    });
                }
            } else if i < len && chars[i] == '[' {
                let inner_runs = inline_runs(parse_inline_spans_inner(&link_text, depth + 1));
                for r in inner_runs {
                    runs.push(InlineItem::Run(r));
                }
            } else {
                buf.push('[');
                buf.push_str(&link_text);
                if i < len && chars[i] == ']' {
                    buf.push(']');
                    i += 1;
                }
            }
            continue;
        }

        if chars[i] == '$' && chars.get(i + 1).is_some_and(|&c| c != ' ' && c != '\n') {
            // Check if this is a LaTeX inline formula: $...$ with a closing $
            let start = i;
            i += 1;
            let mut formula = String::new();
            let mut found_closing = false;
            while i < len {
                if chars[i] == '$' {
                    found_closing = true;
                    break;
                }
                if chars[i] == '\n' {
                    break; // don't cross line boundaries
                }
                formula.push(chars[i]);
                i += 1;
            }
            if found_closing
                && !formula.is_empty()
                && !formula.chars().next().unwrap_or('\0').is_ascii_digit()
            {
                if i < len {
                    i += 1; // skip closing $
                }
                flush_buf(&mut runs, &mut buf);
                runs.push(InlineItem::Run(
                    Run::new()
                        .add_text(&formula)
                        .fonts(RunFonts::new().ascii("Courier New").hi_ansi("Courier New"))
                        .italic()
                        .highlight("lightGray"),
                ));
            } else {
                // Not a valid formula; treat $ as literal text
                i = start + 1;
                buf.push('$');
                for c in formula.chars() {
                    buf.push(c);
                }
                if found_closing {
                    buf.push('$');
                }
            }
            continue;
        }

        buf.push(chars[i]);
        i += 1;
    }

    flush_buf(&mut runs, &mut buf);

    if runs.is_empty() {
        runs.push(InlineItem::Run(Run::new().add_text("")));
    }

    runs
}
