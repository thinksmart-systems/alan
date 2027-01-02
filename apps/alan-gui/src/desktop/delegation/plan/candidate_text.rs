//! Pure text normalization, quote masking, and bounded lexical cue helpers for
//! the P9.2 Root candidate planner.

use std::path::Path;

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
                        if !inner_contraction {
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
        if ch == '“' {
            let mut depth = 1usize;
            let mut j = i + 1;
            let mut closed = None;
            while j < chars.len() {
                if chars[j] == '“' {
                    depth += 1;
                } else if chars[j] == '”' {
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
                    if !inner_contraction {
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
    let task = strip_polite_prefix(task.trim_start_matches([' ', '，', ',', '：', ':']));
    [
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
    ]
    .iter()
    .any(|prefix| task.starts_with(prefix))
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
            let task = task.trim_start_matches(['中', '里', '内', ' ', '，', ',', '：', ':']);
            if is_negated_task_clause(task) {
                return true;
            }
        }
    }
    // Flexible paraphrased English preambles: `In maple, never ...`,
    // `In the maple project don't ...`, `maple project: don't ...`.
    for lead in ["in ", "on ", "for "] {
        if let Some(body) = trimmed.strip_prefix(lead) {
            if let Some((head, task)) = body.split_once([',', ':'])
                && !head.trim().is_empty()
                && head.split_whitespace().count() <= 4
                && is_negated_task_clause(task)
            {
                return true;
            }
            for marker in [" project ", " workstream ", " stream "] {
                if let Some((head, task)) = body.split_once(marker)
                    && !head.trim().is_empty()
                    && head.split_whitespace().count() <= 3
                    && is_negated_task_clause(task)
                {
                    return true;
                }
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
            let task = rest.trim_start_matches(['里', '中', '内', ' ', '，', ',', '：', ':']);
            if is_negated_task_clause(task) {
                return true;
            }
        }
    }
    // Flexible paraphrased Chinese preambles: `在 maple 里，千万不要...`, `在 maple 中不要...`.
    for lead in ["在", "对"] {
        if let Some(body) = trimmed.strip_prefix(lead)
            && let Some((head, task)) = body.split_once(['里', '中', '内', '，', ',', '：', ':'])
            && !head.trim().is_empty()
            && head.chars().count() <= 32
            && is_negated_task_clause(task)
        {
            return true;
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
            .is_some_and(|(name, _)| name.trim().trim_start_matches("the").trim().is_empty())
    })
}

fn is_preceded_by_negation(lower: &str, start: usize) -> bool {
    let before = lower[..start].trim_end();
    [
        "don't", "do not", "never", "without", "not", "不要", "别", "不", "勿", "切勿", "禁止",
    ]
    .iter()
    .any(|neg| before.ends_with(neg))
}

fn has_unnegated_ascii_verb(lower: &str, verbs: &[&str]) -> bool {
    verbs.iter().any(|verb| {
        find_bounded_matches(lower, verb)
            .into_iter()
            .any(|(start, _)| !is_preceded_by_negation(lower, start))
    })
}

fn has_unnegated_cn_verb(lower: &str, verbs: &[&str]) -> bool {
    verbs.iter().any(|verb| {
        lower
            .match_indices(verb)
            .any(|(start, _)| !is_preceded_by_negation(lower, start))
    })
}

pub(super) fn has_explicit_read_only_constraint(lower: &str) -> bool {
    if [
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
    ]
    .iter()
    .any(|cue| lower.contains(cue))
    {
        return true;
    }
    let cn_neg_write = [
        "修改", "编辑", "删除", "删掉", "写入", "改动", "更改", "更新", "动",
    ];
    if cn_neg_write.iter().any(|verb| {
        lower
            .match_indices(verb)
            .any(|(start, _)| is_preceded_by_negation(lower, start))
    }) {
        return true;
    }
    let ascii_neg_write = [
        "modify",
        "modifying",
        "edit",
        "editing",
        "write",
        "writing",
        "delete",
        "deleting",
        "change",
        "changing",
        "update",
        "updating",
        "touch",
        "touching",
        "mutate",
        "mutating",
        "patch",
        "patching",
        "alter",
        "altering",
    ];
    ascii_neg_write.iter().any(|verb| {
        find_bounded_matches(lower, verb)
            .into_iter()
            .any(|(start, _)| is_preceded_by_negation(lower, start))
    })
}

pub(super) fn has_unnegated_write_intent(lower: &str) -> bool {
    if has_explicit_read_only_constraint(lower) {
        return false;
    }
    let cn_write_cues = [
        "修复", "修好", "修改", "编辑", "重构", "实现", "新增", "添加", "删除", "删掉", "移除",
        "写入", "更新", "改动",
    ];
    let ascii_write_cues = [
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
    has_unnegated_cn_verb(lower, &cn_write_cues)
        || has_unnegated_ascii_verb(lower, &ascii_write_cues)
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
            .any(|(start, _)| !is_preceded_by_negation(lower, start));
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

pub(super) fn is_ident_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '/')
}

pub(super) fn find_bounded_matches(text: &str, needle: &str) -> Vec<(usize, usize)> {
    if needle.is_empty() {
        return Vec::new();
    }
    let mut spans = Vec::new();
    for (start, _) in text.match_indices(needle) {
        let end = start + needle.len();
        let before_ok = text[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_ident_char(c));
        let after_ok = text[end..].chars().next().is_none_or(|c| !is_ident_char(c));
        if before_ok && after_ok {
            spans.push((start, end));
        }
    }
    spans
}

pub(super) fn project_path_suffix(path: &Path, segments: usize) -> Option<String> {
    let parts: Vec<String> = path
        .components()
        .filter_map(|c| c.as_os_str().to_str().map(str::to_ascii_lowercase))
        .collect();
    if parts.len() < segments {
        return None;
    }
    Some(parts[parts.len() - segments..].join("/"))
}

pub(super) fn path_ends_with_ci(path: &Path, suffix: &str) -> bool {
    let wanted: Vec<&str> = suffix.split('/').filter(|s| !s.is_empty()).collect();
    if wanted.is_empty() {
        return false;
    }
    let parts: Vec<String> = path
        .components()
        .filter_map(|c| c.as_os_str().to_str().map(str::to_ascii_lowercase))
        .collect();
    if parts.len() < wanted.len() {
        return false;
    }
    parts[parts.len() - wanted.len()..]
        .iter()
        .zip(wanted.iter())
        .all(|(a, b)| a == b)
}

pub(super) fn is_generic_project_word(token: &str) -> bool {
    const WORDS: &[&str] = &[
        "the", "this", "that", "a", "an", "my", "our", "your", "new", "old", "one", "good", "side",
        "small", "large", "personal", "sample", "example", "demo", "test", "open", "source",
        "other", "another", "whole", "entire", "single", "multi", "rust", "cli", "web", "cargo",
        "node", "python", "go", "ts", "js", "swift",
    ];
    WORDS.contains(&token)
}

pub(super) fn is_generic_stream_word(token: &str) -> bool {
    const WORDS: &[&str] = &[
        "the", "this", "that", "a", "an", "my", "our", "your", "new", "active", "running", "live",
        "saved", "current", "any", "all", "some", "each", "every", "one", "other", "another",
        "which", "what",
    ];
    WORDS.contains(&token)
}

pub(super) fn has_chinese_owner_cue(before_token: &str, is_stream: bool) -> bool {
    let trimmed = before_token.trim_end();
    if trimmed.is_empty() {
        return true;
    }
    let cues: &[&str] = if is_stream {
        &[
            "继续",
            "恢复",
            "重启",
            "检查",
            "查看",
            "看看",
            "让",
            "给",
            "汇报",
            "在",
            "把",
            "上次的",
            "正在跑的",
            "活跃的",
            "当前运行的",
            "当前",
            "和",
            "与",
            "、",
        ]
    } else {
        &[
            "在", "让", "请", "看看", "检查", "查看", "修复", "修改", "审计", "汇报", "把", "对",
            "给", "和", "与", "、",
        ]
    };
    cues.iter().any(|cue| trimmed.ends_with(cue))
}

pub(super) fn has_english_owner_cue(
    before_token: &str,
    after_marker: &str,
    is_stream: bool,
) -> bool {
    let words: Vec<&str> = before_token.split_whitespace().collect();
    let Some(&last) = words.last() else {
        return true;
    };
    if matches!(last, "a" | "an") {
        return false;
    }
    let mut idx = words.len() - 1;
    let mut cur = last;
    while matches!(cur, "the" | "active" | "running" | "live" | "saved") {
        if idx == 0 {
            return true;
        }
        idx -= 1;
        cur = words[idx];
    }
    if after_marker.starts_with(':') && words.len() <= 2 {
        return true;
    }
    let cues: &[&str] = if is_stream {
        &[
            "continue", "resume", "up", "check", "inspect", "tell", "ask", "on", "in", "of", "for",
            "to",
        ]
    } else {
        &[
            "in",
            "on",
            "for",
            "of",
            "check",
            "inspect",
            "audit",
            "fix",
            "edit",
            "update",
            "refactor",
            "review",
            "summarize",
        ]
    };
    cues.contains(&cur)
}

pub(super) fn is_chinese_project_compound(after_project: &str) -> bool {
    [
        "配置",
        "结构",
        "文件",
        "根目录",
        "目录",
        "模板",
        "依赖",
        "构建",
        "规范",
        "管理",
        "清单",
    ]
    .iter()
    .any(|suffix| after_project.starts_with(suffix))
}

pub(super) fn is_chinese_project_pronoun_before(before_project: &str) -> bool {
    let trimmed = before_project.trim_end();
    ["这个", "那个", "该", "本", "此"]
        .iter()
        .any(|p| trimmed.ends_with(p))
}

pub(super) fn is_followed_by_workstream_noun(after: &str) -> bool {
    let trimmed = after.trim_start();
    for noun in ["workstream", "stream", "工作流"] {
        if let Some(rest) = trimmed.strip_prefix(noun)
            && (noun == "工作流" || rest.chars().next().is_none_or(|c| !is_ident_char(c)))
        {
            return true;
        }
    }
    false
}

pub(super) fn has_workstream_context(lower: &str, start: usize, end: usize) -> bool {
    let before = &lower[..start];
    let after = &lower[end..];
    let after_trimmed = after.trim_start();
    for cue in ["workstream", "stream", "checkpoint", "owner"] {
        if let Some(rest) = after_trimmed.strip_prefix(cue)
            && rest.chars().next().is_none_or(|c| !is_ident_char(c))
        {
            return true;
        }
    }
    for cue in ["工作流", "任务", "检查点"] {
        if after_trimmed.starts_with(cue) {
            return true;
        }
    }
    // Check immediate preceding cues (skipping only optional determiner/status modifiers,
    // never intervening verbs like `reading the` or articles like `an`).
    let mut trimmed_before = before.trim_end();
    for modifier in ["上次的", "正在跑的", "活跃的", "当前运行的", "当前"] {
        if let Some(stripped) = trimmed_before.strip_suffix(modifier) {
            return !stripped.contains("如何") && !stripped.contains("怎么");
        }
    }
    for cue in ["继续", "恢复", "检查", "查看", "看看"] {
        if trimmed_before.ends_with(cue) {
            return true;
        }
    }
    let words: Vec<&str> = trimmed_before.split_whitespace().collect();
    let Some(&last) = words.last() else {
        return false;
    };
    let mut idx = words.len() - 1;
    let mut cur = last;
    let mut saw_status_adj = false;
    while matches!(cur, "the" | "active" | "running" | "live" | "saved") {
        if matches!(cur, "active" | "running" | "live" | "saved") {
            saw_status_adj = true;
        }
        if idx == 0 {
            return saw_status_adj;
        }
        idx -= 1;
        cur = words[idx];
    }
    if saw_status_adj {
        return true;
    }
    trimmed_before = before.trim_end();
    let _ = trimmed_before;
    matches!(cur, "workstream" | "stream" | "checkpoint")
        || (matches!(cur, "continue" | "resume") && words.get(idx + 1).is_none_or(|&w| w == "the"))
        || (cur == "up" && idx > 0 && words[idx - 1] == "pick")
}

fn is_non_target_conjunct(word: &str) -> bool {
    const WORDS: &[&str] = &[
        "the",
        "a",
        "an",
        "its",
        "their",
        "this",
        "that",
        "then",
        "also",
        "run",
        "re-run",
        "rerun",
        "fix",
        "check",
        "verify",
        "validate",
        "test",
        "tests",
        "build",
        "inspect",
        "audit",
        "update",
        "edit",
        "add",
        "remove",
        "delete",
        "push",
        "commit",
        "deploy",
        "write",
        "leave",
        "keep",
        "return",
        "send",
        "create",
        "review",
        "summarize",
        "compare",
        "print",
        "export",
        "save",
        "open",
        "close",
        "start",
        "stop",
        "wait",
        "skip",
        "avoid",
        "preserve",
        "ensure",
        "confirm",
        "clean",
        "format",
        "lint",
        "debug",
        "diagnose",
        "investigate",
        "refactor",
        "implement",
        "patch",
        "rewrite",
        "replace",
        "rename",
        "logs",
        "log",
        "output",
        "errors",
        "warnings",
        "report",
        "summary",
        "status",
        "don't",
        "do",
        "never",
        "not",
        "only",
        "still",
        "is",
        "are",
        "has",
        "have",
        "let",
        "make",
        "tell",
        "ask",
        "see",
        "show",
        "list",
        "include",
        "explain",
        "translate",
        "focus",
        "finish",
        "double-check",
        "re-check",
        "continue",
        "resume",
    ];
    word.is_empty() || word.contains('.') || WORDS.contains(&word)
}

fn looks_like_clause_verb_object(after_candidate: &str) -> bool {
    const OBJECT_STARTERS: &[&str] = &[
        "a",
        "an",
        "the",
        "my",
        "our",
        "its",
        "their",
        "this",
        "that",
        "all",
        "every",
        "everything",
        "anything",
        "nothing",
        "any",
        "some",
        "broken",
        "new",
        "old",
        "unit",
        "integration",
        "regression",
        "existing",
    ];
    let next_word = after_candidate
        .trim_start()
        .split(|c: char| !is_ident_char(c))
        .next()
        .unwrap_or("");
    OBJECT_STARTERS.contains(&next_word)
}

fn is_coordinated_target_token(candidate: &str, after_candidate: &str) -> bool {
    if is_non_target_conjunct(candidate) {
        return false;
    }
    let after_trimmed = after_candidate.trim_start();
    if after_trimmed.starts_with("project")
        || after_trimmed.starts_with("repo")
        || after_trimmed.starts_with("workstream")
        || after_trimmed.starts_with("项目")
        || after_trimmed.starts_with("工作流")
    {
        return true;
    }
    if candidate.contains('-') || candidate.contains('_') || candidate.contains('/') {
        return true;
    }
    !looks_like_clause_verb_object(after_candidate)
}

pub(super) fn has_coordinated_unknown_target(lower: &str, target_spans: &[(usize, usize)]) -> bool {
    for &(start, end) in target_spans {
        // 1. After matched target: `<known> [project|workstream] and|和|与|、 <unknown>`.
        let mut rest = lower[end..].trim_start();
        for suffix in ["project", "workstream", "stream", "项目", "工作流"] {
            if let Some(after) = rest.strip_prefix(suffix) {
                rest = after.trim_start();
                break;
            }
        }
        let after_conj = rest
            .strip_prefix("and ")
            .or_else(|| rest.strip_prefix("和"))
            .or_else(|| rest.strip_prefix("与"))
            .or_else(|| rest.strip_prefix("、"));
        if let Some(after) = after_conj {
            let trimmed = after.trim_start();
            let stripped = trimmed.strip_prefix("the ").unwrap_or(trimmed);
            let tok_end = stripped
                .find(|c: char| !is_ident_char(c) && c != '.')
                .unwrap_or(stripped.len());
            let candidate = stripped[..tok_end].trim_end_matches('.');
            let remainder = &stripped[tok_end..];
            if is_coordinated_target_token(candidate, remainder) {
                return true;
            }
        }

        // 2. Before matched target: `<unknown> [project|workstream] and|和|与|、 [the] <known>`.
        let before_trimmed = lower[..start].trim_end();
        let before_no_the = before_trimmed
            .strip_suffix(" the")
            .or_else(|| before_trimmed.strip_suffix("the"))
            .filter(|s| s.is_empty() || s.ends_with(char::is_whitespace))
            .map_or(before_trimmed, str::trim_end);
        let before_conj = before_no_the
            .strip_suffix(" and")
            .or_else(|| before_no_the.strip_suffix("和"))
            .or_else(|| before_no_the.strip_suffix("与"))
            .or_else(|| before_no_the.strip_suffix("、"));
        if let Some(before_c) = before_conj {
            let mut prev = before_c.trim_end();
            let mut explicit_owner_noun = false;
            for suffix in ["project", "workstream", "stream", "项目", "工作流"] {
                if let Some(stripped) = prev.strip_suffix(suffix) {
                    prev = stripped.trim_end();
                    explicit_owner_noun = true;
                    break;
                }
            }
            let tok_start = prev
                .rfind(|c: char| !is_ident_char(c) && c != '.')
                .map_or(0, |idx| {
                    idx + prev[idx..].chars().next().map_or(1, char::len_utf8)
                });
            let candidate = prev[tok_start..].trim_end_matches('.');
            if !is_non_target_conjunct(candidate)
                && (explicit_owner_noun
                    || candidate.contains('-')
                    || candidate.contains('_')
                    || candidate.contains('/')
                    || !is_generic_project_word(candidate))
            {
                return true;
            }
        }
    }
    // Count distinct owner-framed `项目` / `工作流` mentions while skipping compound nouns
    // (`项目配置`, `项目结构`) and back-references (`这个项目`, `该项目`).
    let owner_projects = lower
        .match_indices("项目")
        .filter(|&(idx, _)| {
            !is_chinese_project_compound(&lower[idx + "项目".len()..])
                && !is_chinese_project_pronoun_before(&lower[..idx])
        })
        .count();
    let owner_streams = lower.matches("工作流").count();
    owner_projects >= 2 || owner_streams >= 2
}
