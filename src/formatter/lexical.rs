//! A small PostgreSQL-aware scanner over formatted SQL text.
//!
//! Several formatting passes rewrite whitespace by scanning text rather than
//! the CST. They must not touch the inside of a string literal, whose spacing
//! is data, nor the inside of a comment, whose terminating newline is
//! load-bearing. This module gives those passes one shared notion of where
//! such a span starts and ends.

use std::collections::{BTreeMap, HashMap};

/// What a scanned span is, so a caller can treat literals and comments
/// differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Span {
    /// A string constant: `'...'`, `E'...'` or `$tag$...$tag$`.
    Literal,
    /// A `-- ...` comment, ending before its terminating newline.
    LineComment,
    /// A `/* ... */` comment.
    BlockComment,
    /// A quoted identifier, `"..."`, whose spacing is part of the name.
    Identifier,
}

/// The span starting at `chars[i]`, with the index just past its end.
///
/// Returns `None` when no literal or comment starts there. An unterminated
/// span ends at the end of the input.
pub(crate) fn scan(chars: &[char], i: usize) -> Option<(Span, usize)> {
    match chars.get(i)? {
        '\'' => Some((Span::Literal, quoted_end(chars, i + 1, false))),
        '"' => Some((Span::Identifier, identifier_end(chars, i + 1))),
        'E' | 'e' if chars.get(i + 1) == Some(&'\'') && !continues_identifier(chars, i) => {
            Some((Span::Literal, escape_end(chars, i + 2)))
        }
        '$' if !continues_identifier(chars, i) => {
            dollar_end(chars, i).map(|end| (Span::Literal, end))
        }
        '-' if chars.get(i + 1) == Some(&'-') => {
            let end = chars[i..]
                .iter()
                .position(|c| is_newline(*c))
                .map_or(chars.len(), |p| i + p);
            Some((Span::LineComment, end))
        }
        '/' if chars.get(i + 1) == Some(&'*') => {
            let mut j = i + 2;
            while j + 1 < chars.len() && !(chars[j] == '*' && chars[j + 1] == '/') {
                j += 1;
            }
            Some((Span::BlockComment, chars.len().min(j + 2)))
        }
        _ => None,
    }
}

/// A newline to the PostgreSQL lexer: `newline [\n\r]` in `scan.l`.
fn is_newline(c: char) -> bool {
    matches!(c, '\n' | '\r')
}

/// Whitespace that separates tokens: `space [ \t\n\r\f\v]` in `scan.l`.
/// Other Unicode whitespace, such as U+00A0, is a character of an unquoted
/// identifier, so it must not be collapsed.
pub(crate) fn is_separator(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c' | '\x0b')
}

/// Whether `chars[i]` continues the identifier before it, in which case no
/// literal can start there.
///
/// PostgreSQL allows `$` inside an unquoted identifier, and requires
/// whitespace between an identifier and a following dollar quote — so the `$`
/// in `foo$tag$` opens no literal. An `E` or `e` directly after an identifier
/// character is likewise part of that identifier, not an escape-string prefix.
fn continues_identifier(chars: &[char], i: usize) -> bool {
    i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_' || chars[i - 1] == '$')
}

/// End of a single-quoted constant whose body starts at `i`. A doubled quote
/// is an escaped quote in every form; a backslash escapes the next character
/// only in an `E'...'` string.
fn quoted_end(chars: &[char], mut i: usize, escapes: bool) -> usize {
    while i < chars.len() {
        match chars[i] {
            '\\' if escapes => i += 2,
            '\'' if chars.get(i + 1) == Some(&'\'') => i += 2,
            '\'' => return i + 1,
            _ => i += 1,
        }
    }
    chars.len()
}

/// End of an `E'...'` constant whose body starts at `i`, with the parts that
/// continue it. PostgreSQL joins a constant and a part after a line break
/// into one value, and that part is an escape string too: `\'` in it is an
/// escaped quote, not the end. Scanned alone, the part ends early there.
/// A `--` comment can sit between the parts (`quotecontinue` in `scan.l`).
fn escape_end(chars: &[char], i: usize) -> usize {
    let mut end = quoted_end(chars, i, true);
    loop {
        let mut j = end;
        while j < chars.len() {
            if is_separator(chars[j]) {
                j += 1;
            } else if chars[j] == '-' && chars.get(j + 1) == Some(&'-') {
                while j < chars.len() && !is_newline(chars[j]) {
                    j += 1;
                }
            } else {
                break;
            }
        }
        if chars.get(j) != Some(&'\'') || !chars[end..j].iter().any(|c| is_newline(*c)) {
            return end;
        }
        end = quoted_end(chars, j + 1, true);
    }
}

