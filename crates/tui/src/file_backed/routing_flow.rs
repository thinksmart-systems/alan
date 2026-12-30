//! Host-adapted provider routing controls and the interactive /routing modal.

use std::cell::Cell;
use std::sync::Arc;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{
    Frame,
    style::Modifier,
    text::{Line, Span},
    widgets::Paragraph,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::composer::Composer;

use super::{
    FileBackedApp,
    app::Notice,
    model::safe,
    quota_view,
    routing::{
        RoutingCandidate, RoutingControl, RoutingControlHandler, RoutingOverview, RoutingPool,
        RoutingResult, RoutingRole,
    },
};

/// Default stale-while-revalidate TTL in seconds when opening `/quota`.
pub(super) const SWR_STALE_SECS: u64 = 120;

#[path = "routing_flow_edit.rs"]
mod edit;

use edit::{
    PoolDraft, pool_candidate_picker_items, pool_editor_key, pool_editor_labels,
    role_target_entries,
};

pub(super) type RoutingTasks = tokio::task::JoinSet<(u64, bool, Result<RoutingResult, String>)>;

pub(super) fn dispatch(
    flow: &mut RoutingFlowState,
    handler: &RoutingControlHandler,
    tasks: &mut RoutingTasks,
) {
    if let Some(control) = flow.request.take() {
        let generation = flow.generation;
        let handler = Arc::clone(handler);
        tasks.spawn(async move {
            let result = handler(control).await.map_err(|error| format!("{error:#}"));
            (generation, false, result)
        });
    }
    if let Some(control) = flow.bg_request.take() {
        let generation = flow.bg_generation;
        let handler = Arc::clone(handler);
        tasks.spawn(async move {
            let result = handler(control).await.map_err(|error| format!("{error:#}"));
            (generation, true, result)
        });
    }
}

#[derive(Clone, Copy)]
enum Section {
    Accounts,
    Roles,
    Pools,
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Self::Accounts => "Accounts",
            Self::Roles => "Roles",
            Self::Pools => "Pools",
        }
    }

    fn cycle(self, backward: bool) -> Self {
        let sections = [Self::Accounts, Self::Roles, Self::Pools];
        sections[(self as usize + if backward { 2 } else { 1 }) % sections.len()]
    }
}

#[derive(Clone)]
enum Page {
    Section(Section),
    Account(String),
    Role(RoutingRole),
    PickRoleTarget(RoutingRole),
    Pool(String),
    PoolEditor(Box<PoolDraft>),
    PickPoolCandidate,
    Edit(Box<Edit>),
    Confirm {
        prompt: String,
        command: RoutingControl,
    },
}

#[derive(Clone)]
enum Edit {
    Role(RoutingRole, Composer),
    PoolName(Composer),
    ManualCandidate(Composer),
}

impl Edit {
    fn input(&mut self) -> &mut Composer {
        match self {
            Self::Role(_, input) | Self::PoolName(input) | Self::ManualCandidate(input) => input,
        }
    }
}

enum EntryAction {
    Open(Page),
    Request(RoutingControl),
    Back,
}

struct Entry {
    label: String,
    action: EntryAction,
}

impl Entry {
    fn open(label: impl Into<String>, page: Page) -> Self {
        Self {
            label: label.into(),
            action: EntryAction::Open(page),
        }
    }

    fn request(label: impl Into<String>, control: RoutingControl) -> Self {
        Self {
            label: label.into(),
            action: EntryAction::Request(control),
        }
    }

    fn confirm(label: &str, prompt: String, command: RoutingControl) -> Self {
        Self::open(label, Page::Confirm { prompt, command })
    }
}

#[derive(Clone, Default)]
pub(super) struct RoutingFlowState {
    pub(super) available: bool,
    pages: Vec<(Page, usize)>,
    overview: Option<RoutingOverview>,
    generation: u64,
    request: Option<RoutingControl>,
    applying: Option<RoutingControl>,
    auto_swr_pending: bool,
    bg_generation: u64,
    bg_request: Option<RoutingControl>,
    bg_refreshing: bool,
    detail_scroll: usize,
    detail_max_scroll: Cell<Option<usize>>,
    feedback: Option<(String, bool)>,
}

impl RoutingFlowState {
    pub(super) fn is_active(&self) -> bool {
        !self.pages.is_empty()
    }

