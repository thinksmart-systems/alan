//! Per-Process generation observations, with explicit missing values.
use alan_agent_engine::runtime::metrics::{Observation, UiActivityState, UiBudgetSnapshot};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub(super) struct Row {
    pub pid: u64,
    pub parent_pid: Option<u64>,
    pub name: Option<String>,
    pub active: bool,
    pub state: UiActivityState,
    pub budget: Option<UiBudgetSnapshot>,
    last_command_backend: Option<String>,
    started: Instant,
    elapsed: Option<Duration>,
    generations: u64,
    input: Option<u64>,
    output: Option<u64>,
    cost: Option<f64>,
    context: Option<u64>,
    window: Option<u64>,
}

impl Row {
    pub fn new(pid: u64, parent_pid: Option<u64>, name: Option<String>) -> Self {
        Self {
            pid,
            parent_pid,
            name,
            active: true,
            state: UiActivityState::Idle,
            budget: None,
            last_command_backend: None,
            started: Instant::now(),
            elapsed: None,
            generations: 0,
            input: None,
            output: None,
            cost: None,
            context: None,
            window: None,
        }
    }

    pub fn finish(&mut self) {
        self.elapsed = Some(self.started.elapsed());
        self.active = false;
    }

    pub fn apply(&mut self, change: Observation) -> &'static str {
        match change {
            Observation::Activity(state) => {
                self.state = state;
                "activity"
            }
            Observation::Budget(budget) => {
                self.budget = Some(budget);
                "budget"
            }
            Observation::CommandBackend(backend) => {
                self.last_command_backend = Some(backend);
                "command"
            }
            Observation::Generation {
                input,
                output,
                cost_usd,
                context_window,
            } => {
                if self.generations == 0 {
                    self.input = input;
                    self.output = output;
                    self.cost = cost_usd;
                } else {
                    self.input = self.input.zip(input).and_then(|(a, b)| a.checked_add(b));
                    self.output = self.output.zip(output).and_then(|(a, b)| a.checked_add(b));
                    self.cost = self
                        .cost
                        .zip(cost_usd)
                        .map(|(a, b)| a + b)
                        .filter(|v| v.is_finite());
                }
                self.generations = self.generations.saturating_add(1);
                self.context = input;
                self.window = context_window;
                "generation"
            }
        }
    }

    pub fn label(&self) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| format!("@{}", self.pid))
    }

    fn remaining(&self) -> Value {
        let Some(b) = &self.budget else {
            return Value::Null;
        };
        let left = |used: u64, max: u64| (max > 0).then(|| max.saturating_sub(used));
        json!({
            "execution_secs": left(b.elapsed_secs, b.max_secs),
            "tool_calls": left(b.tool_calls, b.max_tool_calls),
            "model_calls": left(b.model_calls, b.max_model_calls),
        })
    }

    fn incomplete(&self) -> bool {
        self.input.is_none()
            || self.output.is_none()
            || self.cost.is_none()
            || self
                .budget
                .as_ref()
                .is_none_or(|b| b.model_calls > self.generations)
    }

    pub fn snapshot(&self) -> Value {
        let state = if self.active {
            json!(self.state)
        } else {
            json!("exited")
        };
        json!({
            "pid": self.pid,
            "name": self.name,
            "state": state,
            "partial": self.incomplete(),
            "remaining": self.remaining(),
            "slo_status": null,
            "duration_ms": self.elapsed.unwrap_or_else(|| self.started.elapsed()).as_millis(),
            "generations": self.generations,
            "last_command_backend": self.last_command_backend,
            "input_tokens": self.input,
            "output_tokens": self.output,
            "cost_usd": self.cost,
            "context_tokens": self.context,
            "context_window": self.window,
            "context_utilization": utilization(self.context, self.window),
            "budget": self.budget,
        })
    }
}

fn utilization(used: Option<u64>, window: Option<u64>) -> Option<f64> {
    used.zip(window)
        .filter(|(_, w)| *w > 0)
        .map(|(used, w)| used as f64 / w as f64)
}

fn sum(rows: &[&Row], get: impl Fn(&Row) -> Option<u64>) -> Option<u64> {
    if rows.is_empty() {
        return None;
    }
    rows.iter().try_fold(0u64, |s, r| s.checked_add(get(r)?))
}

pub(super) fn summary(rows: &[Row], seq: u64, evictions: u64) -> Value {
    let live: Vec<_> = rows.iter().filter(|r| r.active).collect();
    let all: Vec<_> = rows.iter().collect();
    let input = sum(&all, |r| r.input);
    let output = sum(&all, |r| r.output);
    let cost = (!rows.is_empty())
        .then(|| rows.iter().map(|r| r.cost).sum::<Option<f64>>())
        .flatten()
        .filter(|v| v.is_finite());
    let count = |s| live.iter().filter(|r| r.state == s).count();
    let context = utilization(sum(&live, |r| r.context), sum(&live, |r| r.window));
    let budgets: Vec<_> = live
        .iter()
        .map(|r| json!({"pid": r.pid, "limits": r.budget, "remaining": r.remaining()}))
        .collect();
    let total = input.zip(output).and_then(|(a, b)| a.checked_add(b));
    json!({
        "version": 1,
        "seq": seq,
        "coverage": "retained_process_generations",
        "slo_status": null,
        "evicted": evictions,
        "partial": evictions > 0
            || rows.iter().any(Row::incomplete)
            || total.is_none()
            || cost.is_none()
            || context.is_none(),
        "active_workstreams": live
            .iter()
            .filter(|r| r.name.is_some() && r.state != UiActivityState::Idle)
            .count(),
        "idle_workstreams": live
            .iter()
            .filter(|r| r.name.is_some() && r.state == UiActivityState::Idle)
            .count(),
        "running": count(UiActivityState::Running),
        "paused": count(UiActivityState::Paused),
        "idle": count(UiActivityState::Idle),
        "exited": rows.len() - live.len(),
        "input_tokens": input,
        "output_tokens": output,
        "cost_usd": cost,
        "total_tokens": total,
        "context_utilization": context,
        "budgets": budgets,
        "runtime_health": super::runtime_health::RuntimeHealthSnapshot::capture().to_json(),
    })
}