/// End of a quoted identifier whose body starts at `i`. A doubled quote is an
/// escaped quote.
fn identifier_end(chars: &[char], mut i: usize) -> usize {
    while i < chars.len() {
        match chars[i] {
            '"' if chars.get(i + 1) == Some(&'"') => i += 2,
            '"' => return i + 1,
            _ => i += 1,
        }
    }
    chars.len()
}

/// Collapse whitespace runs to a single space and trim, with two exceptions:
/// a run that contains a newline and sits between two string constants is
/// kept as a newline, and so is the newline that terminates a `--` comment.
/// String constants, quoted identifiers and comments are copied verbatim.
///
/// PostgreSQL concatenates two string constants only when a line break
/// separates them; on one line the adjacency is a syntax error. Collapsing
/// that newline turns `SELECT 'foo'\n'bar'` into invalid SQL. Collapsing the
/// newline after a `--` comment is worse: the comment then swallows the rest
/// of the statement.
pub(crate) fn collapse_whitespace(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut after_line_comment = false;
    while i < chars.len() {
        let c = chars[i];
        if let Some((span, end)) = scan(&chars, i) {
            out.extend(&chars[i..end]);
            after_line_comment = span == Span::LineComment;
            i = end;
            continue;
        }
        if is_separator(c) {
            let mut j = i;
            let mut saw_newline = false;
            while j < chars.len() && is_separator(chars[j]) {
                saw_newline |= is_newline(chars[j]);
                j += 1;
            }
            let between_literals =
                saw_newline && out.ends_with('\'') && j < chars.len() && chars[j] == '\'';
            if !out.is_empty() && j < chars.len() {
                out.push(if between_literals || (saw_newline && after_line_comment) {
                    '\n'
                } else {
                    ' '
                });
            }
            after_line_comment = false;
            i = j;
            continue;
        }
        out.push(c);
        after_line_comment = false;
        i += 1;
    }
    out
}