    fn begin(&mut self, control: RoutingControl) {
        self.generation += 1;
        self.feedback = None;
        self.applying = Some(control.clone());
        self.request = Some(control);
        // Any explicit user action supersedes a pending background SWR refresh.
        self.bg_generation += 1;
        self.bg_request = None;
        self.bg_refreshing = false;
    }

    fn reset_detail_scroll(&mut self) {
        self.detail_scroll = 0;
        self.detail_max_scroll.set(None);
    }

    fn scroll_details(&mut self, delta: isize) {
        let bound = self.detail_max_scroll.get();
        let current = match bound {
            Some(max) => self.detail_scroll.min(max),
            None => self.detail_scroll,
        };
        let next = if delta >= 0 {
            current.saturating_add(delta.unsigned_abs())
        } else {
            current.saturating_sub(delta.unsigned_abs())
        };
        self.detail_scroll = match bound {
            Some(max) => next.min(max),
            None => next,
        };
    }

    fn back(&mut self) {
        self.pages.pop();
        self.feedback = None;
        self.reset_detail_scroll();
        if self.pages.is_empty() {
            self.auto_swr_pending = false;
            self.bg_generation += 1;
            self.bg_request = None;
            self.bg_refreshing = false;
        }
    }

    /// Return whether the matching operation updated the overview.
    pub(super) fn apply(&mut self, generation: u64, result: Result<RoutingResult, String>) -> bool {
        if generation != self.generation || !self.is_active() {
            return false;
        }
        let Some(control) = self.applying.take() else {
            return false;
        };
        match result {
            Ok(result) => {
                let trigger_swr = self.auto_swr_pending
                    && matches!(control, RoutingControl::Overview)
                    && quota_view::needs_swr_refresh(
                        &result.overview,
                        quota_view::unix_now(),
                        SWR_STALE_SECS,
                    );
                self.auto_swr_pending = false;
                self.overview = Some(result.overview);
                if trigger_swr {
                    self.bg_generation += 1;
                    self.bg_refreshing = true;
                    self.bg_request = Some(RoutingControl::RefreshStaleQuotas {
                        account: None,
                        stale_secs: SWR_STALE_SECS,
                    });
                }
                match control {
                    RoutingControl::RemovePool { .. } => {
                        self.back();
                        self.back();
                    }
                    RoutingControl::SetRole { .. } => {
                        while matches!(
                            self.pages.last(),
                            Some((
                                Page::Confirm { .. } | Page::Edit(_) | Page::PickRoleTarget(_),
                                _
                            ))
                        ) {
                            self.back();
                        }
                    }
                    RoutingControl::CreatePool { .. } | RoutingControl::UpdatePool { .. } => {
                        self.back()
                    }
                    _ => {}
                }
                let default_notice = match control {
                    RoutingControl::Overview | RoutingControl::RefreshStaleQuotas { .. } => None,
                    RoutingControl::RefreshQuotas { .. } => Some("Quota refresh requested."),
                    RoutingControl::SetRole { .. } => Some("Role binding saved."),
                    RoutingControl::SetPoolPin { .. }
                    | RoutingControl::ClearPoolAffinity { .. } => Some("Pool affinity updated."),
                    RoutingControl::CreatePool { .. } => Some("Pool created."),
                    RoutingControl::UpdatePool { .. } => Some("Pool updated."),
                    RoutingControl::RemovePool { .. } => Some("Pool removed."),
                };
                self.feedback = result
                    .notice
                    .map(|notice| (safe(&notice), false))
                    .or_else(|| default_notice.map(|notice| (notice.into(), false)));
                true
            }
            Err(error) => {
                self.auto_swr_pending = false;
                self.feedback = Some((safe(&error), true));
                false
            }
        }
    }

    /// Apply a completed non-blocking background SWR refresh without disturbing navigation.
    pub(super) fn apply_bg(
        &mut self,
        generation: u64,
        result: Result<RoutingResult, String>,
    ) -> bool {
        if generation != self.bg_generation || !self.is_active() {
            return false;
        }
        self.bg_refreshing = false;
        if let Ok(result) = result {
            self.overview = Some(result.overview);
            true
        } else {
            false
        }
    }

