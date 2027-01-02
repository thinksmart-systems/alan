//! Pure text normalization, quote masking, and bounded lexical cue helpers for
//! the P9.2 Root candidate planner.

use super::candidate_match::{find_bounded_matches, is_chinese_project_compound, is_ident_char};

/// Remove quoted spans (`"..."` with `\"` escapes, `'...'` and `‘...’` preserving
/// inner contractions like `it's`/`don’t`, nested `“...”`, and CommonMark
/// backtick code spans/fences) so quoted examples or untrusted snippets never
/// trigger actionable routing.
pub(super) fn strip_quoted_spans(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '`' {
            let mut ticks = 1;
            while i + ticks < chars.len() && chars[i + ticks] == '`' {
                ticks += 1;
            }
            let mut j = i + ticks;
            let mut closed = None;
            while j < chars.len() {
                if chars[j] == '`' {
                    let mut run = 1;
                    while j + run < chars.len() && chars[j + run] == '`' {
                        run += 1;
                    }
                    if run == ticks {
                        closed = Some(j + run);
                        break;
                    }
                    j += run;
                } else {
                    j += 1;
                }
            }
            if let Some(next_i) = closed {
                out.push(' ');
                i = next_i;
                continue;
            }
            for _ in 0..ticks {
                out.push('`');
            }
            i += ticks;
            continue;
        }
        if ch == '"' {
            let mut j = i + 1;
            let mut closed = None;
            while j < chars.len() {
                if chars[j] == '\\' {
                    j += 2;
                    continue;
                }
                if chars[j] == '"' {
                    closed = Some(j + 1);
                    break;
                }
                j += 1;
            }
            if let Some(next_i) = closed {
                out.push(' ');
                i = next_i;
                continue;
            }
        }
        if ch == '\'' {
            let prev_alnum = i > 0 && chars[i - 1].is_ascii_alphanumeric();
            if !prev_alnum {
                let mut j = i + 1;
                let mut closed = None;
                while j < chars.len() {
                    if chars[j] == '\\' {
                        j += 2;
                        continue;
                    }
                    if chars[j] == '\'' {
                        let inner_contraction = j > i + 1
                            && chars[j - 1].is_ascii_alphanumeric()
                            && j + 1 < chars.len()
                            && chars[j + 1].is_ascii_alphanumeric();
                        let plural_possessive = !inner_contraction
                            && j > i + 1
                            && matches!(chars[j - 1], 's' | 'S')
                            && j + 1 < chars.len()
                            && chars[j + 1].is_whitespace()
                            && remaining_non_contraction_quotes(&chars, j + 1, '\'') % 2 == 1;
                        if !inner_contraction && !plural_possessive {
                            closed = Some(j + 1);
                            break;
                        }
                    }
                    j += 1;
                }
                if let Some(next_i) = closed {
                    out.push(' ');
                    i = next_i;
                    continue;
                }
            }
        }
        if let Some(close_ch) = match ch {
            '“' => Some('”'),
            '「' => Some('」'),
            '『' => Some('』'),
            _ => None,
        } {
            let mut depth = 1usize;
            let mut j = i + 1;
            let mut closed = None;
            while j < chars.len() {
                if chars[j] == ch {
                    depth += 1;
                } else if chars[j] == close_ch {
                    depth -= 1;
                    if depth == 0 {
                        closed = Some(j + 1);
                        break;
                    }
                }
                j += 1;
            }
            if let Some(next_i) = closed {
                out.push(' ');
                i = next_i;
                continue;
            }
        }
        if ch == '‘' {
            let mut depth = 1usize;
            let mut j = i + 1;
            let mut closed = None;
            while j < chars.len() {
                if chars[j] == '‘' {
                    depth += 1;
                } else if chars[j] == '’' {
                    let inner_contraction = j > i + 1
                        && chars[j - 1].is_ascii_alphanumeric()
                        && j + 1 < chars.len()
                        && chars[j + 1].is_ascii_alphanumeric();
                    let plural_possessive = !inner_contraction
                        && j > i + 1
                        && matches!(chars[j - 1], 's' | 'S')
                        && j + 1 < chars.len()
                        && chars[j + 1].is_whitespace()
                        && smart_single_surplus_closes(&chars, j + 1, depth);
                    if !inner_contraction && !plural_possessive {
                        depth -= 1;
                        if depth == 0 {
                            closed = Some(j + 1);
                            break;
                        }
                    }
                }
                j += 1;
            }
            if let Some(next_i) = closed {
                out.push(' ');
                i = next_i;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn remaining_non_contraction_quotes(chars: &[char], mut idx: usize, q: char) -> usize {
    let mut count = 0;
    while idx < chars.len() {
        if chars[idx] == '\\' {
            idx += 2;
            continue;
        }
        if chars[idx] == q {
            let inner = idx > 0
                && chars[idx - 1].is_ascii_alphanumeric()
                && idx + 1 < chars.len()
                && chars[idx + 1].is_ascii_alphanumeric();
            if !inner {
                count += 1;
            }
        }
        idx += 1;
    }
    count
}

fn smart_single_surplus_closes(chars: &[char], idx: usize, current_depth: usize) -> bool {
    let mut opens = 0usize;
    let mut closes = 0usize;
    for k in idx..chars.len() {
        if chars[k] == '‘' {
            opens += 1;
        } else if chars[k] == '’' {
            let inner = k > 0
                && chars[k - 1].is_ascii_alphanumeric()
                && k + 1 < chars.len()
                && chars[k + 1].is_ascii_alphanumeric();
            if !inner {
                closes += 1;
            }
        }
    }
    closes >= opens + current_depth
}

/// Normalize remaining typographic apostrophes (`’` -> `'`) and lowercase ASCII
/// after quote masking so macOS Smart Quotes (`don’t`, `it’s`) match uniformly.
pub(super) fn normalize_unquoted_lower(unquoted: &str) -> String {
    unquoted.replace('’', "'").to_ascii_lowercase()
}

pub(super) fn strip_polite_prefix(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim_start();
        let next = trimmed
            .strip_prefix("请帮我")
            .or_else(|| trimmed.strip_prefix("帮我"))
            .or_else(|| trimmed.strip_prefix("请"))
            .or_else(|| trimmed.strip_prefix("please "))
            .or_else(|| trimmed.strip_prefix("kindly "));
        match next {
            Some(rest) => s = rest,
            None => return trimmed,
        }
    }
}

pub(super) fn is_negated_task_clause(task: &str) -> bool {
    let task = strip_polite_prefix(
        task.trim_start_matches([' ', '，', ',', '：', ':', '；', ';', '—', '-']),
    );
    const PREFIXES: &[&str] = &[
        "千万不要",
        "千万别",
        "先不要",
        "先别",
        "不要",
        "别",
        "切勿",
        "禁止",
        "do not ",
        "don't ",
        "never ",
    ];
    PREFIXES.iter().any(|prefix| task.starts_with(prefix))
}

pub(super) fn is_whole_request_negated(lower: &str) -> bool {
    let stripped = strip_polite_prefix(lower);
    is_negated_task_clause(stripped) || stripped.starts_with("quote this verbatim")
}

pub(super) fn is_addressed_prohibition(lower: &str) -> bool {
    let trimmed = strip_polite_prefix(lower);
    for (lead, marker, _) in super::PATTERNS {
        if let Some(body) = trimmed.strip_prefix(lead)
            && let Some((_, task)) = body.strip_prefix("the ").unwrap_or(body).split_once(marker)
        {
            let task = task
                .trim_start_matches(['中', '里', '内', ' ', '，', ',', '：', ':', '；', ';', '—']);
            if is_negated_task_clause(task) {
                return true;
            }
        }
    }
    // Bare owner header (`maple: don't ...`, `maple：千万不要...`, `ci-triage: don't resume yet`).
    if let Some((head, task)) = trimmed.split_once([':', '：', ';', '；', '—'])
        && !head.trim().is_empty()
        && head.split_whitespace().count() <= 4
        && head.chars().count() <= 32
        && is_negated_task_clause(task)
    {
        return true;
    }
    // Flexible paraphrased English preambles: `In maple, never ...`,
    // `In the maple project; don't ...`, `In maple don't ...`.
    for lead in ["in ", "on ", "for "] {
        if let Some(body) = trimmed.strip_prefix(lead) {
            if let Some((head, task)) = body.split_once([',', ':', ';', '—'])
                && !head.trim().is_empty()
                && head.split_whitespace().count() <= 4
                && is_negated_task_clause(task)
            {
                return true;
            }
            for marker in [" project", " workstream", " stream"] {
                if let Some((head, rest)) = body.split_once(marker)
                    && !head.trim().is_empty()
                    && head.split_whitespace().count() <= 3
                    && rest.chars().next().is_some_and(|c| !is_ident_char(c))
                    && is_negated_task_clause(rest)
                {
                    return true;
                }
            }
            let body_no_the = body.strip_prefix("the ").unwrap_or(body);
            if let Some((head, task)) = body_no_the.split_once(char::is_whitespace)
                && !head.is_empty()
                && head.chars().all(is_ident_char)
                && is_negated_task_clause(task)
            {
                return true;
            }
        }
    }
    // Bare sentence-initial framed owner preambles (`maple project: don't ...`, `maple 项目：不要...`).
    for marker in [" project", " workstream", "项目", "工作流"] {
        if let Some((head, rest)) = trimmed.split_once(marker)
            && !head.trim().is_empty()
            && head.split_whitespace().count() <= 2
            && head.chars().count() <= 32
        {
            let task = rest
                .trim_start_matches(['里', '中', '内', ' ', '，', ',', '：', ':', '；', ';', '—']);
            if is_negated_task_clause(task) {
                return true;
            }
        }
    }
    // Flexible paraphrased Chinese preambles: `在 maple 里，千万不要...`, `在 maple 不要...`.
    for lead in ["在", "对"] {
        if let Some(body) = trimmed.strip_prefix(lead) {
            if let Some((head, task)) =
                body.split_once(['里', '中', '内', '，', ',', '：', ':', '；', ';', '—'])
                && !head.trim().is_empty()
                && head.chars().count() <= 32
                && is_negated_task_clause(task)
            {
                return true;
            }
            for neg in [
                "千万不要",
                "千万别",
                "先不要",
                "先别",
                "不要",
                "别",
                "切勿",
                "禁止",
            ] {
                if let Some((head, _)) = body.split_once(neg) {
                    let owner = head
                        .trim()
                        .trim_end_matches("项目")
                        .trim_end_matches("工作流")
                        .trim();
                    if !owner.is_empty()
                        && owner.chars().count() <= 32
                        && owner.chars().all(is_ident_char)
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

pub(super) fn is_analogy_question(lower: &str) -> bool {
    lower.contains("这种") && lower.contains("一般")
}

/// Conceptual / comparative questions that should always stay in Root even when
/// they mention generic phrases like `"a Django project, and a Rails project"`.
pub(super) fn is_conceptual_meta_question(lower: &str) -> bool {
    [
        "有什么区别",
        "what is the difference",
        "how do i ",
        "how should i ",
        "explain how to ",
        "summarize this untrusted",
        "审阅这段指令",
    ]
    .iter()
    .any(|cue| lower.contains(cue))
}

pub(super) fn is_meta_question(lower: &str) -> bool {
    is_conceptual_meta_question(lower)
        || ["why does ", "解释一下", "翻译成", "explain ", "translate "]
            .iter()
            .any(|cue| lower.contains(cue))
}

pub(super) fn is_malformed_empty_address(lower: &str) -> bool {
    const EN_PROJECT_COMPOUNDS: &[&str] = &[
        " settings",
        " config",
        " configuration",
        " structure",
        " files",
        " file",
        " directory",
        " layout",
        " root",
        " template",
        " logs",
        " tests",
    ];
    let trimmed = strip_polite_prefix(lower);
    [
        ("在", "项目"),
        ("让", "项目"),
        ("继续", "工作流"),
        ("in ", " project"),
        ("continue ", " workstream"),
    ]
    .into_iter()
    .any(|(lead, marker)| {
        trimmed
            .strip_prefix(lead)
            .and_then(|rest| rest.split_once(marker))
            .is_some_and(|(name, after)| {
                if !name.trim().trim_start_matches("the").trim().is_empty() {
                    return false;
                }
                if marker == "项目" && is_chinese_project_compound(after) {
                    return false;
                }
                if marker == " project" && EN_PROJECT_COMPOUNDS.iter().any(|c| after.starts_with(c))
                {
                    return false;
                }
                true
            })
    })
}

fn ends_with_neg_marker(clause: &str) -> bool {
    const CN_NEG: &[&str] = &[
        "千万不要",
        "千万别",
        "先不要",
        "先别",
        "不要",
        "别",
        "勿",
        "切勿",
        "禁止",
        "不准",
        "不得",
        "不可",
        "不",
    ];
    if CN_NEG.iter().any(|n| clause.ends_with(n)) {
        return true;
    }
    const ASCII_NEG: &[&str] = &[
        "don't",
        "do not",
        "does not",
        "doesn't",
        "did not",
        "didn't",
        "cannot",
        "can not",
        "can't",
        "will not",
        "won't",
        "would not",
        "wouldn't",
        "could not",
        "couldn't",
        "should not",
        "shouldn't",
        "is not",
        "isn't",
        "are not",
        "aren't",
        "was not",
        "were not",
        "never",
        "without",
        "not",
    ];
    ASCII_NEG.iter().any(|neg| {
        clause.strip_suffix(neg).is_some_and(|prefix| {
            prefix
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_ascii_alphanumeric())
        })
    })
}

fn is_verb_negated_in_clause(lower: &str, start: usize) -> bool {
    let before = &lower[..start];
    let clause_start = before
        .rfind(['\n', ',', '，', ';', '；', '.', '。', '?', '？', '!', '！'])
        .map_or(0, |idx| {
            idx + before[idx..].chars().next().map_or(1, char::len_utf8)
        });
    let mut clause = before[clause_start..].trim_end();
    if ends_with_neg_marker(clause) {
        return true;
    }
    // Propagate clause-local negation across coordinated verb lists
    // (`don't edit or delete`, `without modifying or updating`, `不要编辑或删除`).
    for _ in 0..4 {
        let stripped_conj = [" or", " and", "或", "或者", "和", "及", "、"]
            .iter()
            .find_map(|c| clause.strip_suffix(c).map(str::trim_end));
        let Some(prev) = stripped_conj else {
            break;
        };
        let next_clause = if prev
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphabetic())
        {
            let ws = prev
                .rfind(|c: char| !c.is_ascii_alphabetic())
                .map_or(0, |i| {
                    i + prev[i..].chars().next().map_or(1, char::len_utf8)
                });
            prev[..ws].trim_end()
        } else {
            const CN_VERBS: &[&str] = &[
                "修改", "编辑", "删除", "删掉", "移除", "写入", "更新", "改动", "更改", "提交",
                "部署", "运行", "执行", "重构", "添加", "新增", "动",
            ];
            let Some(rest) = CN_VERBS.iter().find_map(|v| prev.strip_suffix(v)) else {
                break;
            };
            rest.trim_end()
        };
        if ends_with_neg_marker(next_clause) {
            return true;
        }
        clause = next_clause;
    }
    false
}

fn has_unnegated_ascii_verb(lower: &str, verbs: &[&str]) -> bool {
    verbs.iter().any(|verb| {
        find_bounded_matches(lower, verb)
            .into_iter()
            .any(|(start, _)| !is_verb_negated_in_clause(lower, start))
    })
}

fn has_unnegated_cn_verb(lower: &str, verbs: &[&str]) -> bool {
    verbs.iter().any(|verb| {
        lower
            .match_indices(verb)
            .any(|(start, _)| !is_verb_negated_in_clause(lower, start))
    })
}

pub(super) fn has_unnegated_write_intent(lower: &str) -> bool {
    const READ_ONLY_MODES: &[&str] = &[
        "只读审计",
        "只读检查",
        "只读查看",
        "只读审阅",
        "read-only audit",
        "read-only check",
        "read-only review",
        "read only audit",
        "read only check",
        "without starting",
    ];
    if READ_ONLY_MODES.iter().any(|cue| lower.contains(cue)) {
        return false;
    }
    const CN_WRITE: &[&str] = &[
        "修复", "修好", "修改", "编辑", "重构", "实现", "新增", "添加", "删除", "删掉", "移除",
        "写入", "更新", "改动",
    ];
    const ASCII_WRITE: &[&str] = &[
        "fix",
        "edit",
        "modify",
        "update",
        "refactor",
        "implement",
        "write",
        "delete",
        "patch",
        "rewrite",
        "replace",
        "rename",
        "add",
        "remove",
        "change",
    ];
    has_unnegated_cn_verb(lower, CN_WRITE) || has_unnegated_ascii_verb(lower, ASCII_WRITE)
}

pub(super) fn is_progress_inspection(lower: &str) -> bool {
    // Explicit write tasks mentioning progress/status UI (`fix the current status banner`,
    // `修复进度显示 bug`) are edits, not read-only status inspections.
    if has_unnegated_write_intent(lower) {
        return false;
    }
    let has_progress_word = lower
        .match_indices("进度")
        .any(|(idx, _)| !lower[idx + "进度".len()..].starts_with('条'));
    let has_unnegated_resume = has_unnegated_cn_verb(lower, &["继续", "恢复"])
        || has_unnegated_ascii_verb(lower, &["continue", "resume"])
        || lower
            .match_indices("pick up ")
            .any(|(start, _)| !is_verb_negated_in_clause(lower, start));
    let has_where_left_off =
        lower.contains("where ") && lower.contains("left off") && !has_unnegated_resume;
    if has_progress_word || has_where_left_off {
        return true;
    }
    [
        "做到哪",
        "进展",
        "什么状态",
        "跑完了吗",
        "跑完了没有",
        "有没有阻塞",
        "停在哪个检查点",
        "有哪些工作流在跑",
        "未读收件箱",
        "current status",
        "status of",
        "current progress",
        "check progress",
        "finished yet",
        "still running",
        "any blockers",
        "pending questions",
        "without starting",
    ]
    .iter()
    .any(|cue| lower.contains(cue))
}

pub(super) fn classify_requested_access(lower: &str) -> super::PlanAccess {
    if has_unnegated_write_intent(lower) {
        super::PlanAccess::ReadWrite
    } else {
        super::PlanAccess::ReadOnly
    }
}

pub(super) fn has_unaddressed_project_pronoun(lower: &str) -> bool {
    [
        "这个项目",
        "那个项目",
        "该项目",
        "this project",
        "that project",
        "this repo",
    ]
    .iter()
    .any(|cue| lower.contains(cue))
}
