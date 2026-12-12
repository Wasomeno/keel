//! Code highlighting. Syntect grammars give scopes; scopes map onto the six
//! paint roles of [`keel_theme::SyntaxPaintMap`], so every theme colors code
//! the same way. Markdown parses in the background. Editors cache syntax between edits.

use std::ops::Range;
use std::sync::LazyLock;

use gpui_base::input::{InputEdit, Rope, RopeExt as _};
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};

/// A paint role for a run of code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntaxKind {
    Keyword,
    String,
    Comment,
    Number,
    Function,
    Type,
}

/// Highlighted runs, by byte range into the block's content.
pub type Spans = Vec<(Range<usize>, SyntaxKind)>;

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(SyntaxSet::load_defaults_newlines);

/// Blocks larger than this paint plain: highlighting is a nicety, not worth a stall.
const MAX_BYTES: usize = 64 * 1024;

fn syntax_for(language: Option<&str>) -> Option<&'static SyntaxReference> {
    let lang = language?.trim().to_ascii_lowercase();
    let lang = match lang.as_str() {
        "" => return None,
        "ts" | "tsx" | "typescript" => "js",
        "sh" | "shell" | "zsh" | "console" => "bash",
        "py" => "python",
        "rs" => "rust",
        "yml" => "yaml",
        "md" => "markdown",
        other => other,
    };
    SYNTAXES
        .find_syntax_by_token(lang)
        .filter(|syntax| syntax.name != "Plain Text")
}

/// The most specific scope on the stack decides the paint role.
fn classify(stack: &ScopeStack) -> Option<SyntaxKind> {
    stack
        .as_slice()
        .iter()
        .rev()
        .find_map(|scope| kind_of(*scope))
}

fn kind_of(scope: Scope) -> Option<SyntaxKind> {
    let name = scope.build_string();
    let is = |prefix: &str| name.starts_with(prefix);
    if is("comment") {
        Some(SyntaxKind::Comment)
    } else if is("string") || is("constant.character") {
        Some(SyntaxKind::String)
    } else if is("constant.numeric") || is("constant.language") {
        Some(SyntaxKind::Number)
    } else if is("entity.name.function") || is("support.function") || is("meta.function-call") {
        Some(SyntaxKind::Function)
    } else if is("entity.name.type")
        || is("entity.name.class")
        || is("support.type")
        || is("support.class")
        || is("storage.type")
    {
        Some(SyntaxKind::Type)
    } else if is("keyword") || is("storage") {
        Some(SyntaxKind::Keyword)
    } else {
        None
    }
}

/// Highlight `code` written in `language` (a fence info string).
/// Unknown languages and oversized blocks return no spans.
pub fn highlight(code: &str, language: Option<&str>) -> Spans {
    let Some(syntax) = syntax_for(language) else {
        return Vec::new();
    };
    if code.len() > MAX_BYTES {
        return Vec::new();
    }
    let mut spans = Vec::new();
    let _ = parse_runs(
        code,
        &mut ParseState::new(syntax),
        &mut ScopeStack::new(),
        &mut spans,
    );
    spans
}

fn parse_runs(
    code: &str,
    state: &mut ParseState,
    stack: &mut ScopeStack,
    spans: &mut Spans,
) -> Option<()> {
    let mut line_start = 0;
    for line in code.split_inclusive('\n') {
        let ops = state.parse_line(line, &SYNTAXES).ok()?;
        let mut cursor = 0;
        for (offset, op) in ops.into_iter().chain(std::iter::once((
            line.len(),
            syntect::parsing::ScopeStackOp::Noop,
        ))) {
            if offset > cursor
                && let Some(kind) = classify(stack)
            {
                push(spans, line_start + cursor..line_start + offset, kind);
            }
            cursor = offset;
            let _ = stack.apply(&op);
        }
        line_start += line.len();
    }
    Some(())
}

/// A language's display name for a file extension ("JSON", "Rust").
pub fn language_name(ext: &str) -> Option<&'static str> {
    syntax_for(Some(ext)).map(|s| s.name.as_str())
}

/// The file editor's highlighter: the same grammars and paint roles as code
/// blocks, so a file reads the same in the editor, the diff and the chat.
pub struct EditorHighlighter {
    language: gpui::SharedString,
    syntax: &'static SyntaxReference,
    blocks: Vec<SyntaxBlock>,
}

/// Snapshot at a line boundary. Relative runs let an edit shift the suffix
/// without visiting every token in it.
struct SyntaxBlock {
    row: usize,
    start: usize,
    state: ParseState,
    stack: ScopeStack,
    runs: Spans,
}

const BLOCK_LINES: usize = 16;

