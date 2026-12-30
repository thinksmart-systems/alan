//! Unified Zone 1 composer attachment chips (mounts, file references, large pastes),
//! per-scope prompt history, and restrained `!` Shell mode visual helpers.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;

use nsh_core::prelude::*;

use crate::components::*;
use crate::desktop::Target;
use crate::model::MountChip;
use crate::state::Store;

const PASTE_CHAR_THRESHOLD: usize = 800;
const PASTE_LINE_THRESHOLD: usize = 3;
const PROMPT_HISTORY_CAP: usize = 50;

mod recovery;
#[cfg(test)]
mod recovery_tests;

/// Structured file/line reference attached via `Ask Alan ⌘↩` or namespace picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReferenceChip {
    pub id: u64,
    pub reference: String,
    recipient: Option<crate::desktop::point::Recipient>,
    detached: bool,
    pub display_label: String,
    pub preview: String,
}

impl ReferenceChip {
    fn frozen(&self) -> bool {
        self.detached || self.recipient.is_some()
    }

    fn marker(&self) -> String {
        format!("〔ref {}〕", self.id)
    }
}

/// Structured large-paste block collapsed out of the composer textarea.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PasteChip {
    pub id: u64,
    pub index: usize,
    pub line_count: usize,
    pub char_count: usize,
    pub content: String,
}

impl PasteChip {
    pub(crate) fn label(&self) -> String {
        let unit = if self.line_count == 1 {
            "line"
        } else {
            "lines"
        };
        format!("Pasted #{} · +{} {unit}", self.index, self.line_count)
    }