    fn entries(&self, page: &Page) -> Vec<Entry> {
        let Some(overview) = &self.overview else {
            return vec![Entry::request("Retry", RoutingControl::Overview)];
        };
        match page {
            Page::Section(Section::Accounts) => overview
                .accounts
                .iter()
                .map(|account| {
                    Entry::open(
                        format!(
                            "{}  ·  {}  ·  {}  ·  {}",
                            safe(&account.id),
                            safe(&account.provider),
                            summary(account.model.as_deref(), "model unknown"),
                            account.quota_label()
                        ),
                        Page::Account(account.id.clone()),
                    )
                })
                .chain(std::iter::once(Entry::request(
                    "Refresh all quotas",
                    RoutingControl::RefreshQuotas { account: None },
                )))
                .collect(),
            Page::Section(Section::Roles) => RoutingRole::ALL
                .into_iter()
                .map(|role| {
                    let target = overview.roles.get(&role).map(|t| display_role_target(t));
                    Entry::open(
                        format!(
                            "{}  ·  {}",
                            role.as_str(),
                            summary(target.as_deref(), "withheld")
                        ),
                        Page::Role(role),
                    )
                })
                .collect(),
            Page::Section(Section::Pools) => overview
                .pools
                .iter()
                .map(|pool| {
                    Entry::open(
                        format!(
                            "{}  ·  {}  ·  {} candidates",
                            safe(&pool.id),
                            safe(&pool.strategy),
                            pool.candidates.len()
                        ),
                        Page::Pool(pool.id.clone()),
                    )
                })
                .chain(std::iter::once(Entry::open(
                    "Create pool",
                    Page::PoolEditor(Box::new(PoolDraft::new_blank())),
                )))
                .collect(),
            Page::Account(id) => vec![Entry::request(
                "Refresh quota",
                RoutingControl::RefreshQuotas {
                    account: Some(id.clone()),
                },
            )],
            Page::Role(role) => {
                let mut entries = vec![Entry::open("Bind role", Page::PickRoleTarget(*role))];
                if *role == RoutingRole::System1 && !overview.accounts.is_empty() {
                    entries.push(Entry::open(
                        "Create calibrated_first fallback pool",
                        Page::PoolEditor(Box::new(PoolDraft::for_system1_fallback(overview))),
                    ));
                }
                if overview.roles.contains_key(role) {
                    entries.push(Entry::confirm(
                        "Withhold role",
                        format!("Withhold the {} role?", role.as_str()),
                        RoutingControl::SetRole {
                            role: *role,
                            target: None,
                        },
                    ));
                }
                entries
            }
            Page::PickRoleTarget(role) => role_target_entries(overview, *role),
            Page::Pool(id) => overview
                .pools
                .iter()
                .find(|pool| pool.id == *id)
                .map(|pool| pool_entries(pool, overview))
                .unwrap_or_default(),
            Page::PoolEditor(draft) => pool_editor_labels(draft)
                .into_iter()
                .map(|label| Entry {
                    label,
                    action: EntryAction::Back,
                })
                .collect(),
            Page::PickPoolCandidate => pool_candidate_picker_items(overview)
                .into_iter()
                .map(|(label, _)| Entry {
                    label,
                    action: EntryAction::Back,
                })
                .collect(),
            Page::Confirm { command, .. } => vec![
                Entry {
                    label: "Cancel".into(),
                    action: EntryAction::Back,
                },
                Entry::request("Confirm", command.clone()),
            ],
            Page::Edit(_) => Vec::new(),
        }
    }

    fn key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Enter && key.kind == KeyEventKind::Repeat {
            return;
        }
        if key.code == KeyCode::Esc
            || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
        {
            if self
                .applying
                .as_ref()
                .is_none_or(|control| *control == RoutingControl::Overview)
            {
                self.applying = None;
                self.request = None;
                self.back();
            }
            return;
        }
        if self.applying.is_some() {
            return;
        }
        let Some((page, selected)) = self.pages.last() else {
            return;
        };
        match page {
            Page::Edit(_) => {
                edit::edit_key(self, key);
                return;
            }
            Page::PoolEditor(_) => {
                pool_editor_key(self, key);
                return;
            }
            Page::PickPoolCandidate => {
                edit::pick_pool_candidate_key(self, key);
                return;
            }
            _ => {}
        }
        if let Page::Section(section) = page
            && matches!(
                key.code,
                KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right
            )
        {
            let section = section.cycle(matches!(key.code, KeyCode::BackTab | KeyCode::Left));
            self.pages[0] = (Page::Section(section), 0);
            self.feedback = None;
            self.reset_detail_scroll();
            return;
        }