/// Bound initial parse time and cache size for large files.
const EDITOR_MAX_BYTES: usize = 256 * 1024;

impl EditorHighlighter {
    /// For a file extension or language name; None when there's no grammar.
    pub fn new(language: &str) -> Option<Self> {
        Some(Self {
            language: language.to_string().into(),
            syntax: syntax_for(Some(language))?,
            blocks: Vec::new(),
        })
    }

    fn reparse(&mut self, edit: Option<InputEdit>, text: &Rope) {
        if text.len() == 0 || text.len() > EDITOR_MAX_BYTES {
            self.blocks.clear();
            return;
        }

        // Keep the prefix, restart at the block containing the edit, and
        // align old checkpoints strictly beyond the last affected line.
        let mut row = 0;
        let mut state = ParseState::new(self.syntax);
        let mut stack = ScopeStack::new();
        let mut suffix = Vec::new();
        if let Some(edit) = edit
            && !self.blocks.is_empty()
        {
            let first = self.blocks.partition_point(|b| b.start <= edit.start_byte) - 1;
            let restart = &self.blocks[first];
            row = restart.row;
            state = restart.state.clone();
            stack = restart.stack.clone();
            let after = self
                .blocks
                .partition_point(|b| b.start <= edit.old_end_byte);
            suffix = self.blocks.split_off(after);
            self.blocks.truncate(first);
            for block in &mut suffix {
                block.row = block.row - edit.old_end_position.row + edit.new_end_position.row;
                block.start = block.start - edit.old_end_byte + edit.new_end_byte;
            }
        } else {
            self.blocks.clear();
        }

        let mut remaining = suffix.into_iter().peekable();
        let mut start = text.line_start_offset(row);
        while start < text.len() {
            if let Some(next) = remaining.peek()
                && next.row == row
            {
                if next.state == state && next.stack == stack {
                    self.blocks.extend(remaining);
                    return;
                }
                remaining.next();
            }
            // Avoid accumulating tiny blocks after repeated newline edits.
            while remaining
                .peek()
                .is_some_and(|b| b.row < row + BLOCK_LINES / 2)
            {
                remaining.next();
            }
            let end_row = remaining
                .peek()
                .map_or(row + BLOCK_LINES, |b| b.row.min(row + BLOCK_LINES));
            let end = text.line_start_offset(end_row);
            let mut block = SyntaxBlock {
                row,
                start,
                state: state.clone(),
                stack: stack.clone(),
                runs: Vec::new(),
            };
            let slice = text.slice(start..end);
            let code = std::borrow::Cow::<str>::from(slice);
            if parse_runs(&code, &mut state, &mut stack, &mut block.runs).is_none() {
                self.blocks.clear();
                return;
            }
            self.blocks.push(block);
            start = end;
            row = end_row;
        }
    }

    fn runs_in(
        &self,
        range: Range<usize>,
    ) -> impl Iterator<Item = (Range<usize>, SyntaxKind)> + '_ {
        let first = self
            .blocks
            .partition_point(|b| b.start <= range.start)
            .saturating_sub(1);
        self.blocks[first..]
            .iter()
            .take_while(move |b| b.start < range.end)
            .flat_map(move |b| {
                let from = range.start.saturating_sub(b.start);
                let first = b.runs.partition_point(|(r, _)| r.end <= from);
                b.runs[first..]
                    .iter()
                    .map(move |(r, kind)| (b.start + r.start..b.start + r.end, *kind))
            })
            .take_while(move |(r, _)| r.start < range.end)
    }

    /// Install on `editor`, for `path`'s language.
    pub fn attach(
        editor: &mut gpui_base::input::EditorState,
        cx: &mut gpui::Context<gpui_base::input::EditorState>,
    ) {
        let factory: gpui_base::input::InputHighlighterFactory = std::rc::Rc::new(|lang: &str| {
            Self::new(lang).map(|h| Box::new(h) as Box<dyn gpui_base::input::InputHighlighter>)
        });
        editor.set_highlighter_factory(factory, cx);
    }
}