/// Apply [`collapse_whitespace`] to each line of `text`, but keep the
/// indentation of each line. Only a newline outside every constant and
/// comment starts a line, so the lines of a multi-line constant stay as
/// they are.
pub(crate) fn collapse_lines(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut lines = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < chars.len() {
        if let Some((_, end)) = scan(&chars, i) {
            i = end;
        } else if chars[i] == '\n' {
            lines.push(&chars[start..i]);
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    lines.push(&chars[start..]);
    lines
        .into_iter()
        .map(|line| {
            let leading = line.iter().take_while(|c| c.is_whitespace()).count();
            let prefix: String = line[..leading].iter().collect();
            let rest: String = line[leading..].iter().collect();
            prefix + &collapse_whitespace(&rest)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `text` with each comment replaced by a space. Literals and quoted
/// identifiers are copied verbatim.
///
/// Use this before embedding source text that layout can re-indent:
/// `Formatter::restore_comments` then places each comment again. A comment
/// left in the text and changed by the indent no longer matches its source,
/// so it was inserted a second time.
pub(crate) fn strip_comments(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        match scan(&chars, i) {
            Some((Span::LineComment | Span::BlockComment, end)) => {
                out.push(' ');
                i = end;
            }
            Some((_, end)) => {
                out.extend(&chars[i..end]);
                i = end;
            }
            None => {
                out.push(chars[i]);
                i += 1;
            }
        }
    }
    out
}

/// Put back the original spelling of every string constant and quoted
/// identifier in `output` whose text differs from one in `source` only in
/// whitespace.
///
/// Layout code indents formatted text line by line, and a line that
/// continues a multi-line literal is indented with the rest, which changes
/// the literal's value -- and changes it again on every pass. Rather than
/// teach each of those sites about literals, this runs once over the result.
/// Literals are matched by content, then by order among those with the same
/// content. One the formatter changed on purpose, beyond whitespace, matches
/// nothing and is left alone. Where the formatter reorders parts of a
/// statement, it must restore each part before the reorder, as river-style
/// CREATE TABLE does: otherwise two literals that differ only in whitespace
/// can be paired wrongly when layout also changed one of them. Routine bodies
/// (`AS $$...$$`) are excluded: their re-indentation is deliberate and
/// decided where the body is rendered. See
/// https://github.com/gmr/libpgfmt/issues/57 and
/// https://github.com/gmr/libpgfmt/issues/84.
pub(crate) fn restore_literals(source: &str, output: &str) -> String {
    let key = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let source_chars: Vec<char> = source.chars().collect();
    let originals: Vec<String> = quoted_spans(source)
        .into_iter()
        .map(|(start, end)| source_chars[start..end].iter().collect())
        .collect();
    let chars: Vec<char> = output.chars().collect();
    let spans = quoted_spans(output);
    let texts: Vec<String> = spans
        .iter()
        .map(|&(start, end)| chars[start..end].iter().collect())
        .collect();

    // Group the originals and the output literals by key, each in order.
    let mut groups: HashMap<String, (Vec<usize>, Vec<usize>)> = HashMap::new();
    for (i, original) in originals.iter().enumerate() {
        groups.entry(key(original)).or_default().0.push(i);
    }
    for (i, text) in texts.iter().enumerate() {
        if let Some(group) = groups.get_mut(&key(text)) {
            group.1.push(i);
        }
    }

    // Layout only adds whitespace, so a group whose output literals are the
    // originals over again was not changed, only perhaps reordered: leave it.
    // So is one that gained or lost a literal, which pairing would shift.
    // Otherwise the n-th output literal takes the n-th original, as the
    // formatter keeps literals in source order. Matching exact text first is
    // wrong here: layout can indent a literal until it equals a different
    // one, and the two then swap values.
    let mut replacement: Vec<Option<&str>> = vec![None; spans.len()];
    for (sources, outputs) in groups.values() {
        let mut want: Vec<&str> = sources.iter().map(|&i| originals[i].as_str()).collect();
        let mut have: Vec<&str> = outputs.iter().map(|&i| texts[i].as_str()).collect();
        want.sort_unstable();
        have.sort_unstable();
        if want != have && sources.len() == outputs.len() {
            for (&o, &s) in outputs.iter().zip(sources) {
                replacement[o] = Some(&originals[s]);
            }
        }
    }

    let mut out = String::with_capacity(output.len());
    let mut last = 0;
    for (&(start, end), replacement) in spans.iter().zip(replacement) {
        out.extend(&chars[last..start]);
        match replacement {
            Some(text) => out.push_str(text),
            None => out.extend(&chars[start..end]),
        }
        last = end;
    }
    out.extend(&chars[last..]);
    out
}

/// Character ranges of the single-quoted constants and quoted identifiers in
/// `text`, and of the dollar-quoted constants that are not routine bodies.
/// Comments are skipped.
fn quoted_spans(text: &str) -> Vec<(usize, usize)> {
    let chars: Vec<char> = text.chars().collect();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if let Some((span, end)) = scan(&chars, i) {
            let body = chars[i] == '$' && is_routine_body(&chars, i);
            if matches!(span, Span::Literal | Span::Identifier) && !body {
                spans.push((i, end));
            }
            i = end;
        } else {
            i += 1;
        }
    }
    spans
}

/// Whether the dollar-quoted constant at `chars[i]` is a routine body: the
/// constant after `AS` in CREATE FUNCTION or CREATE PROCEDURE. Only that body
/// is re-indented on purpose, by `format_createfunc_opt_item` in stmt.rs; a
/// new body re-indenter must be added here too. A dollar-quoted constant
/// anywhere else is a value, and layout must not change it.
fn is_routine_body(chars: &[char], i: usize) -> bool {
    let mut end = i;
    while end > 0 && is_separator(chars[end - 1]) {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && chars[start - 1].is_ascii_alphabetic() {
        start -= 1;
    }
    matches!(&chars[start..end], ['a' | 'A', 's' | 'S'])
}

/// Whether moving the lines of `body` around -- re-indenting them, or joining
/// a one-line body onto new lines -- leaves every string constant and quoted
/// identifier in it unchanged.
///
/// It does unless one of them holds a newline, or one is unterminated and so
/// runs to the end. Scanning with a newline appended catches both: an
/// unterminated span swallows it.
pub(crate) fn layout_is_safe(body: &str) -> bool {
    let probe: Vec<char> = format!("{body}\n").chars().collect();
    let mut i = 0;
    while i < probe.len() {
        if let Some((span, end)) = scan(&probe, i) {
            if matches!(span, Span::Literal | Span::Identifier) && probe[i..end].contains(&'\n') {
                return false;
            }
            i = end;
        } else {
            i += 1;
        }
    }
    true
}

/// The comments in `chars`, each with its offset.
fn comments_in(chars: &[char]) -> Vec<(usize, String)> {
    let mut comments = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if let Some((span, end)) = scan(chars, i) {
            if matches!(span, Span::LineComment | Span::BlockComment) {
                let text: String = chars[i..end].iter().collect();
                comments.push((i, text.trim_end().to_string()));
            }
            i = end;
        } else {
            i += 1;
        }
    }
    comments
}

/// Put back the comments of `source` that `output` lost, or `None` when one of
/// them cannot be placed.
///
/// The comments are found with the lexer and not in the syntax tree: in a
/// PL/pgSQL body, an embedded expression is one token that holds its comments.
/// The formatters render the node kinds they know and never see comments, so
/// every one inside a statement was dropped. Each is re-attached to the output
/// line that holds the token it followed in the source: at the end of that
/// line, or below it when the comment has lines of its own. That is the same
/// token, found by counting how many times it occurs before the comment.
/// Words compare case-insensitively, so keyword casing does not matter. When
/// the formatter rewrote that token (`int` to `INTEGER`, say) there is no
/// place to put the comment, and the caller falls back to the statement as
/// written. A comment the output already holds -- a passthrough path kept
/// it -- is left where it is. See https://github.com/gmr/libpgfmt/issues/62.
pub(crate) fn restore_comments(source: &str, output: &str) -> Option<String> {
    let source_chars: Vec<char> = source.chars().collect();
    let comments = comments_in(&source_chars);
    if comments.is_empty() {
        return Some(output.to_string());
    }
    let source_tokens = match_tokens(&source_chars);
    // Only whole comments count: a substring match would also find a dropped
    // comment inside a longer one, or inside a string constant.
    let output_chars: Vec<char> = output.chars().collect();
    let output_tokens = match_tokens(&output_chars);
    let source_nth = occurrences(&source_tokens);
    let output_nth = occurrences(&output_tokens);
    // Equal comments are paired by the token they follow. The rest are paired
    // by text only, because the formatter can rewrite that token.
    let present = comments_in(&output_chars);
    let mut by_token: HashMap<_, usize> = HashMap::new();
    let mut by_text: HashMap<&str, usize> = HashMap::new();
    for (at, text) in &present {
        let token = token_before(&output_tokens, &output_nth, *at);
        *by_token.entry((text.as_str(), token)).or_default() += 1;
        *by_text.entry(text).or_default() += 1;
    }
    let mut take_text = |text: &str| {
        let left = by_text.get_mut(text).filter(|n| **n > 0);
        left.map(|n| *n -= 1).is_some()
    };
    let mut kept = vec![false; comments.len()];
    for ((offset, text), kept) in comments.iter().zip(&mut kept) {
        let token = token_before(&source_tokens, &source_nth, *offset);
        if let Some(n) = by_token.get_mut(&(text.as_str(), token))
            && *n > 0
        {
            *n -= 1;
            *kept = take_text(text);
        }
    }
    for ((_, text), kept) in comments.iter().zip(&mut kept) {
        *kept = *kept || take_text(text);
    }
    let mut leading = Vec::new();
    // The text to insert at each place: a line end, or (`true`) the end of the
    // line above the next code, for comments on lines of their own. Inserting
    // only after the loop keeps the comments of one place in source order.
    let mut placed: BTreeMap<(usize, bool), String> = BTreeMap::new();
    for ((offset, text), kept) in comments.iter().zip(kept) {
        if kept {
            continue;
        }
        let (before, after) =
            source_tokens.split_at(source_tokens.partition_point(|t| t.2 <= *offset));
        let (Some((_, _, source_end)), Some((anchor, nth))) = (
            before.last(),
            token_before(&source_tokens, &source_nth, *offset),
        ) else {
            leading.push(text.clone());
            continue;
        };
        let mut index = output_tokens
            .iter()
            .enumerate()
            .filter(|(_, t)| t.0 == anchor)
            .nth(nth - 1)?
            .0;
        // A leading comma is on the line of the next item, but the comment
        // after it in the source belongs to the line of the item before it.
        if anchor == ","
            && index > 0
            && output_chars[output_tokens[index - 1].2..output_tokens[index].1].contains(&'\n')
        {
            index -= 1;
        }
        let end = output_tokens[index].2;
        let (at, has_comment) = line_end(&output_chars, end);
        let below = line_above_code(&output_chars, at);
        let code_follows = below.is_some();
        // A comment on lines of its own in the source describes the code
        // below it, so it stays directly above that code. When the formatter
        // joined the code on both sides of it on one line, or no code follows,
        // it goes at the line end.
        let comment_end = offset + text.chars().count();
        let next = after.first().map_or(source_chars.len(), |t| t.1);
        let standalone = code_follows
            && source_chars[*source_end..*offset].contains(&'\n')
            && source_chars[comment_end..next].contains(&'\n')
            && output_tokens
                .iter()
                .filter(|t| t.1 >= end && t.2 <= at)
                .all(|t| matches!(t.0.as_str(), "," | ";" | ")" | "]"));
        let below = below.unwrap_or(at);
        // Never inside another line comment, nor ahead of an earlier comment.
        let own_line = standalone
            || has_comment
            || placed.contains_key(&(below, true))
            || placed
                .get(&(at, false))
                .is_some_and(|t| ends_in_line_comment(t));
        if own_line {
            let mut indent = indent_at(&output_chars, below + 1);
            // A comment indented deeper than the code below it belongs to the
            // block that ends there.
            if standalone && column(&source_chars, *offset) > column(&source_chars, next) {
                let start = at - column(&output_chars, at);
                indent = indent.max(indent_at(&output_chars, start));
            }
            let insert = placed.entry((below, true)).or_default();
            // After the end of the statement, a comment is a paragraph of its
            // own, as `Formatter::format_root` writes it.
            insert.push_str(if code_follows { "\n" } else { "\n\n" });
            insert.extend(std::iter::repeat_n(' ', indent));
            insert.push_str(text);
        } else {
            let insert = placed.entry((at, false)).or_default();
            insert.push(' ');
            insert.push_str(text);
        }
    }
    let mut out = String::new();
    let mut from = 0;
    for ((at, _), insert) in placed {
        out.extend(&output_chars[from..at]);
        out.push_str(&insert);
        from = at;
    }
    out.extend(&output_chars[from..]);
    if !leading.is_empty() {
        out = format!("{}\n{out}", leading.join("\n"));
    }
    Some(out)
}

/// For each token, how many times it occurs up to and including there.
fn occurrences(tokens: &[(String, usize, usize)]) -> Vec<usize> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    tokens
        .iter()
        .map(|t| {
            let count = counts.entry(&t.0).or_default();
            *count += 1;
            *count
        })
        .collect()
}

/// The token that ends at or before `offset`, and its number in `nth`, the
/// [`occurrences`] of `tokens`.
fn token_before<'t>(
    tokens: &'t [(String, usize, usize)],
    nth: &[usize],
    offset: usize,
) -> Option<(&'t str, usize)> {
    let last = tokens.partition_point(|t| t.2 <= offset).checked_sub(1)?;
    Some((&tokens[last].0, nth[last]))
}

/// The index of the newline directly before the next line that is not blank,
/// counting from the line end `at`, or `None` when only blank lines follow.
fn line_above_code(chars: &[char], at: usize) -> Option<usize> {
    let code = at + chars[at..].iter().position(|c| !c.is_whitespace())?;
    chars[at..code]
        .iter()
        .rposition(|c| is_newline(*c))
        .map(|p| at + p)
}

/// How many characters are before `at` on its line.
fn column(chars: &[char], at: usize) -> usize {
    chars[..at].iter().rev().take_while(|c| **c != '\n').count()
}

/// How many spaces `chars` has from `start` on.
fn indent_at(chars: &[char], start: usize) -> usize {
    chars.iter().skip(start).take_while(|c| **c == ' ').count()
}

/// Words, constants and punctuation in `chars`, each with its character range,
/// skipping whitespace and comments. Words are lower-cased and constants have
/// their whitespace removed, so layout and keyword casing do not matter.
fn match_tokens(chars: &[char]) -> Vec<(String, usize, usize)> {
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if let Some((span, end)) = scan(chars, i) {
            if matches!(span, Span::Literal | Span::Identifier) {
                let text = chars[i..end]
                    .iter()
                    .filter(|c| !c.is_whitespace())
                    .collect();
                tokens.push((text, i, end));
            }
            i = end;
        } else if chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$' {
            let start = i;
            while i < chars.len()
                && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$')
            {
                i += 1;
            }
            tokens.push((
                chars[start..i].iter().collect::<String>().to_lowercase(),
                start,
                i,
            ));
        } else {
            if !chars[i].is_whitespace() {
                tokens.push((chars[i].to_string(), i, i + 1));
            }
            i += 1;
        }
    }
    tokens
}

