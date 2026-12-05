use iced::widget::column;
use iced::{Color, Element, Fill, Font, font};
use iced_selection::{rich_text, span, text};
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::searchable_markdown::case_insensitive_ranges;
use crate::theme::{DIM, INDIGO_LIGHT, MUTED, TEXT};

const MATCH_BACKGROUND: Color = Color::from_rgba(1.0, 0.78, 0.60, 0.34);
const CODE_BACKGROUND: Color = Color::from_rgba(0.14, 0.14, 0.14, 0.72);

#[derive(Debug, Clone, Default)]
pub struct Document {
    spans: Vec<PreviewSpan>,
}

#[derive(Debug, Clone)]
struct PreviewSpan {
    text: String,
    heading: Option<u8>,
    strong: bool,
    emphasis: bool,
    strikethrough: bool,
    code: bool,
    mono: bool,
    link: Option<String>,
    muted: bool,
}

#[derive(Debug, Clone, Default)]
struct SpanStyle {
    heading: Option<u8>,
    strong: bool,
    emphasis: bool,
    strikethrough: bool,
    code: bool,
    mono: bool,
    link: Option<String>,
    muted: bool,
}

#[derive(Debug, Clone, Copy)]
struct ListState {
    next: Option<u64>,
}

/// Cells captured while a Markdown table is parsed, so the whole grid can be
/// rendered as aligned monospace columns instead of a run-on line.
#[derive(Default)]
struct TableData {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
    row: Vec<String>,
    cell: String,
}