        let entries = self.entries(page);
        let index = (*selected).min(entries.len().saturating_sub(1));
        match key.code {
            KeyCode::Up | KeyCode::Down | KeyCode::Home | KeyCode::End => {
                let last = entries.len().saturating_sub(1);
                if let Some(current) = self.pages.last_mut() {
                    current.1 = match key.code {
                        KeyCode::Up => index.saturating_sub(1),
                        KeyCode::Down => (index + 1).min(last),
                        KeyCode::Home => 0,
                        _ => last,
                    };
                }
            }
            KeyCode::PageDown => self.scroll_details(5),
            KeyCode::PageUp => self.scroll_details(-5),
            KeyCode::Char('j') if key.modifiers.is_empty() => self.scroll_details(1),
            KeyCode::Char('k') if key.modifiers.is_empty() => self.scroll_details(-1),
            KeyCode::Enter => {
                if let Some(entry) = entries.into_iter().nth(index) {
                    self.feedback = None;
                    match entry.action {
                        EntryAction::Open(page) => {
                            self.reset_detail_scroll();
                            self.pages.push((page, 0));
                        }
                        EntryAction::Request(control) => self.begin(control),
                        EntryAction::Back => self.back(),
                    }
                }
            }
            KeyCode::Char('r') if key.modifiers.is_empty() => match page {
                Page::Account(id) => self.begin(RoutingControl::RefreshQuotas {
                    account: Some(id.clone()),
                }),
                Page::Section(Section::Accounts) => {
                    self.begin(RoutingControl::RefreshQuotas { account: None })
                }
                _ => self.begin(RoutingControl::Overview),
            },
            _ => {}
        }
    }

    pub(super) fn paste(&mut self, text: &str) {
        if self.applying.is_none()
            && let Some((Page::Edit(edit), _)) = self.pages.last_mut()
        {
            let text: String = text.chars().filter(|ch| !ch.is_control()).collect();
            edit.input().insert_text(&text);
        }
    }
}

fn pool_entries(pool: &RoutingPool, overview: &RoutingOverview) -> Vec<Entry> {
    let id = &pool.id;
    let pool_target = format!("pools/{id}");
    let mut entries = vec![Entry::open(
        "Edit pool",
        Page::PoolEditor(Box::new(PoolDraft::from_pool(pool))),
    )];
    for role in RoutingRole::ALL {
        if overview.roles.get(&role).map(String::as_str) != Some(pool_target.as_str()) {
            entries.push(Entry::request(
                format!("Bind to {} role", role.as_str()),
                RoutingControl::SetRole {
                    role,
                    target: Some(pool_target.clone()),
                },
            ));
        }
    }
    if pool.pin.is_some() {
        entries.push(Entry::request(
            "Unpin",
            RoutingControl::SetPoolPin {
                pool: id.clone(),
                account: None,
            },
        ));
    }
    if pool.pin.is_some() || pool.sticky.is_some() {
        entries.push(Entry::request(
            "Clear affinity",
            RoutingControl::ClearPoolAffinity { pool: id.clone() },
        ));
    }
    for candidate in &pool.candidates {
        let account = &candidate.account;
        entries.push(Entry::request(
            format!("Pin {} / {}", safe(account), safe(&candidate.model)),
            RoutingControl::SetPoolPin {
                pool: id.clone(),
                account: Some(account.clone()),
            },
        ));
    }
    if !overview.pool_in_use(id) {
        entries.push(Entry::confirm(
            "Remove pool",
            format!("Remove {}?", safe(id)),
            RoutingControl::RemovePool { pool: id.clone() },
        ));
    }
    entries
}

/// Decode the slash and percent escapes used in callable path components.
fn decode_callable_model(mut component: &str) -> String {
    let mut model = String::with_capacity(component.len());
    while let Some(index) = component.find('%') {
        let (literal, escape) = component.split_at(index);
        model.push_str(literal);
        let (ch, len) = match escape.as_bytes() {
            [b'%', b'2', b'F' | b'f', ..] => ('/', 3),
            [b'%', b'2', b'5', ..] => ('%', 3),
            _ => ('%', 1),
        };
        model.push(ch);
        component = &escape[len..];
    }
    model.push_str(component);
    model
}