impl gpui_base::input::InputHighlighter for EditorHighlighter {
    fn language(&self) -> gpui::SharedString {
        self.language.clone()
    }

    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &gpui_base::input::Rope,
        _folding: bool,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<gpui_base::input::EditorState>,
    ) {
        self.reparse(edit, text);
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn gpui_base::input::HighlightStyleResolver,
    ) -> Vec<(Range<usize>, gpui::HighlightStyle)> {
        // Resolve each role once per viewport. The next paint can use a new theme.
        let mut styles = [None; SyntaxKind::Type as usize + 1];
        let (mut out, mut cursor) = (Vec::new(), range.start);
        for (r, kind) in self.runs_in(range.clone()) {
            let (a, b) = (r.start.max(cursor), r.end.min(range.end));
            if a >= b {
                continue;
            }
            if cursor < a {
                out.push((cursor..a, gpui::HighlightStyle::default()));
            }
            let style = styles[kind as usize]
                .get_or_insert_with(|| resolver.style(kind_name(kind)).unwrap_or_default());
            out.push((a..b, *style));
            cursor = b;
        }
        if cursor < range.end {
            out.push((cursor..range.end, gpui::HighlightStyle::default()));
        }
        out
    }

    fn fold_ranges(&self, _: &gpui_base::input::Rope) -> Vec<gpui_base::input::FoldRange> {
        Vec::new()
    }
}

fn kind_name(kind: SyntaxKind) -> &'static str {
    match kind {
        SyntaxKind::Keyword => "keyword",
        SyntaxKind::String => "string",
        SyntaxKind::Comment => "comment",
        SyntaxKind::Number => "number",
        SyntaxKind::Function => "function",
        SyntaxKind::Type => "type",
    }
}

/// Paint roles to a theme's syntax colours, for the editor.
pub struct EditorPaint(pub keel_theme::SyntaxPaintMap);

impl gpui_base::input::HighlightStyleResolver for EditorPaint {
    fn style(&self, name: &str) -> Option<gpui::HighlightStyle> {
        let p = &self.0;
        let color = match name {
            "keyword" => p.keyword,
            "string" => p.string,
            "comment" => p.comment,
            "number" => p.number,
            "function" => p.function,
            "type" => p.type_name,
            _ => return None,
        };
        Some(gpui::HighlightStyle {
            color: Some(crate::style::c(color << 8 | 0xFF)),
            font_style: (name == "comment").then_some(gpui::FontStyle::Italic),
            ..Default::default()
        })
    }
}

