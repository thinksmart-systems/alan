//! Pure text normalization, quote masking, and bounded lexical cue helpers for
//! the P9.2 Root candidate planner.

use std::path::Path;

/// Remove quoted spans (`"..."` with `\"` escapes, `'...'` preserving inner
/// contractions like `it's`/`don't`, `“...”`, `‘...’`, and CommonMark backtick
/// code spans/fences) so quoted examples or untrusted snippets never trigger
/// actionable routing.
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
        if matches!(ch, '“' | '‘') {
            let end_ch = if ch == '“' { '”' } else { '’' };
            if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == end_ch) {
                out.push(' ');
                i += rel_end + 2;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    out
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
    let task = strip_polite_prefix(task);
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
    // Flexible paraphrased English preambles: `In maple, never ...`, `In the maple project: don't ...`.
    for lead in ["in ", "on ", "for "] {
        if let Some(body) = trimmed.strip_prefix(lead)
            && let Some((head, task)) = body.split_once([',', ':'])
            && !head.trim().is_empty()
            && head.split_whitespace().count() <= 4
            && is_negated_task_clause(task)
        {
            return true;
        }
    }
    // Flexible paraphrased Chinese preambles: `在 maple 里千万不要...`, `在 maple 中不要...`.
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

pub(super) fn is_meta_question(lower: &str) -> bool {
    [
        "有什么区别",
        "what is the difference",
        "why does ",
        "how should i ",
        "解释一下",
        "翻译成",
        "explain ",
        "translate ",
        "summarize this untrusted",
        "审阅这段指令",
    ]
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

pub(super) fn is_progress_inspection(lower: &str) -> bool {
    let has_progress_word = lower
        .match_indices("进度")
        .any(|(idx, _)| !lower[idx + "进度".len()..].starts_with('条'));
    let has_resume_or_write_verb = ["继续", "恢复", "修复", "修改"]
        .iter()
        .any(|v| lower.contains(v))
        || ["continue", "resume", "fix", "edit"]
            .iter()
            .any(|v| !find_bounded_matches(lower, v).is_empty())
        || lower.contains("pick up ");
    let has_where_left_off =
        lower.contains("where ") && lower.contains("left off") && !has_resume_or_write_verb;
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
    let explicit_read_only_constraint = [
        "不要修改",
        "不修改",
        "勿修改",
        "只读审计",
        "只读检查",
        "只读查看",
        "只读审阅",
        "don't modify",
        "do not modify",
        "without modifying",
        "read-only audit",
        "read-only check",
        "read-only review",
        "read only audit",
        "read only check",
    ]
    .iter()
    .any(|cue| lower.contains(cue));
    if explicit_read_only_constraint {
        return super::PlanAccess::ReadOnly;
    }
    let cn_write_cues = [
        "修复", "修好", "修改", "编辑", "重构", "实现", "新增", "删除", "写入",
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
        "document",
    ];
    if cn_write_cues.iter().any(|cue| lower.contains(cue))
        || ascii_write_cues
            .iter()
            .any(|cue| !find_bounded_matches(lower, cue).is_empty())
    {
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
    matches!(
        token,
        "the"
            | "this"
            | "that"
            | "a"
            | "an"
            | "my"
            | "our"
            | "your"
            | "new"
            | "old"
            | "one"
            | "good"
            | "side"
            | "small"
            | "large"
            | "personal"
            | "sample"
            | "example"
            | "demo"
            | "test"
            | "open"
            | "source"
            | "other"
            | "another"
            | "whole"
            | "entire"
            | "single"
            | "multi"
            | "rust"
            | "cli"
            | "web"
            | "cargo"
            | "node"
            | "python"
            | "go"
            | "ts"
            | "js"
            | "swift"
    )
}

pub(super) fn is_generic_stream_word(token: &str) -> bool {
    matches!(
        token,
        "the"
            | "this"
            | "that"
            | "a"
            | "an"
            | "my"
            | "our"
            | "your"
            | "new"
            | "active"
            | "running"
            | "live"
            | "saved"
            | "current"
            | "any"
            | "all"
            | "some"
            | "each"
            | "every"
            | "one"
            | "other"
            | "another"
            | "which"
            | "what"
    )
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
        ]
    } else {
        &[
            "在", "让", "请", "看看", "检查", "查看", "修复", "修改", "审计", "汇报", "把", "对",
            "给",
        ]
    };
    cues.iter().any(|cue| trimmed.ends_with(cue))
}

pub(super) fn has_english_owner_cue(
    before_token: &str,
    after_marker: &str,
    is_stream: bool,
) -> bool {
    if after_marker.starts_with(':') || after_marker.starts_with(',') {
        return true;
    }
    let words: Vec<&str> = before_token.split_whitespace().collect();
    let Some(&last) = words.last() else {
        return true;
    };
    let mut idx = words.len() - 1;
    let mut cur = last;
    while matches!(cur, "the" | "active" | "running" | "live" | "saved") {
        if idx == 0 {
            return true;
        }
        idx -= 1;
        cur = words[idx];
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

pub(super) fn is_followed_by_workstream_noun(after: &str) -> bool {
    let trimmed = after.trim_start();
    trimmed.starts_with("workstream")
        || trimmed.starts_with("stream")
        || trimmed.starts_with("工作流")
}

pub(super) fn has_workstream_context(lower: &str, start: usize, end: usize) -> bool {
    let before = &lower[..start];
    let after = &lower[end..];
    let after_trimmed = after.trim_start();
    let after_cues = [
        "workstream",
        "stream",
        "checkpoint",
        "owner",
        "工作流",
        "任务",
        "检查点",
    ];
    if after_cues.iter().any(|cue| after_trimmed.starts_with(cue)) {
        return true;
    }
    let before_tail: String = before
        .chars()
        .rev()
        .take(24)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    [
        "workstream",
        "stream",
        "checkpoint",
        "running ",
        "active ",
        "live ",
        "saved ",
        "continue ",
        "resume ",
        "pick up ",
        "继续",
        "恢复",
        "正在跑的",
        "活跃的",
        "上次的",
    ]
    .iter()
    .any(|cue| before_tail.contains(cue))
}

fn is_non_target_conjunct(word: &str) -> bool {
    word.is_empty()
        || word.contains('.')
        || matches!(
            word,
            "the"
                | "a"
                | "an"
                | "its"
                | "their"
                | "then"
                | "also"
                | "run"
                | "re-run"
                | "rerun"
                | "fix"
                | "check"
                | "verify"
                | "test"
                | "tests"
                | "build"
                | "inspect"
                | "audit"
                | "update"
                | "edit"
                | "add"
                | "remove"
                | "delete"
                | "push"
                | "commit"
                | "deploy"
                | "logs"
                | "log"
                | "output"
                | "errors"
                | "warnings"
                | "report"
                | "summary"
                | "status"
                | "don't"
                | "do"
                | "never"
                | "not"
                | "only"
                | "still"
                | "is"
                | "are"
                | "has"
                | "have"
                | "let"
                | "make"
                | "tell"
                | "ask"
                | "see"
                | "show"
                | "list"
                | "include"
                | "explain"
                | "translate"
                | "focus"
                | "finish"
                | "double-check"
                | "re-check"
        )
}

pub(super) fn has_coordinated_unknown_target(lower: &str, target_spans: &[(usize, usize)]) -> bool {
    // Anchor conjunction detection (`and`, `和`, `与`, `、`) directly to a matched
    // target span (`<known> and <other>`, `<known> 和 <other>`), avoiding false
    // positives on ordinary verb/file conjunctions (`fix bug and re-run`, `a.rs and b.rs`).
    for &(_, end) in target_spans {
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
            let candidate = after
                .trim_start()
                .strip_prefix("the ")
                .unwrap_or(after.trim_start())
                .split(|c: char| !is_ident_char(c) && c != '.')
                .next()
                .unwrap_or("")
                .trim_end_matches('.');
            if !is_non_target_conjunct(candidate) {
                return true;
            }
        }
    }
    // Count distinct owner-framed `项目` / `工作流` mentions while skipping compound nouns
    // like `项目配置` or `项目结构`.
    let owner_projects = lower
        .match_indices("项目")
        .filter(|&(idx, _)| !is_chinese_project_compound(&lower[idx + "项目".len()..]))
        .count();
    let owner_streams = lower.matches("工作流").count();
    owner_projects >= 2 || owner_streams >= 2
}