impl Document {
    pub fn parse(markdown: &str) -> Self {
        let mut options = Options::empty();
        options.insert(Options::ENABLE_TABLES);
        options.insert(Options::ENABLE_STRIKETHROUGH);
        options.insert(Options::ENABLE_TASKLISTS);

        let mut document = Self::default();
        let mut style = SpanStyle::default();
        let mut lists = Vec::<ListState>::new();
        let mut table: Option<TableData> = None;
        let mut in_table_head = false;
        // The bullet/number of a list item is held back until we know whether the
        // item is a task (`- [ ]`), so a task shows a checkbox instead of a bullet.
        let mut pending_item: Option<String> = None;

        for event in Parser::new_ext(markdown, options) {
            // While inside a table we only accumulate text into the current cell;
            // the grid is laid out once the table ends.
            if let Some(data) = table.as_mut() {
                match event {
                    Event::Start(Tag::TableHead) => in_table_head = true,
                    Event::Start(Tag::TableRow) | Event::Start(Tag::TableCell) => {}
                    Event::End(TagEnd::TableCell) => {
                        data.row
                            .push(std::mem::take(&mut data.cell).trim().to_owned());
                    }
                    Event::End(TagEnd::TableHead) => {
                        data.header = std::mem::take(&mut data.row);
                        in_table_head = false;
                    }
                    Event::End(TagEnd::TableRow) => {
                        if !in_table_head {
                            data.rows.push(std::mem::take(&mut data.row));
                        }
                    }
                    Event::End(TagEnd::Table) => {
                        let data = table.take().expect("table in progress");
                        document.push_table(&data);
                    }
                    Event::Text(value) | Event::Code(value) => data.cell.push_str(&value),
                    Event::SoftBreak | Event::HardBreak => data.cell.push(' '),
                    _ => {}
                }
                continue;
            }

            match event {
                Event::Start(tag) => match tag {
                    Tag::Heading { level, .. } => {
                        // A heading opens a section: a full blank line above it...
                        document.newlines(2);
                        style.heading = Some(heading_level(level));
                    }
                    Tag::Strong => style.strong = true,
                    Tag::Emphasis => style.emphasis = true,
                    Tag::Strikethrough => style.strikethrough = true,
                    Tag::CodeBlock(_) => style.code = true,
                    Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                        style.link = Some(dest_url.into_string());
                    }
                    Tag::List(start) => {
                        // A nested list starts on its own line, below its parent item.
                        if !lists.is_empty() {
                            if let Some(pending) = pending_item.take() {
                                document.push_plain(pending);
                            }
                            document.newlines(1);
                        }
                        lists.push(ListState { next: start });
                    }
                    Tag::Item => {
                        document.newlines(1);
                        let depth = lists.len().saturating_sub(1);
                        let indent = "\u{2003}\u{2003}".repeat(depth);
                        let marker = if let Some(list) = lists.last_mut() {
                            if let Some(next) = list.next.as_mut() {
                                let marker = format!("{next}. ");
                                *next += 1;
                                marker
                            } else {
                                bullet(depth).to_owned()
                            }
                        } else {
                            bullet(depth).to_owned()
                        };
                        // Defer emitting the marker: a TaskListMarker may replace it.
                        pending_item = Some(format!("{indent}{marker}"));
                    }
                    Tag::BlockQuote(_) => document.push_muted("│ "),
                    Tag::Table(_) => table = Some(TableData::default()),
                    Tag::FootnoteDefinition(label) => {
                        document.push_muted(format!("[{label}] "));
                    }
                    Tag::DefinitionListDefinition => document.push_muted("  "),
                    Tag::Paragraph
                    | Tag::HtmlBlock
                    | Tag::TableHead
                    | Tag::TableRow
                    | Tag::TableCell
                    | Tag::MetadataBlock(_)
                    | Tag::DefinitionList
                    | Tag::DefinitionListTitle => {}
                },
                Event::End(tag) => match tag {
                    TagEnd::Paragraph => document.newlines(2),
                    TagEnd::Heading(_) => {
                        // ...and only its own (taller) line below, so the title
                        // sits with the content it introduces.
                        document.newlines(1);
                        style.heading = None;
                    }
                    TagEnd::Item => {
                        if let Some(pending) = pending_item.take() {
                            document.push_plain(pending);
                        }
                        document.newlines(1);
                    }
                    TagEnd::CodeBlock => {
                        document.newlines(2);
                        style.code = false;
                    }
                    TagEnd::BlockQuote(_) => {
                        document.newlines(2);
                    }
                    TagEnd::Strong => style.strong = false,
                    TagEnd::Emphasis => style.emphasis = false,
                    TagEnd::Strikethrough => style.strikethrough = false,
                    TagEnd::Link | TagEnd::Image => style.link = None,
                    TagEnd::List(_) => {
                        lists.pop();
                        // A finished top-level list is a block: leave a gap after it.
                        document.newlines(if lists.is_empty() { 2 } else { 1 });
                    }
                    TagEnd::FootnoteDefinition
                    | TagEnd::DefinitionListDefinition
                    | TagEnd::DefinitionListTitle => document.newlines(1),
                    TagEnd::HtmlBlock
                    | TagEnd::Table
                    | TagEnd::TableHead
                    | TagEnd::TableRow
                    | TagEnd::TableCell
                    | TagEnd::MetadataBlock(_)
                    | TagEnd::DefinitionList => {}
                },
                Event::Text(value) => {
                    if let Some(pending) = pending_item.take() {
                        document.push_plain(pending);
                    }
                    document.push(value.into_string(), &style);
                }
                Event::Code(value) => {
                    if let Some(pending) = pending_item.take() {
                        document.push_plain(pending);
                    }
                    let mut inline = style.clone();
                    inline.code = true;
                    document.push(value.into_string(), &inline);
                }
                Event::InlineMath(value) => document.push(format!("${value}$"), &style),
                Event::DisplayMath(value) => {
                    document.push(format!("$${value}$$"), &style);
                    document.newlines(2);
                }
                Event::Html(value) | Event::InlineHtml(value) => {
                    document.push(value.into_string(), &style);
                }
                Event::FootnoteReference(label) => {
                    document.push_muted(format!("[{label}]"));
                }
                // Like Obsidian: a single newline in the source is a line break.
                Event::SoftBreak => document.push_plain("\n"),
                Event::HardBreak => document.newlines(1),
                Event::Rule => {
                    document.push_muted("────────────────────────────────");
                    document.newlines(2);
                }
                Event::TaskListMarker(done) => {
                    // Replace the deferred bullet with its indentation + a checkbox.
                    if let Some(pending) = pending_item.take() {
                        let indent = pending
                            .chars()
                            .take_while(|c| c.is_whitespace())
                            .collect::<String>();
                        document.push_plain(indent);
                    }
                    document.push_muted(if done { "[x] " } else { "[ ] " });
                }
            }
        }