    pub(crate) fn preview(&self) -> String {
        let mut out = String::new();
        for (idx, line) in self.content.lines().take(4).enumerate() {
            if idx > 0 {
                out.push('\n');
            }
            out.push_str(line);
        }
        let clipped: String = out.chars().take(220).collect();
        if self.content.chars().count() > 220 || self.content.lines().count() > 4 {
            format!("{clipped}…")
        } else {
            clipped
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ScopeChips {
    references: Vec<ReferenceChip>,
    pastes: Vec<PasteChip>,
    next_paste_index: usize,
}

impl ScopeChips {
    fn frozen(&self) -> String {
        let mut evidence = Vec::new();
        for r in self.references.iter().filter(|r| r.frozen()) {
            // add_observation validates a single JSON object. Keep its reviewed bytes.
            if let Some((kind, data)) = r.reference.split_once('\n') {
                evidence.push(format!(
                    r#"{{"marker":{},"kind":{},"data":{data}}}"#,
                    serde_json::json!(r.marker()),
                    serde_json::json!(kind)
                ));
            }
        }
        if evidence.is_empty() {
            return String::new();
        }
        format!(
            "{}[{}]",
            alan_agent_protocol::FROZEN_REFERENCES_HEADER,
            evidence.join(",")
        )
    }
}

/// Per-scope Zone 1 attachment store for file references and collapsed pastes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ComposerChips {
    next_id: u64,
    scopes: HashMap<String, ScopeChips>,
}

impl ComposerChips {
    fn alloc_id(&mut self) -> u64 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }

    pub(crate) fn add_reference(
        &mut self,
        scope: &str,
        reference: String,
        preview: String,
    ) -> bool {
        let label = reference_display_label(reference.trim());
        let tip = if preview.is_empty() {
            reference.trim().to_owned()
        } else {
            format!("{}\n{preview}", reference.trim())
        };
        self.add_named_reference(scope, reference, label, tip, None)
    }

    pub(crate) fn add_observation(
        &mut self,
        scope: &str,
        payload: String,
        label: String,
        preview: String,
        recipient: crate::desktop::point::Recipient,
    ) -> Result<bool, String> {
        if payload.len() > 16 * 1024
            || !payload.split_once('\n').is_some_and(|(_, json)| {
                !json.contains(['\n', '\r'])
                    && serde_json::from_str::<serde_json::Value>(json).is_ok_and(|v| v.is_object())
            })
        {
            return Err("This selection can’t be added. Try a smaller one.".into());
        }
        if self.scopes.get(scope).is_some_and(|entry| {
            entry
                .references
                .iter()
                .any(|r| r.frozen() && r.recipient.as_ref() != Some(&recipient))
        }) {
            return Err("Recipient changed. Review the attached items before adding more.".into());
        }
        if !self.add_named_reference(scope, payload, label, preview, Some(recipient)) {
            return Ok(false);
        }
        if let Some(entry) = self.scopes.get_mut(scope)
            && entry.frozen().len() > 16 * 1024
        {
            entry.references.pop();
            return Err("Attachments exceed 16 KiB. Remove an item or choose less text.".into());
        }
        Ok(true)
    }

    pub(crate) fn reviewed_payload(
        &self,
        store: Store,
        scope: &str,
        text: &str,
    ) -> Result<String, String> {
        if !crate::canvas::is_composer_command(text)
            && let Some(chips) = self.scopes.get(scope)
            && chips.references.iter().any(|r| {
                r.frozen()
                    && r.recipient
                        .as_ref()
                        .is_none_or(|to| !to.valid(store, scope))
            })
        {
            return Err("Recipient changed or unavailable. Your message hasn’t been sent. Review the attachments before sending.".into());
        }
        Ok(self.compose_payload(scope, text))
    }

    fn add_named_reference(
        &mut self,
        scope: &str,
        reference: String,
        display_label: String,
        preview: String,
        recipient: Option<crate::desktop::point::Recipient>,
    ) -> bool {
        let trimmed = reference.trim();
        if trimmed.is_empty() {
            return false;
        }
        let id = self.alloc_id();
        let entry = self.scopes.entry(scope.to_owned()).or_default();
        if entry.references.iter().any(|r| r.reference == trimmed) {
            return false;
        }
        entry.references.push(ReferenceChip {
            id,
            recipient,
            detached: false,
            display_label,
            reference: trimmed.to_owned(),
            preview,
        });
        true
    }

    pub(crate) fn remove_reference(&mut self, scope: &str, id: u64) {
        if let Some(entry) = self.scopes.get_mut(scope) {
            entry.references.retain(|r| r.id != id);
        }
    }

    pub(crate) fn detach_removed_markers(&mut self, scope: &str, prev: &str, next: &str) {
        if let Some(entry) = self.scopes.get_mut(scope) {
            entry.references.retain(|r| {
                let marker = r.marker();
                !r.frozen() || !prev.contains(&marker) || next.contains(&marker)
            });
        }
    }

    pub(crate) fn remove_paste(&mut self, scope: &str, id: u64) {
        if let Some(entry) = self.scopes.get_mut(scope) {
            entry.pastes.retain(|p| p.id != id);
        }
    }

    pub(crate) fn has_scope(&self, scope: &str) -> bool {
        self.scopes.contains_key(scope)
    }

    pub(crate) fn remove_scope(&mut self, scope: &str) {
        self.scopes.remove(scope);
    }

    pub(crate) fn has_any(&self, scope: &str) -> bool {
        self.scopes
            .get(scope)
            .is_some_and(|s| !s.references.is_empty() || !s.pastes.is_empty())
    }

    pub(crate) fn references(&self, scope: &str) -> Vec<ReferenceChip> {
        self.scopes
            .get(scope)
            .map(|s| s.references.clone())
            .unwrap_or_default()
    }

    pub(crate) fn pastes(&self, scope: &str) -> Vec<PasteChip> {
        self.scopes
            .get(scope)
            .map(|s| s.pastes.clone())
            .unwrap_or_default()
    }

    /// Detects a single pasted insertion with `> 800` chars OR `> 3` lines,
    /// stores it as a `PasteChip`, and returns the cleaned textarea content.
    pub(crate) fn maybe_extract_paste(
        &mut self,
        scope: &str,
        prev_text: &str,
        next_text: &str,
    ) -> Option<String> {
        if next_text.len() <= prev_text.len()
            || prev_text.trim_start().starts_with(['!', '/'])
            || next_text.trim_start().starts_with(['!', '/'])
        {
            return None;
        }
        let (prefix, suffix) = common_affix_bytes(prev_text, next_text);
        let ins_end = next_text.len().saturating_sub(suffix);
        if ins_end <= prefix {
            return None;
        }
        let inserted = &next_text[prefix..ins_end];
        let char_count = inserted.chars().count();
        let line_count = inserted.lines().count().max(1);
        if char_count <= PASTE_CHAR_THRESHOLD && line_count <= PASTE_LINE_THRESHOLD {
            return None;
        }
        let id = self.alloc_id();
        let entry = self.scopes.entry(scope.to_owned()).or_default();
        entry.next_paste_index += 1;
        entry.pastes.push(PasteChip {
            id,
            index: entry.next_paste_index,
            line_count,
            char_count,
            content: inserted.to_owned(),
        });
        Some(format!(
            "{}{}",
            &next_text[..prefix],
            &next_text[next_text.len() - suffix..]
        ))
    }

    /// Expands attached reference + paste chips around `text` without disturbing
    /// `!` shell commands or `/` slash commands.
    pub(crate) fn compose_payload(&self, scope: &str, text: &str) -> String {
        if crate::canvas::is_composer_command(text) {
            return text.to_owned();
        }
        let Some(entry) = self.scopes.get(scope) else {
            return text.to_owned();
        };
        if entry.references.is_empty() && entry.pastes.is_empty() {
            return text.to_owned();
        }
        let mut head = text.trim().to_owned();
        for r in entry.references.iter().filter(|r| !r.frozen()) {
            if !head.is_empty() {
                head.push(' ');
            }
            head.push_str(&r.reference);
        }
        let mut blocks = Vec::new();
        if !head.is_empty() {
            blocks.push(head);
        }
        for p in &entry.pastes {
            blocks.push(p.content.clone());
        }
        let evidence = entry.frozen();
        if !evidence.is_empty() {
            if blocks
                .first()
                .is_some_and(|s| s.trim_start().starts_with(['!', '/', ':']))
                && text.trim().is_empty()
            {
                blocks.insert(0, "Pasted text".into());
            }
            blocks.push(evidence);
        }
        blocks.join("\n\n")
    }
}

#[derive(Clone, Debug)]
struct Submission {
    sent: String,
    snapshot: Option<(String, ScopeChips)>,
}

#[derive(Clone, Debug, Default)]
struct ScopeHistory {
    entries: VecDeque<Submission>,
    cursor: Option<usize>,
    saved_draft: String,
}

/// Per-scope ring buffer (cap 50) for empty-input `ArrowUp`/`ArrowDown` prompt recall.
#[derive(Clone, Debug, Default)]
pub(crate) struct PromptHistory {
    scopes: HashMap<String, ScopeHistory>,
}

impl PromptHistory {
    #[cfg(test)]
    pub(crate) fn record(&mut self, scope: &str, text: &str) {
        self.append(
            scope,
            Submission {
                sent: text.trim().into(),
                snapshot: None,
            },
        );
    }

