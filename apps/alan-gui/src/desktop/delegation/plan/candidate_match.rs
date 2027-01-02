//! Identifier/path matching, owner-frame cue checks, workstream context, and
//! coordinated multi-target detection helpers for the P9.2 candidate planner.

use std::path::Path;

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
    const STREAM_CUES: &[&str] = &[
        "继续",
        "恢复",
        "重启",
        "检查",
        "查看",
        "看看",
        "打开",
        "验证",
        "测试",
        "运行",
        "排查",
        "参考",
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
        "顺便",
        "再",
        "同时",
        "以及",
    ];
    const PROJECT_CUES: &[&str] = &[
        "在", "让", "请", "看看", "检查", "查看", "修复", "修改", "审计", "汇报", "把", "对", "给",
        "测试", "运行", "参考", "打开", "验证", "排查", "重跑", "构建", "重构", "更新", "删除",
        "比较", "对比", "和", "与", "、", "顺便", "再", "同时", "以及",
    ];
    let cues = if is_stream { STREAM_CUES } else { PROJECT_CUES };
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
    const STREAM_CUES: &[&str] = &[
        "continue",
        "resume",
        "reopen",
        "open",
        "up",
        "check",
        "inspect",
        "verify",
        "audit",
        "test",
        "run",
        "build",
        "debug",
        "fix",
        "update",
        "review",
        "summarize",
        "compare",
        "tell",
        "ask",
        "on",
        "in",
        "of",
        "for",
        "to",
        "with",
        "from",
        "using",
        "and",
        "or",
    ];
    const PROJECT_CUES: &[&str] = &[
        "in",
        "on",
        "for",
        "of",
        "to",
        "with",
        "from",
        "using",
        "and",
        "or",
        "check",
        "inspect",
        "audit",
        "verify",
        "test",
        "run",
        "build",
        "debug",
        "fix",
        "edit",
        "update",
        "modify",
        "patch",
        "delete",
        "clean",
        "refactor",
        "review",
        "summarize",
        "compare",
        "open",
        "reopen",
        "deploy",
        "tell",
        "ask",
        "read",
        "search",
    ];
    let cues = if is_stream { STREAM_CUES } else { PROJECT_CUES };
    cues.contains(&cur)
}

pub(super) fn is_chinese_project_compound(after_project: &str) -> bool {
    const SUFFIXES: &[&str] = &[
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
        "日志",
        "测试",
        "进度",
        "状态",
        "代码",
        "文档",
        "脚本",
        "设置",
        "环境",
        "路径",
    ];
    SUFFIXES
        .iter()
        .any(|suffix| after_project.starts_with(suffix))
}

pub(super) fn is_chinese_project_pronoun_before(before_project: &str) -> bool {
    let trimmed = before_project.trim_end();
    ["这个", "那个", "该", "本", "此"]
        .iter()
        .any(|p| trimmed.ends_with(p))
}

fn is_chinese_stream_compound(after_stream: &str) -> bool {
    const SUFFIXES: &[&str] = &[
        "配置",
        "状态",
        "进度",
        "日志",
        "检查点",
        "管理",
        "列表",
        "模板",
        "定义",
        "规则",
    ];
    SUFFIXES
        .iter()
        .any(|suffix| after_stream.starts_with(suffix))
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
    let trimmed_before = before.trim_end();
    for modifier in ["上次的", "正在跑的", "活跃的", "当前运行的", "当前"] {
        if let Some(stripped) = trimmed_before.strip_suffix(modifier) {
            return !stripped.contains("如何") && !stripped.contains("怎么");
        }
    }
    for cue in ["继续", "恢复"] {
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
        "just",
        "please",
        "if",
        "when",
        "while",
        "until",
        "before",
        "after",
        "in",
        "on",
        "at",
        "to",
        "for",
        "with",
        "from",
        "into",
        "try",
        "give",
        "help",
        "we",
        "i",
        "you",
        "me",
        "us",
        "it",
        "they",
        "be",
        "notify",
        "reply",
        "revert",
        "ping",
        "email",
        "alert",
        "post",
        "note",
        "mention",
        "say",
        "record",
        "remember",
        "forget",
        "ignore",
        "double",
        "recheck",
        "retest",
        "rebuild",
        "restart",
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
    // Count distinct owner-framed `项目` / `工作流` mentions while skipping compound nouns,
    // back-references (`这个项目`, `这个工作流`), and repeated mentions of the same owner.
    let mut distinct_cn_owners: std::collections::BTreeSet<(&'static str, &str)> =
        std::collections::BTreeSet::new();
    for (idx, _) in lower.match_indices("项目") {
        let before = &lower[..idx];
        let after = &lower[idx + "项目".len()..];
        if is_chinese_project_compound(after) || is_chinese_project_pronoun_before(before) {
            continue;
        }
        let trimmed = before.trim_end();
        let tok_start = trimmed.rfind(|c: char| !is_ident_char(c)).map_or(0, |i| {
            i + trimmed[i..].chars().next().map_or(1, char::len_utf8)
        });
        let tok = &trimmed[tok_start..];
        if !tok.is_empty() {
            distinct_cn_owners.insert(("project", tok));
        }
    }
    for (idx, _) in lower.match_indices("工作流") {
        let before = &lower[..idx];
        let after = &lower[idx + "工作流".len()..];
        if is_chinese_stream_compound(after) || is_chinese_project_pronoun_before(before) {
            continue;
        }
        let trimmed = before.trim_end();
        let tok_start = trimmed.rfind(|c: char| !is_ident_char(c)).map_or(0, |i| {
            i + trimmed[i..].chars().next().map_or(1, char::len_utf8)
        });
        let tok = &trimmed[tok_start..];
        if !tok.is_empty() {
            distinct_cn_owners.insert(("stream", tok));
        }
    }
    distinct_cn_owners.len() >= 2
}