        if document.spans.is_empty() {
            document.push_muted("Empty note.");
        }
        document
    }

    pub fn view(&self, query: &str) -> Element<'static, String> {
        let query = query.trim();

        // `iced_selection` positions the selection using a single line height per
        // widget, so mixing heading sizes (27/23/20px) with body text (14px) in
        // one `rich_text` drifts the highlight away from the cursor. Group spans
        // into runs of a uniform size and render each run as its own widget, so
        // every widget keeps one line height and the selection stays aligned.
        let mut blocks = column![].width(Fill).spacing(0);
        let mut index = 0;
        while index < self.spans.len() {
            let level = self.spans[index].heading;
            let mut end = index + 1;
            while end < self.spans.len() && self.spans[end].heading == level {
                end += 1;
            }
            let spans = self.spans[index..end]
                .iter()
                .flat_map(|source| styled_spans(source, query))
                .collect::<Vec<_>>();
            let base_size = level.map(heading_size).unwrap_or(14.0);
            blocks = blocks.push(
                rich_text(spans)
                    .on_link_click(|url| url)
                    .size(base_size)
                    .line_height(1.55)
                    .width(Fill)
                    // Match the editor's amber selection; the default theme colour
                    // is nearly invisible on the dark preview background.
                    .style(|_| iced_selection::text::Style {
                        color: None,
                        selection: Color::from_rgba(1.0, 0.78, 0.60, 0.42),
                    }),
            );
            index = end;
        }
        blocks.into()
    }

    fn push(&mut self, text: impl Into<String>, style: &SpanStyle) {
        let text = text.into();
        if text.is_empty() {
            return;
        }
        self.spans.push(PreviewSpan {
            text,
            heading: style.heading,
            strong: style.strong,
            emphasis: style.emphasis,
            strikethrough: style.strikethrough,
            code: style.code,
            mono: style.mono,
            link: style.link.clone(),
            muted: style.muted,
        });
    }

    fn push_plain(&mut self, text: impl Into<String>) {
        self.push(text, &SpanStyle::default());
    }

    /// Renders a table as aligned monospace columns. Long cells wrap inside
    /// their own column (word-wise) instead of spilling under the next one, so
    /// the frame stays intact at any preview width.
    fn push_table(&mut self, data: &TableData) {
        let columns = data
            .header
            .len()
            .max(data.rows.iter().map(Vec::len).max().unwrap_or(0));
        if columns == 0 {
            return;
        }
        let mut widths = vec![0usize; columns];
        let mut measure = |cells: &[String]| {
            for (index, cell) in cells.iter().enumerate() {
                widths[index] = widths[index].max(cell.chars().count());
            }
        };
        measure(&data.header);
        for row in &data.rows {
            measure(row);
        }
        // Keep the grid within ~TABLE_BUDGET characters: shrink the widest
        // columns first (never below MIN_COLUMN) so short columns stay intact.
        let frame = 3 * columns + 1;
        while widths.iter().sum::<usize>() + frame > TABLE_BUDGET {
            let (index, &widest) = widths
                .iter()
                .enumerate()
                .max_by_key(|(_, width)| **width)
                .expect("at least one column");
            if widest <= MIN_COLUMN {
                break;
            }
            widths[index] = widest - 1;
        }

        let mono = SpanStyle {
            mono: true,
            ..SpanStyle::default()
        };
        let muted_mono = SpanStyle {
            mono: true,
            muted: true,
            ..SpanStyle::default()
        };

        // Horizontal border such as `├─────┼─────┤`, reused for top/middle/bottom.
        let border = |left: &str, mid: &str, right: &str| {
            let segments = widths
                .iter()
                .map(|width| "─".repeat(width + 2))
                .collect::<Vec<_>>()
                .join(mid);
            format!("{left}{segments}{right}")
        };
        let has_header = !data.header.iter().all(|cell| cell.trim().is_empty());

        // Blank line before the framed table so it reads as its own block.
        self.newlines(2);
        self.push(border("┌", "┬", "┐"), &muted_mono);
        self.push_plain("\n");
        if has_header {
            let header = SpanStyle {
                strong: true,
                ..mono.clone()
            };
            self.push_row(&data.header, &widths, &header, &muted_mono);
            self.push(border("├", "┼", "┤"), &muted_mono);
            self.push_plain("\n");
        }
        for (index, row) in data.rows.iter().enumerate() {
            if index > 0 {
                // A light rule between rows keeps wrapped rows readable.
                self.push(border("├", "┼", "┤"), &muted_mono);
                self.push_plain("\n");
            }
            self.push_row(row, &widths, &mono, &muted_mono);
        }
        self.push(border("└", "┴", "┘"), &muted_mono);
        self.newlines(2);
    }

    /// Emits one framed table row, wrapping each cell to its column width so a
    /// row may span several visual lines: `│ col │ col │`.
    fn push_row(
        &mut self,
        cells: &[String],
        widths: &[usize],
        cell_style: &SpanStyle,
        frame: &SpanStyle,
    ) {
        let wrapped: Vec<Vec<String>> = widths
            .iter()
            .enumerate()
            .map(|(index, &width)| wrap_cell(cells.get(index).map_or("", String::as_str), width))
            .collect();
        let height = wrapped.iter().map(Vec::len).max().unwrap_or(1).max(1);
        for line in 0..height {
            self.push("│ ", frame);
            for (index, &width) in widths.iter().enumerate() {
                if index > 0 {
                    self.push(" │ ", frame);
                }
                let part = wrapped[index].get(line).map_or("", String::as_str);
                let gap = width.saturating_sub(part.chars().count());
                self.push(format!("{part}{}", " ".repeat(gap)), cell_style);
            }
            self.push(" │", frame);
            self.push_plain("\n");
        }
    }

    fn push_muted(&mut self, text: impl Into<String>) {
        self.push(
            text,
            &SpanStyle {
                muted: true,
                ..SpanStyle::default()
            },
        );
    }

    fn newlines(&mut self, count: usize) {
        // Nothing to separate at the very top of the document.
        if self.spans.is_empty() {
            return;
        }
        let trailing = self.spans.last().map_or(0, |span| {
            span.text.chars().rev().take_while(|c| *c == '\n').count()
        });
        if trailing < count {
            self.push_plain("\n".repeat(count - trailing));
        }
    }
}