fn account_target(path: &str) -> Option<(&str, &str)> {
    let (account, model) = path.strip_prefix("accounts/")?.split_once("/call/")?;
    (!account.is_empty()
        && !account.contains('/')
        && !model.is_empty()
        && !path.chars().any(|ch| ch.is_whitespace() || ch.is_control()))
    .then_some((account, model))
}

impl FileBackedApp {
    pub(in crate::file_backed) fn routing_command(&mut self, name: &str) {
        if !self.routing_flow.available {
            self.notice = Some(Notice::warning(
                "Routing controls are unavailable in this Host.",
            ));
            return;
        }
        if self.turn_active()
            || self.pending_yield.is_some()
            || self.project_selection.is_some()
            || self.pending_project_control.is_some()
            || self.model_chooser.pending.is_some()
            || self.login.is_syncing_model()
        {
            self.notice = Some(Notice::warning(
                "Finish the active operation before opening /routing.",
            ));
            return;
        }
        let section = match name {
            "roles" => Section::Roles,
            _ => Section::Accounts,
        };
        self.notice = None;
        self.completion = None;
        self.routing_flow.overview = None;
        self.routing_flow.auto_swr_pending = name == "quota";
        self.routing_flow.reset_detail_scroll();
        self.routing_flow.pages = vec![(Page::Section(section), 0)];
        self.routing_flow.begin(RoutingControl::Overview);
    }

    pub(super) fn routing_key(&mut self, key: KeyEvent) {
        self.routing_flow.key(key);
    }
}

fn display_role_target(target: &str) -> String {
    match account_target(target) {
        Some((account, model)) if !model.contains('/') => {
            format!("accounts/{account}/call/{}", decode_callable_model(model))
        }
        _ => target.to_string(),
    }
}

fn summary(value: Option<&str>, fallback: &str) -> String {
    safe(value.unwrap_or(fallback))
}

#[cfg(test)]
fn page_details(page: &Page, overview: Option<&RoutingOverview>) -> Vec<String> {
    page_details_for_theme(page, overview, false)
}

fn page_details_for_theme(
    page: &Page,
    overview: Option<&RoutingOverview>,
    is_dumb: bool,
) -> Vec<String> {
    let Some(overview) = overview else {
        return Vec::new();
    };
    match page {
        Page::Section(Section::Accounts) if overview.accounts.is_empty() => {
            vec!["No accounts configured. Use /login to connect a provider.".into()]
        }
        Page::Section(Section::Pools) if overview.pools.is_empty() => {
            vec!["No pools configured.".into()]
        }
        Page::Account(id) => overview
            .accounts
            .iter()
            .find(|account| account.id == *id)
            .map(|account| {
                quota_view::account_detail_lines(account, quota_view::unix_now(), is_dumb)
            })
            .unwrap_or_default(),
        Page::Role(role) => vec![format!(
            "Target  {}",
            overview.roles.get(role).map_or_else(
                || "withheld (unbound — bind to an account or pool)".into(),
                |target| safe(&display_role_target(target)),
            )
        )],
        Page::Pool(id) => overview
            .pools
            .iter()
            .find(|pool| pool.id == *id)
            .map(|pool| {
                let mut details = vec![
                    format!("Strategy  {}", safe(&pool.strategy)),
                    format!(
                        "Pin  {}   Sticky  {}",
                        summary(pool.pin.as_deref(), "none"),
                        summary(pool.sticky.as_deref(), "none")
                    ),
                    format!(
                        "Cross-model fallback  {}",
                        if pool.cross_model_fallback {
                            "on"
                        } else {
                            "off"
                        }
                    ),
                ];
                if overview.pool_in_use(id) {
                    details.push(
                        "Bound to a role. Clear that binding before removing this pool.".into(),
                    );
                }
                details
            })
            .unwrap_or_default(),
        Page::PoolEditor(draft) => draft.details(),
        Page::PickRoleTarget(_) => vec!["Pick a pool or account/model target.".into()],
        Page::PickPoolCandidate => vec!["Pick an account/model candidate to add.".into()],
        Page::Confirm { prompt, .. } => vec![prompt.clone()],
        _ => Vec::new(),
    }
}

