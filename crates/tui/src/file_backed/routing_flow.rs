//! Host-adapted provider routing controls and the interactive /routing modal.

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
    routing::{
        RoutingCandidate, RoutingControl, RoutingControlHandler, RoutingOverview, RoutingPool,
        RoutingResult, RoutingRole, cooldown_summary,
    },
};

pub(super) type RoutingTasks = tokio::task::JoinSet<(u64, Result<RoutingResult, String>)>;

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
            (generation, result)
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
    Pool(String),
    Edit(Box<Edit>),
    Confirm {
        prompt: String,
        command: RoutingControl,
    },
}

#[derive(Clone)]
enum Edit {
    Role(RoutingRole, Composer),
    Pool {
        name: Composer,
        candidates: Composer,
        in_candidates: bool,
    },
}

impl Edit {
    fn input(&mut self) -> &mut Composer {
        match self {
            Self::Role(_, input) => input,
            Self::Pool {
                name,
                candidates,
                in_candidates,
            } => {
                if *in_candidates {
                    candidates
                } else {
                    name
                }
            }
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
    }

    fn back(&mut self) {
        self.pages.pop();
        self.feedback = None;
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
                self.overview = Some(result.overview);
                match control {
                    RoutingControl::RemovePool { .. } => {
                        self.back();
                        self.back();
                    }
                    RoutingControl::SetRole { .. } | RoutingControl::CreatePool { .. } => {
                        self.back()
                    }
                    _ => {}
                }
                let default_notice = match control {
                    RoutingControl::Overview => None,
                    RoutingControl::RefreshQuotas { .. } => Some("Quota refresh requested."),
                    RoutingControl::SetRole { .. } => Some("Role binding saved."),
                    RoutingControl::SetPoolPin { .. }
                    | RoutingControl::ClearPoolAffinity { .. } => Some("Pool affinity updated."),
                    RoutingControl::CreatePool { .. } => Some("Pool created."),
                    RoutingControl::RemovePool { .. } => Some("Pool removed."),
                };
                self.feedback = result
                    .notice
                    .map(|notice| (safe(&notice), false))
                    .or_else(|| default_notice.map(|notice| (notice.into(), false)));
                true
            }
            Err(error) => {
                self.feedback = Some((safe(&error), true));
                false
            }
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
                    Page::Edit(Box::new(Edit::Pool {
                        name: Composer::default(),
                        candidates: Composer::default(),
                        in_candidates: false,
                    })),
                )))
                .collect(),
            Page::Account(id) => vec![Entry::request(
                "Refresh quota",
                RoutingControl::RefreshQuotas {
                    account: Some(id.clone()),
                },
            )],
            Page::Role(role) => {
                let mut entries = vec![Entry::open(
                    "Bind role",
                    Page::Edit(Box::new(Edit::Role(*role, Composer::default()))),
                )];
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
            Page::Pool(id) => overview
                .pools
                .iter()
                .find(|pool| pool.id == *id)
                .map(|pool| pool_entries(pool, overview.pool_in_use(id)))
                .unwrap_or_default(),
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
        if matches!(page, Page::Edit(_)) {
            self.edit_key(key);
            return;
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
            return;
        }

        let entries = self.entries(page);
        let index = (*selected).min(entries.len().saturating_sub(1));
        match key.code {
            KeyCode::Up | KeyCode::Down | KeyCode::Home | KeyCode::End => {
                let last = entries.len().saturating_sub(1);
                self.pages.last_mut().expect("routing page").1 = match key.code {
                    KeyCode::Up => index.saturating_sub(1),
                    KeyCode::Down => (index + 1).min(last),
                    KeyCode::Home => 0,
                    _ => last,
                };
            }
            KeyCode::Enter => {
                if let Some(entry) = entries.into_iter().nth(index) {
                    self.feedback = None;
                    match entry.action {
                        EntryAction::Open(page) => self.pages.push((page, 0)),
                        EntryAction::Request(control) => self.begin(control),
                        EntryAction::Back => self.back(),
                    }
                }
            }
            KeyCode::Char('r') if key.modifiers.is_empty() => self.begin(RoutingControl::Overview),
            _ => {}
        }
    }

    fn edit_key(&mut self, key: KeyEvent) {
        let Some((Page::Edit(edit), _)) = self.pages.last_mut() else {
            return;
        };
        match key.code {
            KeyCode::Tab | KeyCode::BackTab => {
                if let Edit::Pool { in_candidates, .. } = edit.as_mut() {
                    *in_candidates = !*in_candidates;
                }
            }
            KeyCode::Enter => match edit.as_mut() {
                Edit::Pool { in_candidates, .. } if !*in_candidates => *in_candidates = true,
                _ => match edit_control(edit, self.overview.as_ref().expect("routing overview")) {
                    Ok(control) => self.begin(control),
                    Err(error) => self.feedback = Some((error.into(), true)),
                },
            },
            KeyCode::Char(ch) if ch.is_control() => {}
            KeyCode::Char('j' | 'm') if key.modifiers.contains(KeyModifiers::CONTROL) => {}
            _ => {
                edit.input().handle_key(key);
            }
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

fn pool_entries(pool: &RoutingPool, in_use: bool) -> Vec<Entry> {
    let id = &pool.id;
    let mut entries = Vec::new();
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
    if !in_use {
        entries.push(Entry::confirm(
            "Remove pool",
            format!("Remove {}?", safe(id)),
            RoutingControl::RemovePool { pool: id.clone() },
        ));
    }
    entries
}

fn edit_control(edit: &Edit, overview: &RoutingOverview) -> Result<RoutingControl, &'static str> {
    match edit {
        Edit::Role(role, input) => {
            let target = input.text().trim();
            let valid = if let Some(pool) = target.strip_prefix("pools/") {
                overview.pools.iter().any(|entry| entry.id == pool)
            } else {
                account_target(target)
                    .is_some_and(|(id, _)| overview.accounts.iter().any(|account| account.id == id))
            };
            if !valid {
                return Err("Enter a configured pools/<id> or accounts/<id>/call/<model> target.");
            }
            Ok(RoutingControl::SetRole {
                role: *role,
                target: Some(target.into()),
            })
        }
        Edit::Pool {
            name, candidates, ..
        } => {
            let id = name.text().trim();
            if id.is_empty()
                || !id
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_' | b'.'))
                || matches!(id, "." | "..")
            {
                return Err(
                    "Enter a pool name using letters, digits, dots, hyphens, or underscores.",
                );
            }
            if overview.pools.iter().any(|pool| pool.id == id) {
                return Err("That pool name already exists.");
            }
            let candidates = candidates
                .text()
                .split_whitespace()
                .map(|path| {
                    let (account, model) = account_target(path).ok_or(
                        "Enter candidates as accounts/<id>/call/<model>, separated by spaces.",
                    )?;
                    if !overview.accounts.iter().any(|entry| entry.id == account) {
                        return Err("Each candidate must use a configured account.");
                    }
                    let model = if model.contains('/') {
                        model.to_owned()
                    } else {
                        decode_callable_model(model)
                    };
                    if model.is_empty()
                        || model
                            .chars()
                            .any(|ch| ch.is_whitespace() || ch.is_control())
                    {
                        return Err("Use a non-empty model ID without whitespace or controls.");
                    }
                    Ok(RoutingCandidate {
                        account: account.into(),
                        model,
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            if candidates.is_empty() {
                return Err("Enter at least one candidate.");
            }
            Ok(RoutingControl::CreatePool {
                id: id.into(),
                candidates,
            })
        }
    }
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

fn page_details(page: &Page, overview: Option<&RoutingOverview>) -> Vec<String> {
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
                vec![
                    format!("Provider  {}", safe(&account.provider)),
                    format!("Model     {}", summary(account.model.as_deref(), "unknown")),
                    account.quota_label(),
                    account
                        .cooldown
                        .as_ref()
                        .map_or_else(|| "cooldown unknown".into(), cooldown_summary),
                ]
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

fn draw(frame: &mut Frame<'_>, app: &FileBackedApp) {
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
            detail_hint,
        ),
        Page::Role(role) => (
            format!("Routing  /  Roles  /  {}", role.as_str()),
            detail_hint,
        ),
        Page::Pool(id) => (format!("Routing  /  Pools  /  {}", safe(id)), detail_hint),
        Page::Edit(edit) => match edit.as_ref() {
            Edit::Role(role, _) => (format!("Bind {}", role.as_str()), "Enter save  ·  Esc back"),
            Edit::Pool { .. } => (
                "Create pool".into(),
                "Tab field  ·  Enter next or create  ·  Esc back",
            ),
        },
        Page::Confirm { .. } => ("Confirm routing change".into(), detail_hint),
    };

    let mut lines = vec![Line::styled(title, theme.accent_bold())];
    lines.extend(wrapped(hint, width, theme.muted_style()));
    if let Some(control) = &flow.applying {
        let status = if *control == RoutingControl::Overview {
            "Loading routing…"
        } else {
            "Applying routing change…"
        };
        lines.push(Line::raw(status));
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
        let details: Vec<_> = page_details(page, flow.overview.as_ref())
            .iter()
            .flat_map(|detail| wrapped(detail, width, theme.muted_style()))
            .collect();
        let entries = if flow.applying.is_some() && flow.overview.is_none() {
            Vec::new()
        } else {
            flow.entries(page)
        };
        let top = details
            .len()
            .min(room.saturating_sub(usize::from(!entries.is_empty())));
        lines.extend(details.into_iter().take(top));
        menu_lines(entries, *selected, width, room.saturating_sub(top), theme)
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
        Edit::Pool {
            name,
            candidates,
            in_candidates: true,
        } => {
            lines.extend(wrapped(
                "Enter accounts/<id>/call/<model> paths in priority order, separated by spaces.",
                width,
                Default::default(),
            ));
            lines.extend(wrapped(
                &format!("Pool  {}", safe(name.text())),
                width,
                Default::default(),
            ));
            ("Candidates", candidates)
        }
        Edit::Pool { name, .. } => {
            lines.extend(wrapped(
                "Ordered strategy  ·  Cross-model fallback off",
                width,
                Default::default(),
            ));
            ("Pool name", name)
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