/// The index of the first newline at or after `from` that is outside every
/// constant and comment, or the end of `chars`, and whether a line comment
/// sits between the two.
fn line_end(chars: &[char], from: usize) -> (usize, bool) {
    let mut has_comment = false;
    let mut i = from;
    while i < chars.len() {
        if let Some((span, end)) = scan(chars, i) {
            has_comment |= span == Span::LineComment;
            i = end;
        } else if is_newline(chars[i]) {
            return (i, has_comment);
        } else {
            i += 1;
        }
    }
    (chars.len(), has_comment)
}

/// Whether a formatted PL/pgSQL body has the same code as its source.
///
/// The formatter only changes whitespace, keyword case, the spelling ELSEIF,
/// a repeated DECLARE, and the last `;`. Any other difference is lost code.
pub(crate) fn same_plpgsql_code(source: &str, output: &str) -> bool {
    let code = |text: &str| {
        let mut tokens: Vec<String> = match_tokens(&text.chars().collect::<Vec<_>>())
            .into_iter()
            .map(|t| t.0)
            .filter(|t| t != "declare")
            .map(|t| if t == "elseif" { "elsif".into() } else { t })
            .collect();
        if tokens.last().is_some_and(|t| t == ";") {
            tokens.pop();
        }
        tokens
    };
    code(source) == code(output)
}