    fn append(&mut self, scope: &str, submission: Submission) {
        if submission.sent.trim().is_empty() {
            return;
        }
        let entry = self.scopes.entry(scope.to_owned()).or_default();
        if entry
            .entries
            .back()
            .is_some_and(|prev| prev.sent == submission.sent)
        {
            entry.entries.pop_back();
        }
        if entry.entries.len() >= PROMPT_HISTORY_CAP {
            entry.entries.pop_front();
        }
        entry.entries.push_back(submission);
        entry.cursor = None;
        entry.saved_draft.clear();
    }

    #[cfg(test)]
    pub(crate) fn is_browsing(&self, scope: &str) -> bool {
        self.scopes.get(scope).is_some_and(|s| s.cursor.is_some())
    }

    pub(crate) fn reset_cursor(&mut self, scope: &str) {
        if let Some(entry) = self.scopes.get_mut(scope) {
            entry.cursor = None;
            entry.saved_draft.clear();
        }
    }

    pub(crate) fn remove_scope(&mut self, scope: &str) {
        self.scopes.remove(scope);
    }

    pub(crate) fn migrate_scope(&mut self, from: &str, to: &str) {
        if from == to {
            return;
        }
        let Some(source) = self.scopes.remove(from) else {
            return;
        };
        for entry in source.entries {
            self.append(to, entry);
        }
    }