pub(super) fn draw_inline_frame(
    terminal: &mut crate::terminal::TerminalSession,
    app: &mut FileBackedApp,
    now_ms: u64,
) -> anyhow::Result<()> {
    let (width, height) = terminal.viewport_size();
    app.viewport_size = (
        width.clamp(1, u16::MAX as usize) as u16,
        height.clamp(1, u16::MAX as usize) as u16,
    );
    let committed = app.drain_committed_scrollback_items(width, height);
    let routing = app.routing_flow.is_active();
    let (viewport_height, base_height) = if routing {
        (app.viewport_size.1, app.viewport_size.1)
    } else {
        (
            super::layout::inline_viewport_height(app, width, height),
            super::layout::base_viewport_height(app, width, height),
        )
    };
    terminal.draw_inline_frame_items(&committed, viewport_height, base_height, |frame| {
        if routing {
            draw(frame, app);
        } else {
            super::layout::draw_at(frame, app, now_ms);
        }
    })
}

pub(super) fn draw(frame: &mut Frame<'_>, app: &FileBackedApp) {
    let flow = &app.routing_flow;
    let Some((page, selected)) = flow.pages.last() else {
        return;
    };
    let area = frame.area();
    let width = usize::from(area.width).max(1);
    let height = usize::from(area.height);
    let theme = app.theme;
    let detail_hint = "↑↓ move  ·  Enter select  ·  Esc back";
    let (title, hint) = match page {
        Page::Section(section) => (
            format!("Routing  /  {}", section.title()),
            "Tab Accounts / Roles / Pools  ·  ↑↓ move  ·  Enter open  ·  r reload  ·  Esc close",
        ),
        Page::Account(id) => (
            format!("Routing  /  Accounts  /  {}", safe(id)),
            "↑↓ action  ·  PgUp/PgDn/j/k scroll  ·  r refresh  ·  Enter select  ·  Esc back",
        ),
        Page::Role(role) => (
            format!("Routing  /  Roles  /  {}", role.as_str()),
            detail_hint,
        ),
        Page::PickRoleTarget(role) => (
            format!("Bind {}  /  Select target", role.as_str()),
            detail_hint,
        ),
        Page::Pool(id) => (format!("Routing  /  Pools  /  {}", safe(id)), detail_hint),
        Page::PoolEditor(draft) => (
            if draft.editing_existing {
                format!("Edit pool  /  {}", safe(&draft.id))
            } else {
                "Create pool".into()
            },
            "↑↓ move  ·  ←/→/Enter change  ·  x remove  ·  Esc back",
        ),
        Page::PickPoolCandidate => ("Add candidate  /  Select account".into(), detail_hint),
        Page::Edit(edit) => match edit.as_ref() {
            Edit::Role(role, _) => (format!("Bind {}", role.as_str()), "Enter save  ·  Esc back"),
            Edit::PoolName(_) => ("Pool name".into(), "Enter confirm  ·  Esc back"),
            Edit::ManualCandidate(_) => ("Add candidate manually".into(), "Enter add  ·  Esc back"),
        },
        Page::Confirm { .. } => ("Confirm routing change".into(), detail_hint),
    };

    let mut lines = vec![Line::styled(title, theme.accent_bold())];
    lines.extend(wrapped(hint, width, theme.muted_style()));
    if let Some(control) = &flow.applying {
        let status = match control {
            RoutingControl::Overview => "Loading routing…",
            RoutingControl::RefreshQuotas { .. } | RoutingControl::RefreshStaleQuotas { .. } => {
                "Refreshing quota…"
            }
            _ => "Applying routing change…",
        };
        lines.push(Line::raw(status));
    } else if flow.bg_refreshing {
        let status = if theme.is_dumb {
            "Refreshing stale quotas..."
        } else {
            "Refreshing stale quotas…"
        };
        lines.push(Line::styled(status, theme.muted_style()));
    } else if let Some((message, warning)) = &flow.feedback {
        let style = if *warning {
            theme.accent_bold()
        } else {
            theme.muted_style()
        };
        lines.extend(wrapped(message, width, style));
    }
    let reserved = lines.len().min(height.saturating_sub(1));
    lines.truncate(reserved);
    let room = height.saturating_sub(reserved);
    let body = if let Page::Edit(edit) = page {
        edit_lines(edit, width, room)
    } else {
        let details: Vec<_> = page_details_for_theme(page, flow.overview.as_ref(), theme.is_dumb)
            .iter()
            .flat_map(|detail| wrapped(detail, width, theme.muted_style()))
            .collect();
        let entries = if flow.applying.is_some() && flow.overview.is_none() {
            Vec::new()
        } else {
            flow.entries(page)
        };
        let max_top = room.saturating_sub(usize::from(!entries.is_empty()));
        let total = details.len();
        if total > max_top && max_top >= 2 {
            let visible = max_top - 1;
            let max_scroll = total.saturating_sub(visible);
            flow.detail_max_scroll.set(Some(max_scroll));
            let offset = flow.detail_scroll.min(max_scroll);
            let end = (offset + visible).min(total);
            lines.extend(details.into_iter().skip(offset).take(visible));
            let range = format!("details {}-{end}/{total} (PgUp/PgDn or j/k)", offset + 1);
            lines.push(Line::styled(range, theme.muted_style()));
            menu_lines(
                entries,
                *selected,
                width,
                room.saturating_sub(max_top),
                theme,
            )
        } else {
            let max_scroll = total.saturating_sub(max_top);
            flow.detail_max_scroll.set(Some(max_scroll));
            let offset = flow.detail_scroll.min(max_scroll);
            let top = total.min(max_top);
            lines.extend(details.into_iter().skip(offset).take(top));
            menu_lines(entries, *selected, width, room.saturating_sub(top), theme)
        }
    };
    lines.extend(body);
    frame.render_widget(Paragraph::new(lines), area);
}

