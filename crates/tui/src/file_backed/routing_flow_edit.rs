//! Pool builder and visual role/candidate pickers for the /routing modal.

use crate::RoutingAccount;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::*;

pub(super) const POOL_STRATEGIES: [&str; 3] = ["ordered", "quota_aware", "calibrated_first"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PoolDraft {
    pub(super) editing_existing: bool,
    pub(super) id: String,
    pub(super) strategy_idx: usize,
    pub(super) cross_model_fallback: bool,
    pub(super) bind_role: Option<RoutingRole>,
    pub(super) candidates: Vec<RoutingCandidate>,
}

impl PoolDraft {
    pub(super) fn new_blank() -> Self {
        Self {
            editing_existing: false,
            id: String::new(),
            strategy_idx: 0,
            cross_model_fallback: false,
            bind_role: None,
            candidates: Vec::new(),
        }
    }

    pub(super) fn from_pool(pool: &RoutingPool) -> Self {
        Self {
            editing_existing: true,
            id: pool.id.clone(),
            strategy_idx: strategy_index(&pool.strategy),
            cross_model_fallback: pool.cross_model_fallback,
            bind_role: None,
            candidates: pool.candidates.clone(),
        }
    }

    pub(super) fn for_system1_fallback(overview: &RoutingOverview) -> Self {
        let mut candidates = Vec::new();
        if let Some(calibrated) = overview
            .accounts
            .iter()
            .find(|account| account.calibrated && primary_model_for(account).is_some())
            && let Some(model) = primary_model_for(calibrated)
        {
            candidates.push(RoutingCandidate {
                account: calibrated.id.clone(),
                model: model.to_owned(),
            });
        }
        if let Some(fallback) = overview.accounts.iter().find(|account| {
            !candidates.iter().any(|c| c.account == account.id)
                && primary_model_for(account).is_some()
        }) && let Some(model) = primary_model_for(fallback)
        {
            candidates.push(RoutingCandidate {
                account: fallback.id.clone(),
                model: model.to_owned(),
            });
        }
        Self {
            editing_existing: false,
            id: unique_pool_id(overview, "system1-fallback"),
            strategy_idx: 2, // calibrated_first
            cross_model_fallback: true,
            bind_role: Some(RoutingRole::System1),
            candidates,
        }
    }

    pub(super) fn strategy(&self) -> &'static str {
        POOL_STRATEGIES[self.strategy_idx % POOL_STRATEGIES.len()]
    }

    fn cycle_strategy(&mut self, backward: bool) {
        let len = POOL_STRATEGIES.len();
        self.strategy_idx = if backward {
            (self.strategy_idx + len - 1) % len
        } else {
            (self.strategy_idx + 1) % len
        };
    }

    fn cycle_bind_role(&mut self, backward: bool) {
        const ROLES: [Option<RoutingRole>; 4] = [
            None,
            Some(RoutingRole::Default),
            Some(RoutingRole::System1),
            Some(RoutingRole::System2),
        ];
        let pos = ROLES
            .iter()
            .position(|role| *role == self.bind_role)
            .unwrap_or(0);
        let len = ROLES.len();
        self.bind_role = ROLES[if backward {
            (pos + len - 1) % len
        } else {
            (pos + 1) % len
        }];
    }

    pub(super) fn details(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if self.editing_existing {
            lines.push(format!("Pool  {}", safe(&self.id)));
        }
        lines.push("Use ↑↓ move · ←/→/Enter change · x remove candidate".into());
        lines
    }

    fn rows(&self) -> Vec<PoolRow> {
        let mut rows = Vec::new();
        if !self.editing_existing {
            rows.push(PoolRow::Name);
        }
        rows.push(PoolRow::Strategy);
        rows.push(PoolRow::CrossModel);
        if !self.editing_existing {
            rows.push(PoolRow::BindRole);
        }
        for idx in 0..self.candidates.len() {
            rows.push(PoolRow::Candidate(idx));
        }
        rows.push(PoolRow::AddPick);
        rows.push(PoolRow::AddManual);
        rows.push(PoolRow::Save);
        rows
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PoolRow {
    Name,
    Strategy,
    CrossModel,
    BindRole,
    Candidate(usize),
    AddPick,
    AddManual,
    Save,
}

fn strategy_index(strategy: &str) -> usize {
    POOL_STRATEGIES
        .iter()
        .position(|item| *item == strategy)
        .unwrap_or(0)
}

fn unique_pool_id(overview: &RoutingOverview, base: &str) -> String {
    if !overview.pools.iter().any(|pool| pool.id == base) {
        return base.to_string();
    }
    for suffix in 2..=1000 {
        let candidate = format!("{base}-{suffix}");
        if !overview.pools.iter().any(|pool| pool.id == candidate) {
            return candidate;
        }
    }
    base.to_string()
}

fn primary_model_for(account: &RoutingAccount) -> Option<&str> {
    account
        .model
        .as_deref()
        .or_else(|| account.models.first().map(String::as_str))
}

fn account_models(account: &RoutingAccount) -> Vec<&str> {
    if !account.models.is_empty() {
        return account.models.iter().map(String::as_str).collect();
    }
    account.model.iter().map(String::as_str).collect()
}

pub(super) fn encode_callable_model(model: &str) -> String {
    let mut encoded = String::with_capacity(model.len());
    for ch in model.chars() {
        match ch {
            '%' => encoded.push_str("%25"),
            '/' => encoded.push_str("%2F"),
            _ => encoded.push(ch),
        }
    }
    encoded
}

pub(super) fn valid_pool_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_' | b'.'))
        && !matches!(id, "." | "..")
}

pub(super) fn role_target_entries(overview: &RoutingOverview, role: RoutingRole) -> Vec<Entry> {
    let mut entries = Vec::new();
    for pool in &overview.pools {
        entries.push(Entry::request(
            format!(
                "pools/{}  ·  {}  ·  {} candidates",
                safe(&pool.id),
                safe(&pool.strategy),
                pool.candidates.len()
            ),
            RoutingControl::SetRole {
                role,
                target: Some(format!("pools/{}", pool.id)),
            },
        ));
    }
    for account in &overview.accounts {
        for model in account_models(account) {
            let target = format!(
                "accounts/{}/call/{}",
                account.id,
                encode_callable_model(model)
            );
            let mut label = format!("{} / {}", safe(&account.id), safe(model));
            if account.calibrated {
                label.push_str("  ·  calibrated");
            }
            entries.push(Entry::request(
                label,
                RoutingControl::SetRole {
                    role,
                    target: Some(target),
                },
            ));
        }
    }
    entries.push(Entry::open(
        "Enter target manually...",
        Page::Edit(Box::new(Edit::Role(role, Composer::default()))),
    ));
    entries
}

pub(super) fn pool_candidate_picker_items(
    overview: &RoutingOverview,
) -> Vec<(String, Option<RoutingCandidate>)> {
    let mut items = Vec::new();
    for account in &overview.accounts {
        for model in account_models(account) {
            let mut label = format!("{} / {}", safe(&account.id), safe(model));
            if account.calibrated {
                label.push_str("  ·  calibrated");
            }
            items.push((
                label,
                Some(RoutingCandidate {
                    account: account.id.clone(),
                    model: model.to_owned(),
                }),
            ));
        }
    }
    items.push(("Enter candidate manually...".into(), None));
    items
}

pub(super) fn pool_editor_labels(draft: &PoolDraft) -> Vec<String> {
    draft
        .rows()
        .into_iter()
        .map(|row| match row {
            PoolRow::Name => format!(
                "Name: {}",
                if draft.id.trim().is_empty() {
                    "(enter pool name)".to_string()
                } else {
                    safe(&draft.id)
                }
            ),
            PoolRow::Strategy => format!("Strategy: {}", draft.strategy()),
            PoolRow::CrossModel => format!(
                "Cross-model fallback: {}",
                if draft.cross_model_fallback {
                    "on"
                } else {
                    "off"
                }
            ),
            PoolRow::BindRole => format!(
                "Bind role: {}",
                draft.bind_role.map_or("none", |role| role.as_str())
            ),
            PoolRow::Candidate(idx) => {
                let candidate = &draft.candidates[idx];
                format!(
                    "Candidate {}: {} / {}",
                    idx + 1,
                    safe(&candidate.account),
                    safe(&candidate.model)
                )
            }
            PoolRow::AddPick => "Add candidate (pick account/model)".into(),
            PoolRow::AddManual => "Add candidate manually...".into(),
            PoolRow::Save => {
                if draft.editing_existing {
                    "Save pool changes".into()
                } else {
                    "Save pool".into()
                }
            }
        })
        .collect()
}

pub(super) fn pool_editor_key(flow: &mut RoutingFlowState, key: KeyEvent) {
    let Some((Page::PoolEditor(draft), selected)) = flow.pages.last_mut() else {
        return;
    };
    let rows = draft.rows();
    let index = (*selected).min(rows.len().saturating_sub(1));
    *selected = index;
    let row = rows[index];
    match key.code {
        KeyCode::Up => {
            *selected = index.saturating_sub(1);
        }
        KeyCode::Down => {
            *selected = (index + 1).min(rows.len().saturating_sub(1));
        }
        KeyCode::Home => {
            *selected = 0;
        }
        KeyCode::End => {
            *selected = rows.len().saturating_sub(1);
        }
        KeyCode::Left | KeyCode::Char('u') if key.modifiers.is_empty() => match row {
            PoolRow::Strategy => draft.cycle_strategy(true),
            PoolRow::CrossModel => draft.cross_model_fallback = !draft.cross_model_fallback,
            PoolRow::BindRole => draft.cycle_bind_role(true),
            PoolRow::Candidate(idx) if idx > 0 => {
                draft.candidates.swap(idx, idx - 1);
                *selected = index.saturating_sub(1);
            }
            _ => {}
        },
        KeyCode::Right | KeyCode::Char('d') if key.modifiers.is_empty() => match row {
            PoolRow::Strategy => draft.cycle_strategy(false),
            PoolRow::CrossModel => draft.cross_model_fallback = !draft.cross_model_fallback,
            PoolRow::BindRole => draft.cycle_bind_role(false),
            PoolRow::Candidate(idx) if idx + 1 < draft.candidates.len() => {
                draft.candidates.swap(idx, idx + 1);
                *selected = index + 1;
            }
            _ => {}
        },
        KeyCode::Backspace | KeyCode::Delete | KeyCode::Char('x') if key.modifiers.is_empty() => {
            if let PoolRow::Candidate(idx) = row {
                draft.candidates.remove(idx);
                let next_len = draft.rows().len();
                *selected = index.min(next_len.saturating_sub(1));
            }
        }
        KeyCode::Enter | KeyCode::Char(' ') => match row {
            PoolRow::Name => {
                let mut composer = Composer::default();
                composer.insert_text(&draft.id);
                flow.feedback = None;
                flow.pages
                    .push((Page::Edit(Box::new(Edit::PoolName(composer))), 0));
            }
            PoolRow::Strategy => draft.cycle_strategy(false),
            PoolRow::CrossModel => draft.cross_model_fallback = !draft.cross_model_fallback,
            PoolRow::BindRole => draft.cycle_bind_role(false),
            PoolRow::Candidate(idx) if idx + 1 < draft.candidates.len() => {
                draft.candidates.swap(idx, idx + 1);
                *selected = index + 1;
            }
            PoolRow::Candidate(_) => {}
            PoolRow::AddPick => {
                flow.feedback = None;
                flow.pages.push((Page::PickPoolCandidate, 0));
            }
            PoolRow::AddManual => {
                flow.feedback = None;
                flow.pages.push((
                    Page::Edit(Box::new(Edit::ManualCandidate(Composer::default()))),
                    0,
                ));
            }
            PoolRow::Save => {
                let Some(overview) = flow.overview.as_ref() else {
                    return;
                };
                match submit_pool_draft(draft, overview) {
                    Ok(control) => flow.begin(control),
                    Err(err) => flow.feedback = Some((err.into(), true)),
                }
            }
        },
        _ => {}
    }
}

pub(super) fn pick_pool_candidate_key(flow: &mut RoutingFlowState, key: KeyEvent) {
    let Some(overview) = flow.overview.clone() else {
        return;
    };
    let items = pool_candidate_picker_items(&overview);
    let Some((Page::PickPoolCandidate, selected)) = flow.pages.last_mut() else {
        return;
    };
    let index = (*selected).min(items.len().saturating_sub(1));
    *selected = index;
    match key.code {
        KeyCode::Up => *selected = index.saturating_sub(1),
        KeyCode::Down => *selected = (index + 1).min(items.len().saturating_sub(1)),
        KeyCode::Home => *selected = 0,
        KeyCode::End => *selected = items.len().saturating_sub(1),
        KeyCode::Enter => {
            if let Some((_, candidate)) = items.into_iter().nth(index) {
                match candidate {
                    Some(candidate) => {
                        flow.pages.pop();
                        if let Some((Page::PoolEditor(draft), _)) = flow.pages.last_mut() {
                            draft.candidates.push(candidate);
                        }
                        flow.feedback = None;
                    }
                    None => {
                        flow.pages.push((
                            Page::Edit(Box::new(Edit::ManualCandidate(Composer::default()))),
                            0,
                        ));
                        flow.feedback = None;
                    }
                }
            }
        }
        _ => {}
    }
}

pub(super) fn edit_key(flow: &mut RoutingFlowState, key: KeyEvent) {
    match key.code {
        KeyCode::Enter => {
            enum Action {
                Begin(RoutingControl),
                SetName(String),
                AddCandidates(Vec<RoutingCandidate>),
                Error(&'static str),
            }
            let Some(overview) = flow.overview.as_ref() else {
                return;
            };
            let Some((Page::Edit(edit), _)) = flow.pages.last() else {
                return;
            };
            let action = match edit.as_ref() {
                Edit::Role(role, input) => {
                    let target = input.text().trim();
                    let valid = if let Some(pool) = target.strip_prefix("pools/") {
                        overview.pools.iter().any(|entry| entry.id == pool)
                    } else {
                        account_target(target).is_some_and(|(id, _)| {
                            overview.accounts.iter().any(|account| account.id == id)
                        })
                    };
                    if !valid {
                        Action::Error(
                            "Enter a configured pools/<id> or accounts/<id>/call/<model> target.",
                        )
                    } else {
                        Action::Begin(RoutingControl::SetRole {
                            role: *role,
                            target: Some(target.into()),
                        })
                    }
                }
                Edit::PoolName(input) => {
                    let id = input.text().trim().to_owned();
                    if !valid_pool_id(&id) {
                        Action::Error(
                            "Enter a pool name using letters, digits, dots, hyphens, or underscores.",
                        )
                    } else if overview.pools.iter().any(|pool| pool.id == id) {
                        Action::Error("That pool name already exists.")
                    } else {
                        Action::SetName(id)
                    }
                }
                Edit::ManualCandidate(input) => match parse_pool_candidates(input.text(), overview)
                {
                    Ok(candidates) => Action::AddCandidates(candidates),
                    Err(err) => Action::Error(err),
                },
            };
            match action {
                Action::Begin(control) => flow.begin(control),
                Action::SetName(id) => {
                    flow.pages.pop();
                    if let Some((Page::PoolEditor(draft), _)) = flow.pages.last_mut() {
                        draft.id = id;
                    }
                    flow.feedback = None;
                }
                Action::AddCandidates(candidates) => {
                    flow.pages.pop();
                    if matches!(flow.pages.last(), Some((Page::PickPoolCandidate, _))) {
                        flow.pages.pop();
                    }
                    if let Some((Page::PoolEditor(draft), _)) = flow.pages.last_mut() {
                        draft.candidates.extend(candidates);
                    }
                    flow.feedback = None;
                }
                Action::Error(err) => flow.feedback = Some((err.into(), true)),
            }
        }
        KeyCode::Char(ch) if ch.is_control() => {}
        KeyCode::Char('j' | 'm') if key.modifiers.contains(KeyModifiers::CONTROL) => {}
        _ => {
            if let Some((Page::Edit(edit), _)) = flow.pages.last_mut() {
                edit.input().handle_key(key);
            }
        }
    }
}

fn submit_pool_draft(
    draft: &PoolDraft,
    overview: &RoutingOverview,
) -> Result<RoutingControl, &'static str> {
    let id = draft.id.trim();
    if !draft.editing_existing {
        if !valid_pool_id(id) {
            return Err("Enter a pool name using letters, digits, dots, hyphens, or underscores.");
        }
        if overview.pools.iter().any(|pool| pool.id == id) {
            return Err("That pool name already exists.");
        }
    }
    if draft.candidates.is_empty() {
        return Err("Add at least one candidate.");
    }
    if draft.editing_existing {
        Ok(RoutingControl::UpdatePool {
            id: id.into(),
            strategy: draft.strategy().into(),
            candidates: draft.candidates.clone(),
            cross_model_fallback: draft.cross_model_fallback,
        })
    } else {
        Ok(RoutingControl::CreatePool {
            id: id.into(),
            strategy: draft.strategy().into(),
            candidates: draft.candidates.clone(),
            cross_model_fallback: draft.cross_model_fallback,
            bind_role: draft.bind_role,
        })
    }
}

fn parse_pool_candidates(
    raw: &str,
    overview: &RoutingOverview,
) -> Result<Vec<RoutingCandidate>, &'static str> {
    let candidates = raw
        .split_whitespace()
        .map(|path| {
            let (account, model) = account_target(path)
                .ok_or("Enter candidates as accounts/<id>/call/<model>, separated by spaces.")?;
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
    Ok(candidates)
}
