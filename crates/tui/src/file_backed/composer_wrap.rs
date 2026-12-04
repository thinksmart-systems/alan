//! Width-aware composer wrapping.
//!
//! The composer pre-wraps its draft so every visual row fits the terminal and
//! starts after a consistent two-column gutter. Words break at whitespace when
//! they fit on one row; wide (CJK) characters are their own break points, and
//! any run longer than a row breaks at character width boundaries. This keeps
//! long spaceless input on the prompt row instead of jumping below it.

use unicode_width::UnicodeWidthChar;

/// One visual composer row: whether it carries the input prompt, and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ComposerRow {
    pub prompt: bool,
    pub text: String,
}

/// Wrapped rows plus the cursor as `(column, row)` including the gutter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WrappedComposer {
    pub rows: Vec<ComposerRow>,
    pub cursor: (usize, usize),
}

/// Wrap `text` for a terminal of `width` columns behind a gutter of
/// `gutter` columns. `cursor` is a byte offset into `text`.
pub(super) fn wrap_composer(
    text: &str,
    cursor: usize,
    gutter: usize,
    width: usize,
) -> WrappedComposer {
    let avail = width.saturating_sub(gutter).max(1);
    let cursor = cursor.min(text.len());
    let mut rows = Vec::new();
    let mut cursor_at = None;
    let mut offset = 0;
    for (index, segment) in text.split('\n').enumerate() {
        let first_row = rows.len();
        let segment_rows = wrap_segment(segment, avail);
        if cursor_at.is_none() && cursor <= offset + segment.len() {
            cursor_at = Some(locate(&segment_rows, cursor - offset, avail, first_row));
        }
        for (row_index, (_, row)) in segment_rows.into_iter().enumerate() {
            rows.push(ComposerRow {
                prompt: index == 0 && row_index == 0,
                text: row,
            });
        }
        offset += segment.len() + 1;
    }
    let (column, row) = cursor_at.unwrap_or((0, 0));
    WrappedComposer {
        rows,
        cursor: (gutter + column, row),
    }
}

/// Wrap one logical line into rows of at most `avail` columns, each paired
/// with its starting byte offset within the segment.
fn wrap_segment(segment: &str, avail: usize) -> Vec<(usize, String)> {
    let mut rows: Vec<(usize, String)> = vec![(0, String::new())];
    let mut used = 0;
    for (start, token) in tokens(segment) {
        let token_width = str_width(token);
        if used + token_width <= avail {
            rows.last_mut().expect("row").1.push_str(token);
            used += token_width;
            continue;
        }
        let starts_with_space = token.starts_with(char::is_whitespace);
        if used > 0 && token_width <= avail && !starts_with_space {
            rows.push((start, token.to_string()));
            used = token_width;
            continue;
        }
        // Too long for a row (or a boundary space): fill by character width.
        for (char_offset, ch) in token.char_indices() {
            let ch_width = ch.width().unwrap_or(0);
            if ch_width > 0 && used + ch_width > avail && used > 0 {
                rows.push((start + char_offset, String::new()));
                used = 0;
            }
            rows.last_mut().expect("row").1.push(ch);
            used += ch_width;
        }
    }
    rows
}

/// Break opportunities: runs of narrow non-space characters, single wide
/// characters (with trailing zero-width marks), and single whitespace.
fn tokens(segment: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut chars = segment.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        let wide = ch.width().unwrap_or(0) > 1;
        if ch.is_whitespace() || wide {
            if let Some(run) = start.take() {
                out.push((run, &segment[run..index]));
            }
            let mut end = index + ch.len_utf8();
            while let Some(&(next, next_ch)) = chars.peek() {
                if next_ch.width().unwrap_or(0) != 0 || next_ch.is_whitespace() {
                    break;
                }
                end = next + next_ch.len_utf8();
                chars.next();
            }
            out.push((index, &segment[index..end]));
        } else if start.is_none() {
            start = Some(index);
        }
    }
    if let Some(run) = start {
        out.push((run, &segment[run..]));
    }
    out
}

fn locate(
    rows: &[(usize, String)],
    cursor: usize,
    avail: usize,
    first_row: usize,
) -> (usize, usize) {
    let index = rows
        .iter()
        .rposition(|(start, _)| *start <= cursor)
        .unwrap_or_default();
    let (start, text) = &rows[index];
    let column = str_width(text.get(..cursor - start).unwrap_or(text));
    if column >= avail && index + 1 == rows.len() {
        // A cursor after a full final row waits at the start of the next row.
        return (0, first_row + index + 1);
    }
    (column, first_row + index)
}

fn str_width(text: &str) -> usize {
    text.chars().map(|ch| ch.width().unwrap_or(0)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(wrapped: &WrappedComposer) -> Vec<&str> {
        wrapped.rows.iter().map(|row| row.text.as_str()).collect()
    }

    #[test]
    fn long_cjk_run_starts_on_the_prompt_row() {
        let text = "你好，这是一个很长的中文输入测试，用于检查换行和光标位置是否正确。";
        let wrapped = wrap_composer(text, text.len(), 2, 20);
        let rows = texts(&wrapped);
        assert_eq!(rows[0], "你好，这是一个很长");
        assert!(rows.iter().all(|row| str_width(row) <= 18), "{rows:?}");
        assert_eq!(rows.concat(), text);
        assert!(wrapped.rows[0].prompt && !wrapped.rows[1].prompt);
        let last = rows.last().unwrap();
        assert_eq!(wrapped.cursor, (2 + str_width(last), rows.len() - 1));
    }

    #[test]
    fn ascii_words_wrap_at_spaces_and_long_runs_break() {
        let wrapped = wrap_composer("hello world again", 0, 2, 12);
        assert_eq!(texts(&wrapped), ["hello ", "world ", "again"]);
        assert_eq!(wrapped.cursor, (2, 0));

        let long = "a".repeat(25);
        let wrapped = wrap_composer(&long, long.len(), 2, 12);
        assert_eq!(
            texts(&wrapped),
            ["a".repeat(10), "a".repeat(10), "a".repeat(5)]
        );
        assert_eq!(wrapped.cursor, (7, 2));
    }

    #[test]
    fn cursor_tracks_rows_newlines_and_full_rows() {
        let wrapped = wrap_composer("abcd\n界界界", 8, 2, 6);
        assert_eq!(texts(&wrapped), ["abcd", "界界", "界"]);
        assert_eq!(wrapped.cursor, (4, 1));
        assert!(wrapped.rows[0].prompt && !wrapped.rows[1].prompt);

        let wrapped = wrap_composer("abcd", 4, 2, 6);
        assert_eq!(wrapped.cursor, (2, 1));
        let wrapped = wrap_composer("", 0, 2, 6);
        assert_eq!(texts(&wrapped), [""]);
        assert_eq!(wrapped.cursor, (2, 0));
    }
}