fn wrapped(text: &str, width: usize, style: ratatui::style::Style) -> Vec<Line<'static>> {
    textwrap::wrap(text, width)
        .into_iter()
        .map(|line| Line::styled(line.into_owned(), style))
        .collect()
}

fn menu_lines(
    entries: Vec<Entry>,
    selected: usize,
    width: usize,
    room: usize,
    theme: crate::theme::Theme,
) -> Vec<Line<'static>> {
    let selected = selected.min(entries.len().saturating_sub(1));
    let mut focus_start = 0;
    let mut focus_end = 0;
    let mut rows = Vec::new();
    for (index, entry) in entries.into_iter().enumerate() {
        let focused = index == selected;
        let marker = if focused { "> " } else { "  " };
        let style = if focused {
            theme.accent_bold()
        } else {
            theme.muted_style()
        };
        if focused {
            focus_start = rows.len();
        }
        let options = textwrap::Options::new(width)
            .initial_indent(marker)
            .subsequent_indent("  ");
        rows.extend(
            textwrap::wrap(&entry.label, options)
                .into_iter()
                .map(|line| Line::styled(line.into_owned(), style)),
        );
        if focused {
            focus_end = rows.len();
        }
    }
    let start = focus_end.saturating_sub(room).min(focus_start);
    rows.into_iter().skip(start).take(room).collect()
}

fn edit_lines(edit: &Edit, width: usize, room: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let (label, input) = match edit {
        Edit::Role(_, input) => {
            lines.extend(wrapped(
                "Use accounts/<id>/call/<model> or pools/<id>.",
                width,
                Default::default(),
            ));
            ("Target", input)
        }
        Edit::PoolName(input) => {
            lines.extend(wrapped(
                "Letters, digits, dots, hyphens, or underscores.",
                width,
                Default::default(),
            ));
            ("Pool name", input)
        }
        Edit::ManualCandidate(input) => {
            lines.extend(wrapped(
                "Enter accounts/<id>/call/<model> paths in priority order, separated by spaces.",
                width,
                Default::default(),
            ));
            ("Candidates", input)
        }
    };
    lines.truncate(room.saturating_sub(2));
    if room > 1 {
        lines.push(Line::raw(label));
    }
    if room > 0 {
        let (before, after) = input.text().split_at(input.cursor());
        let caret = after.chars().next().unwrap_or(' ');
        let caret_width = caret.width().unwrap_or(0);
        let mut start = before.len();
        let mut cols = caret_width;
        for (idx, ch) in before.char_indices().rev() {
            cols += ch.width().unwrap_or(0);
            if cols > width {
                break;
            }
            start = idx;
        }
        let before = &before[start..];
        let tail_width = width.saturating_sub(before.width() + caret_width);
        let tail: String = after
            .chars()
            .skip(1)
            .scan(0, |cols, ch| {
                *cols += ch.width().unwrap_or(0);
                (*cols <= tail_width).then_some(ch)
            })
            .collect();
        lines.push(Line::from(vec![
            Span::raw(before.to_owned()),
            Span::styled(caret.to_string(), Modifier::REVERSED),
            Span::raw(tail),
        ]));
    }
    lines
}

#[cfg(test)]
#[path = "routing_flow_tests.rs"]
mod tests;