fn styled_spans(source: &PreviewSpan, query: &str) -> Vec<text::Span<'static, String, Font>> {
    let ranges = case_insensitive_ranges(&source.text, query);
    if ranges.is_empty() {
        return vec![styled_span(source.text.clone(), source, false)];
    }

    let mut spans = Vec::with_capacity(ranges.len() * 2 + 1);
    let mut cursor = 0;
    for range in ranges {
        if cursor < range.start {
            spans.push(styled_span(
                source.text[cursor..range.start].to_owned(),
                source,
                false,
            ));
        }
        spans.push(styled_span(
            source.text[range.clone()].to_owned(),
            source,
            true,
        ));
        cursor = range.end;
    }
    if cursor < source.text.len() {
        spans.push(styled_span(source.text[cursor..].to_owned(), source, false));
    }
    spans
}

fn styled_span(
    value: String,
    source: &PreviewSpan,
    highlighted: bool,
) -> text::Span<'static, String, Font> {
    let mut font = if source.code || source.mono {
        Font::MONOSPACE
    } else {
        Font::DEFAULT
    };
    font.weight = if source.strong || source.heading.is_some() {
        font::Weight::Bold
    } else {
        font::Weight::Normal
    };
    font.style = if source.emphasis {
        font::Style::Italic
    } else {
        font::Style::Normal
    };

    let mut result = span(value)
        .font(font)
        .color(if source.link.is_some() {
            INDIGO_LIGHT
        } else if source.muted {
            MUTED
        } else {
            TEXT
        })
        .strikethrough(source.strikethrough);
    if let Some(level) = source.heading {
        result = result.size(heading_size(level));
    }
    if source.code {
        result = result.background(CODE_BACKGROUND).padding([1, 3]);
    }
    if highlighted {
        result = result.background(MATCH_BACKGROUND);
    }
    if let Some(link) = &source.link {
        result = result.link(link.clone()).underline(true);
    }
    if source.text.trim().is_empty() {
        result = result.color(DIM);
    }
    result
}

/// Bullet glyph per nesting depth so sub-items read as sub-items.
fn bullet(depth: usize) -> &'static str {
    match depth % 3 {
        0 => "•  ",
        1 => "◦  ",
        _ => "▪  ",
    }
}

fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// Upper bound, in characters, for a table's total width (frame included).
/// Wider tables wrap their longest columns; ~80 fits a split preview pane.
const TABLE_BUDGET: usize = 80;
/// A column is never squeezed narrower than this when fitting the budget.
const MIN_COLUMN: usize = 12;