    #[cfg(test)]
    pub(crate) fn has_scope(&self, scope: &str) -> bool {
        self.scopes.contains_key(scope)
    }

    pub(crate) fn step_up(&mut self, scope: &str, current: &str) -> Option<String> {
        let entry = self.scopes.get_mut(scope)?;
        if entry.entries.is_empty() {
            return None;
        }
        let next_idx = match entry.cursor {
            None => {
                if !current.is_empty() {
                    return None;
                }
                entry.saved_draft = current.to_owned();
                entry.entries.len() - 1
            }
            Some(idx) => idx.saturating_sub(1),
        };
        entry.cursor = Some(next_idx);
        entry.entries.get(next_idx).map(|item| item.sent.clone())
    }

    pub(crate) fn step_down(&mut self, scope: &str) -> Option<String> {
        let entry = self.scopes.get_mut(scope)?;
        let cur = entry.cursor?;
        if cur + 1 < entry.entries.len() {
            let next_idx = cur + 1;
            entry.cursor = Some(next_idx);
            entry.entries.get(next_idx).map(|item| item.sent.clone())
        } else {
            entry.cursor = None;
            Some(std::mem::take(&mut entry.saved_draft))
        }
    }
}

pub(crate) fn live_scope_key(store: Store) -> String {
    if let Some((key, agent)) = store.with_focused(|i| (i.key().to_owned(), i.agent_path())) {
        format!("agent:{key}:{agent}")
    } else if let Some(p) = store.focused_project() {
        format!("project:{}", p.project_key)
    } else {
        "live:none".to_owned()
    }
}

pub(crate) fn live_scope_key_untracked(store: Store) -> String {
    if let Some((key, agent)) =
        store.with_focused_untracked(|i| (i.key().to_owned(), i.agent_path()))
    {
        format!("agent:{key}:{agent}")
    } else if let Some(p) = untracked(|| store.focused_project()) {
        format!("project:{}", p.project_key)
    } else {
        "live:none".to_owned()
    }
}

pub(crate) fn target_scope_key(target: &Target) -> String {
    match target {
        Target::Agent(boot, agent) => format!("agent:{boot}:{agent}"),
        Target::Project(key) => format!("project:{key}"),
        _ => "live:none".to_owned(),
    }
}

pub(crate) fn draft_scope_key(id: u64) -> String {
    format!("draft:{id}")
}

fn reference_display_label(reference: &str) -> String {
    let raw = reference.strip_prefix('@').unwrap_or(reference);
    raw.rsplit('/').next().unwrap_or(raw).to_owned()
}

fn common_affix_bytes(a: &str, b: &str) -> (usize, usize) {
    let mut prefix = 0usize;
    for (ca, cb) in a.chars().zip(b.chars()) {
        if ca != cb {
            break;
        }
        prefix += ca.len_utf8();
    }
    let a_rem = &a[prefix..];
    let b_rem = &b[prefix..];
    let mut suffix = 0usize;
    for (ca, cb) in a_rem.chars().rev().zip(b_rem.chars().rev()) {
        if ca != cb {
            break;
        }
        suffix += ca.len_utf8();
    }
    (prefix, suffix)
}

pub fn decode_file_url(uri: &str) -> Option<PathBuf> {
    let trimmed = uri.trim();
    let without_query = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
    let raw_path = if let Some(rest) = without_query.strip_prefix("file://localhost/") {
        format!("/{rest}")
    } else if let Some(rest) = without_query.strip_prefix("file:///") {
        format!("/{rest}")
    } else if without_query.starts_with('/') {
        without_query.to_string()
    } else {
        return None;
    };
    let mut bytes = Vec::with_capacity(raw_path.len());
    let raw_bytes = raw_path.as_bytes();
    let mut i = 0;
    while i < raw_bytes.len() {
        if raw_bytes[i] == b'%' && i + 2 < raw_bytes.len() {
            let hex = std::str::from_utf8(&raw_bytes[i + 1..i + 3]).ok()?;
            if let Ok(b) = u8::from_str_radix(hex, 16) {
                bytes.push(b);
                i += 3;
                continue;
            }
        }
        bytes.push(raw_bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8(bytes).ok()?;
    let trimmed_path = if decoded.len() > 1 {
        decoded.trim_end_matches('/')
    } else {
        decoded.as_str()
    };
    Some(PathBuf::from(trimmed_path))
}

pub(crate) fn handle_dropped_files(store: Store, uris: &[String]) {
    for uri in uris {
        if let Some(path) = decode_file_url(uri) {
            store.add_mount_chip(path, false);
        }
    }
}

fn chip_close_btn(on_remove: impl Fn() + 'static) -> View {
    row()
        .w(px(18.0))
        .h(px(18.0))
        .justify_center()
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
        .on_press(on_remove)
        .child(symbol_sized(
            include_str!("../../assets/iconmcp/close.path"),
            11.0,
            ink::muted,
        ))
}

fn chip_shell() -> View {
    row()
        .gap(px(5.0))
        .h(px(24.0))
        .pl(px(7.0))
        .pr(px(3.0))
        .rounded(px(R_SM))
        .border_1()
        .border_color(ink::line)
        .bg(ink::well)
}

pub(crate) fn mount_chip_view(store: Store, chip: MountChip) -> View {
    let toggle_path = chip.path.clone();
    let remove_path = chip.path.clone();
    let full = chip.path.display().to_string();
    let (mode_fg, mode_bg) = if chip.read_write {
        (ink::wait(), ink::warn_wash())
    } else {
        (ink::muted(), ink::select())
    };
    chip_shell()
        .tooltip(crate::desktop::hint(format!(
            "{full} · Click to toggle RO/RW"
        )))
        .child(
            row()
                .gap(px(5.0))
                .cursor_pointer()
                .on_press(move || store.toggle_mount_chip_rw(&toggle_path))
                .child(symbol_sized(
                    include_str!("../../assets/iconmcp/folder.path"),
                    12.0,
                    ink::muted,
                ))
                .child(mono_small(chip.display_name()).text_color(ink::text))
                .child(tag_toned(chip.mode_label(), mode_fg, mode_bg)),
        )
        .child(chip_close_btn(move || {
            store.remove_mount_chip(&remove_path)
        }))
}

fn reference_chip_view(store: Store, scope: String, chip: ReferenceChip) -> View {
    let id = chip.id;
    let marker = chip.marker();
    let frozen = chip.frozen();
    let tip = chip.preview;
    let mut shell = chip_shell()
        .tooltip(crate::desktop::hint(tip))
        .child(symbol_sized(
            include_str!("../../assets/iconmcp/file-code.path"),
            12.0,
            ink::accent,
        ))
        .child(mono_small(chip.display_label).text_color(ink::text));
    if frozen {
        let key = scope.clone();
        let tag = marker.clone();
        let lookup = scope.clone();
        let to = computed(move || {
            store.composer_chips.with(|all| {
                let chip = all
                    .scopes
                    .get(&lookup)?
                    .references
                    .iter()
                    .find(|r| r.id == id)?;
                chip.recipient.clone().filter(|r| r.valid(store, &lookup))
            })
        });
        shell = shell.child(
            button_sized(
                move || {
                    if to.get().is_some() {
                        tag.clone()
                    } else {
                        "Review".into()
                    }
                },
                Tone::Quiet,
                BtnSize::Xs,
                move || {
                    if let Some(dest) = to.get_untracked() {
                        dest.mark(store, &key, &format!("〔ref {id}〕"), false);
                    } else {
                        store.review_observations(key.clone());
                    }
                },
            )
            .accessible(true)
            .role(AccessibilityRole::Button)
            .label("Insert at caret or review changed destination"),
        );
    }
    shell.child(chip_close_btn(move || {
        if frozen
            && let Some(to) = chip.recipient.clone().or_else(|| {
                crate::desktop::point::Recipient::current(store)
                    .filter(|to| to.valid(store, &scope))
            })
        {
            to.mark(store, &scope, &marker, true);
        }
        store
            .composer_chips
            .update(|c| c.remove_reference(&scope, id));
    }))
}

fn paste_chip_view(store: Store, scope: String, chip: PasteChip) -> View {
    let id = chip.id;
    let label = chip.label();
    let tip = format!("{} chars\n{}", chip.char_count, chip.preview());
    chip_shell()
        .tooltip(crate::desktop::hint(tip))
        .child(symbol_sized(
            include_str!("../../assets/iconmcp/clipboard.path"),
            12.0,
            ink::muted,
        ))
        .child(small(label).text_color(ink::text))
        .child(chip_close_btn(move || {
            store.composer_chips.update(|c| c.remove_paste(&scope, id));
        }))
}

/// Unified Zone 1 chip strip. Collapses to `0px` when no chips are attached.
pub(crate) fn chips_strip(
    store: Store,
    scope: impl Fn() -> String + Copy + 'static,
    show_mounts_hint: bool,
) -> View {
    let has_any = move || {
        !store.mount_chips.with(Vec::is_empty) || store.composer_chips.with(|c| c.has_any(&scope()))
    };
    view().child(when(has_any, move || {
        row()
            .px(px(10.0))
            .pt(px(8.0))
            .pb(px(2.0))
            .gap(px(6.0))
            .flex_wrap()
            .child(each(
                move || store.mount_chips.get(),
                |c: &MountChip| (c.path.clone(), c.read_write),
                move |item, _| mount_chip_view(store, item.get()),
            ))
            .child(each(
                move || store.composer_chips.with(|c| c.references(&scope())),
                |r: &ReferenceChip| r.id,
                move |item, _| reference_chip_view(store, scope(), item.get()),
            ))
            .child(each(
                move || store.composer_chips.with(|c| c.pastes(&scope())),
                |p: &PasteChip| p.id,
                move |item, _| paste_chip_view(store, scope(), item.get()),
            ))
            .child(when(
                move || show_mounts_hint && !store.mount_chips.with(Vec::is_empty),
                || caption("Click RO/RW to toggle"),
            ))
    }))
}

/// Resets history cursor, extracts any large paste into a `PasteChip`, and returns the text to store.
pub(crate) fn apply_draft_input(store: Store, scope: &str, prev: &str, next: &str) -> String {
    store.prompt_history.with(|h| h.reset_cursor(scope));
    let mut cleaned = None;
    store.composer_chips.update(|c| {
        cleaned = c.maybe_extract_paste(scope, prev, next);
        c.detach_removed_markers(scope, prev, cleaned.as_deref().unwrap_or(next));
    });
    cleaned.unwrap_or_else(|| next.to_owned())
}

/// Restrained recessed frame shift when leading `!` Shell mode is active.
pub(crate) fn style_composer_frame(
    frame: View,
    is_cmd: impl Fn() -> bool + Copy + 'static,
) -> View {
    frame
        .bg(move || if is_cmd() { ink::well() } else { ink::card() })
        .border_color(move || {
            if is_cmd() {
                ink::line_strong()
            } else {
                ink::line()
            }
        })
}

/// Compact `! Shell` indicator shown on Zone 2 left edge when leading `!` is active.
pub(crate) fn shell_mode_badge(is_cmd: impl Fn() -> bool + Copy + 'static) -> View {
    view().child(when(is_cmd, || {
        row()
            .h(px(22.0))
            .px(px(6.0))
            .gap(px(4.0))
            .rounded(px(5.0))
            .bg(ink::select)
            .flex_shrink_0()
            .child(symbol_sized(
                include_str!("../../assets/iconmcp/terminal.path"),
                12.0,
                ink::accent,
            ))
            .child(mono_small("Shell").text_color(ink::accent))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_extraction_triggers_on_large_char_or_line_threshold_and_ignores_typing() {
        let mut chips = ComposerChips::default();
        assert_eq!(chips.maybe_extract_paste("s", "hel", "hello"), None);
        assert_eq!(chips.maybe_extract_paste("s", "a\nb", "a\nb\nc"), None);

        // > 3 lines triggers extraction and preserves surrounding text.
        let pasted = "line1\nline2\nline3\nline4";
        let cleaned = chips
            .maybe_extract_paste("s", "check: ", &format!("check: {pasted}"))
            .expect("multi-line paste");
        assert_eq!(cleaned, "check: ");
        let pastes = chips.pastes("s");
        assert_eq!(pastes.len(), 1);
        assert_eq!(pastes[0].label(), "Pasted #1 · +4 lines");

        // > 800 chars on a single line triggers extraction.
        let long = "x".repeat(805);
        let cleaned2 = chips
            .maybe_extract_paste("s", "", &long)
            .expect("long char paste");
        assert_eq!(cleaned2, "");
        assert_eq!(chips.pastes("s").len(), 2);
        assert_eq!(chips.pastes("s")[1].label(), "Pasted #2 · +1 line");
    }

    #[test]
    fn reference_chips_dedup_format_label_and_expand_payload_cleanly() {
        let mut chips = ComposerChips::default();
        assert!(chips.add_reference(
            "s",
            "@/mnt/work/src/surface.rs:12-24".into(),
            "let x = 1;".into()
        ));
        assert!(!chips.add_reference("s", "@/mnt/work/src/surface.rs:12-24".into(), "dup".into()));
        assert_eq!(chips.references("s")[0].display_label, "surface.rs:12-24");

        // Shell and slash commands pass through untouched.
        assert_eq!(chips.compose_payload("s", "!git status"), "!git status");
        assert_eq!(chips.compose_payload("s", "/model"), "/model");

        // Normal prompt expands references and pastes.
        let _ = chips.maybe_extract_paste("s", "", "a\nb\nc\nd");
        let payload = chips.compose_payload("s", "Explain");
        chips.exchange("s", None);
        assert_eq!(
            payload,
            "Explain @/mnt/work/src/surface.rs:12-24\n\na\nb\nc\nd"
        );
        assert!(!chips.has_any("s"));
    }

    #[test]
    fn prompt_history_steps_up_down_and_restores_original_draft() {
        let mut hist = PromptHistory::default();
        hist.record("s", "first");
        hist.record("s", "second");
        hist.record("s", "second"); // dedup consecutive
        // Non-empty draft does not hijack ArrowUp.
        assert_eq!(hist.step_up("s", "typing"), None);
        assert_eq!(hist.step_up("s", "").as_deref(), Some("second"));
        assert!(hist.is_browsing("s"));
        assert_eq!(hist.step_up("s", "second").as_deref(), Some("first"));
        assert_eq!(hist.step_down("s").as_deref(), Some("second"));
        assert_eq!(hist.step_down("s").as_deref(), Some(""));
        assert!(!hist.is_browsing("s"));
    }

    #[test]
    fn paste_extraction_ignores_shell_and_slash_mode_inputs() {
        let mut chips = ComposerChips::default();
        let multi = "echo 1\necho 2\necho 3\necho 4";
        let long = "a".repeat(850);

        // Typing `!` then pasting >3 lines or >800 chars stays inline and is never orphaned.
        assert_eq!(
            chips.maybe_extract_paste("s", "!", &format!("!{multi}")),
            None
        );
        assert_eq!(
            chips.maybe_extract_paste("s", "  !", &format!("  !{long}")),
            None
        );
        // Pasting a `!` or `/` command into an empty draft also stays inline.
        assert_eq!(
            chips.maybe_extract_paste("s", "", &format!("!{multi}")),
            None
        );
        assert_eq!(
            chips.maybe_extract_paste("s", "/", &format!("/posture {long}")),
            None
        );
        assert_eq!(
            chips.maybe_extract_paste("s", "", &format!("/cmd\n{multi}")),
            None
        );
        assert!(chips.pastes("s").is_empty());
        assert_eq!(
            chips.compose_payload("s", &format!("!{multi}")),
            format!("!{multi}")
        );
    }

    #[test]
    fn live_scope_key_tracks_focus_and_agent_switches_reactively() {
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            let b1 = crate::agent_bridge::tests::mock_live_instance("b1", "/agent/8", "/agent/8");
            let b2 = crate::agent_bridge::tests::mock_live_instance("b2", "/agent/20", "/agent/20");
            store.instances.set(vec![b1, b2]);
            store.focus.set(Some("b1".into()));

            let has_chips = computed(move || {
                let scope = live_scope_key(store);
                store.composer_chips.with(|c| c.has_any(&scope))
            });
            assert!(!has_chips.get());

            store.composer_chips.update(|c| {
                c.add_reference("agent:b1:/agent/8", "@/mnt/work/a.rs".into(), String::new());
            });
            assert!(has_chips.get());
            assert_eq!(live_scope_key_untracked(store), "agent:b1:/agent/8");

            // Switch to child /agent/12 on the same boot: reactive memo MUST update.
            store.instances.update(|list| {
                list[0].agent = Some("/agent/12".into());
            });
            assert_eq!(live_scope_key_untracked(store), "agent:b1:/agent/12");
            assert!(!has_chips.get());

            // Attach a paste chip on /agent/12 -> becomes true.
            store.composer_chips.update(|c| {
                let _ = c.maybe_extract_paste("agent:b1:/agent/12", "", "1\n2\n3\n4");
            });
            assert!(has_chips.get());

            // Switch focus to boot b2 -> becomes false reactively.
            store.focus.set(Some("b2".into()));
            assert_eq!(live_scope_key_untracked(store), "agent:b2:/agent/20");
            assert!(!has_chips.get());

            // Switch focus back to b1 -> becomes true reactively.
            store.focus.set(Some("b1".into()));
            assert!(has_chips.get());
        });
    }

    #[test]
    fn scope_cleanup_and_history_migration_leave_no_leaked_scopes() {
        let mut chips = ComposerChips::default();
        let _ = chips.maybe_extract_paste("draft:7", "", "a\nb\nc\nd");
        assert!(chips.has_scope("draft:7"));
        chips.remove_scope("draft:7");
        assert!(!chips.has_scope("draft:7"));
        assert!(!chips.has_any("draft:7"));

        let mut hist = PromptHistory::default();
        hist.record("draft:7", "first task");
        hist.record("draft:7", "second task");
        hist.migrate_scope("draft:7", "agent:b1:/agent/9");
        assert!(!hist.has_scope("draft:7"));
        assert!(hist.has_scope("agent:b1:/agent/9"));
        assert_eq!(
            hist.step_up("agent:b1:/agent/9", "").as_deref(),
            Some("second task")
        );
        assert_eq!(
            hist.step_up("agent:b1:/agent/9", "second task").as_deref(),
            Some("first task")
        );
        hist.remove_scope("agent:b1:/agent/9");
        assert!(!hist.has_scope("agent:b1:/agent/9"));
    }
}