/// Append, merging with the previous run when it continues it.
fn push(spans: &mut Spans, range: Range<usize>, kind: SyntaxKind) {
    if let Some((last, last_kind)) = spans.last_mut()
        && *last_kind == kind
        && last.end == range.start
    {
        last.end = range.end;
        return;
    }
    spans.push((range, kind));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn kinds<'a>(code: &'a str, spans: &Spans) -> Vec<(&'a str, SyntaxKind)> {
        spans.iter().map(|(r, k)| (&code[r.clone()], *k)).collect()
    }

    fn replace(
        editor: &mut EditorHighlighter,
        code: &mut String,
        range: Range<usize>,
        insert: &str,
    ) -> (Duration, Duration) {
        let old = Rope::from(code.as_str());
        let mut text = old.clone();
        text.replace(range.clone(), insert);
        code.replace_range(range.clone(), insert);
        let new_end = range.start + insert.len();
        let edit = InputEdit {
            start_byte: range.start,
            old_end_byte: range.end,
            new_end_byte: new_end,
            start_position: old.offset_to_point(range.start),
            old_end_position: old.offset_to_point(range.end),
            new_end_position: text.offset_to_point(new_end),
        };
        let timer = Instant::now();
        editor.reparse(Some(edit), &text);
        let incremental = timer.elapsed();
        let timer = Instant::now();
        let expected = highlight(code, Some("js"));
        let full = timer.elapsed();

        // Merge runs split at cache boundaries before comparing with a single pass.
        let mut runs = Vec::new();
        for (range, kind) in editor.runs_in(0..text.len()) {
            push(&mut runs, range, kind);
        }
        assert_eq!(runs, expected);
        (incremental, full)
    }

    #[test]
    fn local_edit_reuses_distant_blocks() {
        let mut editor = EditorHighlighter::new("js").unwrap();
        let mut code = "const value = 42;\n".repeat(512);
        editor.reparse(None, &Rope::from(code.as_str()));
        let last = editor.blocks.last().unwrap().runs.as_ptr();
        let at = editor.blocks[1].start + "const value = ".len();
        replace(&mut editor, &mut code, at..at + 2, "123");
        assert_eq!(editor.blocks.last().unwrap().runs.as_ptr(), last);
    }

    #[test]
    fn incremental_edits_match_full_parse_across_line_boundaries() {
        let mut editor = EditorHighlighter::new("js").unwrap();
        let mut code = "const value = '✓';\r\n".repeat(96);
        editor.reparse(None, &Rope::from(code.as_str()));
        let at = editor.blocks[1].start;
        replace(&mut editor, &mut code, at..at, "/* café\n");
        let close = editor.blocks[3].start;
        replace(&mut editor, &mut code, close..close, "*/\n");
        replace(&mut editor, &mut code, at..close + 3, "// ✓\n");
        let end = code.len();
        replace(&mut editor, &mut code, end..end, "let x = 2;");
        let end = code.len();
        replace(&mut editor, &mut code, 0..end, "");
        replace(&mut editor, &mut code, 0..0, "const a = 1;");
    }

    #[test]
    fn highlighting_recovers_after_crossing_size_limit() {
        let mut editor = EditorHighlighter::new("js").unwrap();
        let mut code = "const n = 42;".to_owned();
        editor.reparse(None, &Rope::from(code.as_str()));
        replace(&mut editor, &mut code, 0..0, &" ".repeat(EDITOR_MAX_BYTES));
        assert!(editor.blocks.is_empty());
        replace(&mut editor, &mut code, 0..EDITOR_MAX_BYTES, "");
        assert!(!editor.blocks.is_empty());
    }

    #[test]
    fn visible_styles_cover_partial_blocks_and_resolve_each_role_once() {
        use gpui_base::input::{HighlightStyleResolver, InputHighlighter};
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Counter(AtomicUsize);
        impl HighlightStyleResolver for Counter {
            fn style(&self, _: &str) -> Option<gpui::HighlightStyle> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Some(gpui::HighlightStyle::default())
            }
        }

        let mut editor = EditorHighlighter::new("js").unwrap();
        let code = "const n = 42;\n".repeat(80);
        editor.reparse(None, &Rope::from(code.as_str()));
        let range = editor.blocks[1].start + 2..editor.blocks[3].start + 3;
        let resolver = Counter(AtomicUsize::new(0));
        let styles = editor.styles(&range, &resolver);
        assert_eq!(styles.first().unwrap().0.start, range.start);
        assert_eq!(styles.last().unwrap().0.end, range.end);
        assert!(styles.windows(2).all(|w| w[0].0.end == w[1].0.start));
        assert!((1..=6).contains(&resolver.0.load(Ordering::Relaxed)));
    }

    #[test]
    #[ignore = "manual timing of the editor highlighter on website/app.js"]
    fn time_javascript_edits() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../website/app.js");
        let mut code = std::fs::read_to_string(path).unwrap();
        let mut editor = EditorHighlighter::new("js").unwrap();
        let text = Rope::from(code.as_str());
        editor.reparse(None, &text);
        let at = text.line_start_offset(19);
        let mut incremental = Duration::ZERO;
        let mut full = Duration::ZERO;
        for i in 0..40 {
            let (end, insert) = if i % 2 == 0 { (at, " ") } else { (at + 1, "") };
            let (local_time, full_time) = replace(&mut editor, &mut code, at..end, insert);
            incremental += local_time;
            full += full_time;
        }
        eprintln!(
            "Mean syntax time per edit: full {:?}, incremental {:?}",
            full / 40,
            incremental / 40
        );
    }

    #[test]
    fn rust_keywords_strings_comments_and_numbers() {
        let code = "// hi\nfn main() { let x = \"s\"; 42 }\n";
        let spans = highlight(code, Some("rust"));
        let got = kinds(code, &spans);
        assert!(
            got.iter()
                .any(|(t, k)| t.contains("// hi") && *k == SyntaxKind::Comment),
            "{got:?}"
        );
        assert!(
            got.contains(&("fn", SyntaxKind::Keyword))
                || got
                    .iter()
                    .any(|(t, k)| *t == "fn" && *k == SyntaxKind::Type),
            "{got:?}"
        );
        assert!(
            got.iter()
                .any(|(t, k)| t.contains("\"s\"") && *k == SyntaxKind::String),
            "{got:?}"
        );
        assert!(got.contains(&("42", SyntaxKind::Number)), "{got:?}");
        assert!(
            got.iter()
                .any(|(t, k)| *t == "main" && *k == SyntaxKind::Function),
            "{got:?}"
        );
    }

    #[test]
    fn aliases_unknown_languages_and_char_boundaries() {
        assert!(!highlight("const a = 1;", Some("ts")).is_empty());
        assert!(!highlight("echo hi # c", Some("sh")).is_empty());
        assert!(highlight("whatever", Some("no-such-lang")).is_empty());
        assert!(highlight("whatever", None).is_empty());
        assert!(
            EditorHighlighter::new("json").is_some()
                && EditorHighlighter::new("rs").is_some()
                && EditorHighlighter::new("tsx").is_some()
        );
        let code = "s = \"héllo — ✓\"\n";
        for (range, _) in highlight(code, Some("python")) {
            assert!(code.is_char_boundary(range.start) && code.is_char_boundary(range.end));
        }
    }
}