/// Word-wraps a cell to `width` characters (hard-splitting overlong words).
fn wrap_cell(cell: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in cell.split_whitespace() {
        let mut word: Vec<char> = word.chars().collect();
        loop {
            let used = current.chars().count();
            let needed = if used == 0 {
                word.len()
            } else {
                used + 1 + word.len()
            };
            if needed <= width {
                if used > 0 {
                    current.push(' ');
                }
                current.extend(word.iter());
                break;
            }
            if used > 0 {
                lines.push(std::mem::take(&mut current));
                continue;
            }
            // A single word longer than the column: split it.
            let rest = word.split_off(width);
            lines.push(word.iter().collect());
            word = rest;
        }
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

/// Font size, in pixels, used for each heading level in the preview.
fn heading_size(level: u8) -> f32 {
    match level {
        1 => 27.0,
        2 => 23.0,
        3 => 20.0,
        4 => 17.0,
        _ => 15.0,
    }
}

#[cfg(test)]
mod tests {
    use super::Document;

    #[test]
    fn keeps_a_table_in_one_selectable_document() {
        let document = Document::parse("| A | B |\n|---|---|\n| one | two |");
        let text = document
            .spans
            .iter()
            .map(|span| span.text.as_str())
            .collect::<String>();
        assert!(text.contains("A"));
        assert!(text.contains("│"));
        assert!(text.contains("one"));
        assert!(text.contains("two"));
    }

    #[test]
    fn long_table_cells_wrap_inside_their_column() {
        let long = "Enviar a lista de clientes da VR Software, para viabilizar a análise conjunta com o time";
        let document = Document::parse(&format!(
            "| Responsável | Ação |\n|---|---|\n| Lucas Raduy | {long} |"
        ));
        let text = document
            .spans
            .iter()
            .map(|span| span.text.as_str())
            .collect::<String>();
        let rows: Vec<&str> = text.lines().filter(|l| l.starts_with('│')).collect();
        // The long cell spans several lines, every line keeps the full frame.
        assert!(rows.len() >= 3, "{text}");
        let width = rows[0].chars().count();
        assert!(width <= super::TABLE_BUDGET);
        for row in &rows {
            assert_eq!(row.chars().count(), width, "{row}");
            assert!(row.ends_with('│'));
        }
    }

    #[test]
    fn table_header_and_rows_sit_on_their_own_lines_and_align() {
        let document =
            Document::parse("| Key | Value |\n|---|---|\n| Hub | https://x |\n| Front | abc |");
        let text = document
            .spans
            .iter()
            .map(|span| span.text.as_str())
            .collect::<String>();
        let lines: Vec<&str> = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        // Header and the two body rows each own a line.
        assert!(
            lines
                .iter()
                .any(|line| line.contains("Key") && line.contains("Value"))
        );
        assert!(lines.iter().any(|line| line.contains("Hub")));
        assert!(lines.iter().any(|line| line.contains("Front")));
        // The header must not be glued to the first body row.
        assert!(
            !lines
                .iter()
                .any(|line| line.contains("Key") && line.contains("Hub"))
        );
        // Columns are padded so the frame lines up across rows.
        let hub = lines.iter().find(|line| line.contains("Hub")).unwrap();
        let front = lines.iter().find(|line| line.contains("Front")).unwrap();
        assert_eq!(hub.find('│'), front.find('│'));
        // The grid is framed with box-drawing borders.
        assert!(text.contains('┌') && text.contains('┐') && text.contains('└'));
    }

    #[test]
    fn keeps_paragraphs_in_the_same_document() {
        let document = Document::parse("First paragraph.\n\nSecond paragraph.");
        let text = document
            .spans
            .iter()
            .map(|span| span.text.as_str())
            .collect::<String>();
        assert!(text.contains("First paragraph.\n\nSecond paragraph."));
    }

    fn plain(markdown: &str) -> String {
        Document::parse(markdown)
            .spans
            .iter()
            .map(|span| span.text.as_str())
            .collect()
    }

    #[test]
    fn nested_lists_and_single_newlines_keep_their_own_lines() {
        let text = plain(
            "# Telefones\n\n- Ingestão\n    - Ver outros\nP3e - Check\nP4 - Mailbox\n- Linkedin\n    - 321k\n    - 174k\n",
        );
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(lines[0], "Telefones");
        assert!(lines[1].starts_with("•") && lines[1].contains("Ingestão"));
        // The sub-item sits on its own, indented line with a different bullet.
        assert!(lines[2].contains("◦") && lines[2].contains("Ver outros"));
        assert!(lines[2].starts_with('\u{2003}'));
        // Lazy continuation lines are not glued onto the item.
        assert!(lines.iter().any(|l| l.trim() == "P3e - Check"));
        assert!(lines.iter().any(|l| l.trim() == "P4 - Mailbox"));
        assert!(
            lines
                .iter()
                .any(|l| l.contains("•") && l.contains("Linkedin"))
        );
        assert!(lines.iter().any(|l| l.contains("◦") && l.contains("174k")));
        assert!(!text.starts_with('\n'));
    }
}