/// `text` without the whitespace around it and the comments after it.
pub(crate) fn trim_comments_end(text: &str) -> &str {
    let chars: Vec<char> = text.chars().collect();
    let kept = match_tokens(&chars).last().map_or(0, |t| t.2);
    let end: usize = chars[..kept].iter().map(|c| c.len_utf8()).sum();
    text[..end].trim_start()
}

/// Whether `text` ends inside a `--` comment, so that anything appended on
/// the same line would be commented out.
pub(crate) fn ends_in_line_comment(text: &str) -> bool {
    let chars: Vec<char> = text.trim_end().chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if let Some((span, end)) = scan(&chars, i) {
            if span == Span::LineComment && end >= chars.len() {
                return true;
            }
            i = end;
        } else {
            i += 1;
        }
    }
    false
}

/// End of a dollar-quoted constant starting at `i`, or `None` when the `$` is
/// something else — a positional parameter, say.
fn dollar_end(chars: &[char], i: usize) -> Option<usize> {
    let mut j = i + 1;
    while chars
        .get(j)
        .is_some_and(|c| c.is_alphanumeric() || *c == '_')
    {
        j += 1;
    }
    if chars.get(j) != Some(&'$') || chars.get(i + 1).is_some_and(char::is_ascii_digit) {
        return None;
    }
    let tag = &chars[i..=j];
    let mut k = j + 1;
    while k + tag.len() <= chars.len() {
        if &chars[k..k + tag.len()] == tag {
            return Some(k + tag.len());
        }
        k += 1;
    }
    Some(chars.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn end_of(text: &str) -> Option<(Span, usize)> {
        let chars: Vec<char> = text.chars().collect();
        scan(&chars, 0)
    }

    #[test]
    fn quoted_identifiers() {
        assert_eq!(end_of("\"a  b\" x"), Some((Span::Identifier, 6)));
        assert_eq!(end_of("\"a\"\"b\" x"), Some((Span::Identifier, 6)));
    }

    #[test]
    fn collapse_keeps_meaningful_newlines() {
        assert_eq!(collapse_whitespace("  a   b  "), "a b");
        assert_eq!(collapse_whitespace("f(a, -- why\n  b)"), "f(a, -- why\nb)");
        assert_eq!(collapse_whitespace("'foo'\n   'bar'"), "'foo'\n'bar'");
        assert_eq!(collapse_whitespace("'a  b' \"c  d\""), "'a  b' \"c  d\"");
        // https://github.com/gmr/libpgfmt/issues/81
        assert_eq!(collapse_whitespace("E'a'\n'b\\'  c'"), "E'a'\n'b\\'  c'");
        assert_eq!(
            collapse_whitespace("E'a' -- c\n'b\\'  d'"),
            "E'a' -- c\n'b\\'  d'"
        );
        assert_eq!(
            collapse_whitespace("E'a'\n-- c\n'b\\'  d'"),
            "E'a'\n-- c\n'b\\'  d'"
        );
        assert_eq!(collapse_whitespace("'a'\n'b\\'  c'"), "'a'\n'b\\' c'");
        assert_eq!(collapse_whitespace("'a'\r'b'"), "'a'\n'b'");
        assert_eq!(collapse_whitespace("f(a, -- why\r  b)"), "f(a, -- why\nb)");
        assert_eq!(collapse_whitespace("a -- c\rb"), "a -- c\nb");
        assert_eq!(collapse_whitespace("foo\u{a0}bar  x"), "foo\u{a0}bar x");
    }

    #[test]
    fn strips_comments_only() {
        assert_eq!(
            strip_comments("a /* x\ny */ b -- z\n'/* k */'"),
            "a   b  \n'/* k */'"
        );
    }

    #[test]
    fn restores_reindented_literals() {
        let source = "SELECT 'a\n b', 'x  y', 'same' FROM t";
        let output = "SELECT 'a\n     b',\n       'x  y',\n       'same'\n  FROM t";
        assert_eq!(
            restore_literals(source, output),
            "SELECT 'a\n b',\n       'x  y',\n       'same'\n  FROM t"
        );
        // A literal changed beyond whitespace is left alone.
        assert_eq!(restore_literals("SELECT 'a'", "SELECT 'b'"), "SELECT 'b'");
        // Layout indents the first literal until it equals the second one as
        // written; each still gets its own spelling back.
        assert_eq!(
            restore_literals("f('p\nq', 'p\n  q')", "f('p\n  q',\n  'p\n    q')"),
            "f('p\nq',\n  'p\n  q')"
        );
        // A literal the formatter dropped or rewrote leaves the counts
        // unequal: the group is left alone rather than paired off by one.
        assert_eq!(
            restore_literals("f('a b', 'ab')", "f(x, 'ab')"),
            "f(x, 'ab')"
        );
        // Reordered but not changed: left alone.
        assert_eq!(
            restore_literals("f('p\nq', 'p\n  q')", "f('p\n  q', 'p\nq')"),
            "f('p\n  q', 'p\nq')"
        );
        // Routine bodies are not touched.
        assert_eq!(
            restore_literals("AS $$a\nb$$", "AS $$a\n b$$"),
            "AS $$a\n b$$"
        );
        // A dollar-quoted value is restored.
        assert_eq!(
            restore_literals("x = $$a\nb$$", "x = $$a\n b$$"),
            "x = $$a\nb$$"
        );
    }

    #[test]
    fn layout_safety() {
        assert!(layout_is_safe("\n  SELECT 'a' || $1;\n"));
        assert!(!layout_is_safe("x := 'line one\n  line two';"));
        assert!(!layout_is_safe("EXECUTE $q$\n SELECT 1 $q$;"));
        assert!(!layout_is_safe(" SELECT '(1,0')' + 1 "));
    }

    #[test]
    fn lost_plpgsql_code_is_found() {
        let source =
            "declare a int; declare b int; begin -- c\n if x then elseif y then end if; end";
        let output = "DECLARE a int; b int; BEGIN IF x THEN ELSIF y THEN END IF; END;";
        assert!(same_plpgsql_code(source, output));
        assert!(!same_plpgsql_code(
            source,
            &output.replace("ELSIF y", "ELSIF ")
        ));
        assert!(!same_plpgsql_code("SELECT 'A';", "SELECT 'a';"));
    }

    #[test]
    fn comments_are_reattached_to_their_line() {
        let source = "SELECT city FROM weather WHERE city LIKE 'S%' -- only S\nGROUP BY city";
        let output = "  SELECT city\n    FROM weather\n   WHERE city LIKE 'S%'\nGROUP BY city;";
        assert_eq!(
            restore_comments(source, output).unwrap(),
            "  SELECT city\n    FROM weather\n   WHERE city LIKE 'S%' -- only S\nGROUP BY city;"
        );
        // Already present: left alone.
        let kept = "SELECT 1 -- x";
        assert_eq!(restore_comments(kept, kept).unwrap(), kept);
        // Only a whole comment counts as present, not one inside another
        // comment or inside a string constant.
        for (output, restored) in [
            ("SELECT 1 -- x y", "SELECT 1 -- x y\n\n-- x"),
            ("SELECT 1, '-- x'", "SELECT 1, '-- x' -- x"),
        ] {
            assert_eq!(restore_comments("SELECT 1 -- x", output).unwrap(), restored);
        }
        // A bare carriage return ends the line, also after a line comment.
        let chars: Vec<char> = "a -- c\rb\nd".chars().collect();
        assert_eq!(line_end(&chars, 1), (6, true));
        assert_eq!(
            restore_comments("SELECT a -- x", "SELECT a -- y\rFROM t").unwrap(),
            "SELECT a -- y\n-- x\rFROM t"
        );
        // Comments on one line keep their order when the output moved tokens.
        assert_eq!(
            restore_comments("a -- 1\n-- 2\nb -- 3\nc -- 4", "a c\nb").unwrap(),
            "a c -- 1\n-- 2\n-- 4\nb -- 3"
        );
        // With leading commas, the comma is on the line of the next item.
        assert_eq!(
            restore_comments("a, -- 1\n-- 2\nb -- 3", "a\n, b").unwrap(),
            "a -- 1\n-- 2\n, b -- 3"
        );
        // The anchor was rewritten: no place for the comment.
        assert!(restore_comments("SELECT a::int -- x", "SELECT a::INTEGER;").is_none());
    }

    #[test]
    fn line_comment_at_end() {
        assert!(ends_in_line_comment("SELECT 1 -- why\n"));
        assert!(!ends_in_line_comment("SELECT '--' AS x"));
        assert!(!ends_in_line_comment("-- a\nSELECT 1"));
    }

    #[test]
    fn plain_and_doubled_quotes() {
        assert_eq!(end_of("'ab' x"), Some((Span::Literal, 4)));
        assert_eq!(end_of("'a''b' x"), Some((Span::Literal, 6)));
    }

    #[test]
    fn backslash_escapes_only_in_escape_strings() {
        assert_eq!(end_of(r"E'a\'b' x"), Some((Span::Literal, 7)));
        assert_eq!(end_of(r"'a\' x"), Some((Span::Literal, 4)));
    }

    #[test]
    fn dollar_quotes() {
        assert_eq!(end_of("$$a b$$ x"), Some((Span::Literal, 7)));
        assert_eq!(end_of("$tag$a$$b$tag$ x"), Some((Span::Literal, 14)));
        assert_eq!(end_of("$1 + 2"), None);
    }

    #[test]
    fn no_literal_starts_inside_an_identifier() {
        // `$` and `E` are both legal inside an unquoted identifier.
        for (text, i) in [
            ("foo$tag$ + 1\nFROM bar$tag$", 3),
            ("foo$$tag$ + 1\nFROM bar$$tag$", 4),
            (r"ae'a\'b' + 1", 1),
        ] {
            let chars: Vec<char> = text.chars().collect();
            assert_eq!(scan(&chars, i), None, "{text} at {i}");
        }
    }

    #[test]
    fn comments() {
        assert_eq!(end_of("-- hi\nx"), Some((Span::LineComment, 5)));
        assert_eq!(end_of("/* a\nb */x"), Some((Span::BlockComment, 9)));
    }
}
