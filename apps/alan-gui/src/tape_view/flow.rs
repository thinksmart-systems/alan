//! Inline, read-only projections of attributed action receipts. A catalog
//! dispatch is not a reply, and a new stream can outlive its source.
use super::*;
use crate::{
    client::Snapshot,
    model::ActionReceipt,
    state::Instance,
    work::{Destination, Dispatch, Origin},
};
use rail::Mark;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Step {
    receipt: ActionReceipt,
    run: Option<Dispatch>,
    boot: String,
    live: bool,
    origin: Option<Origin>,
    work: Option<String>,
    team: Vec<Member>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Member {
    path: String,
    title: String,
    request: Option<String>,
}

// Only walk observed parent relationships. Siblings of the coordinator and
// detached processes are not members. Preserve a missing census as unknown.
fn members(s: &Snapshot, parent: u64) -> Vec<Member> {
    use std::collections::HashMap;
    let mut kids = HashMap::<_, Vec<_>>::new();
    let mut nodes = HashMap::new();
    for p in s.observed_processes() {
        if p.status == "running"
            && let Some(id) = p.parent_pid
            && p.agent_path == format!("/agent/{}", p.pid)
        {
            nodes.insert(p.pid, p);
            kids.entry(id).or_default().push(p.pid);
        }
    }
    let mut ids = vec![parent];
    let mut seen =
        std::collections::HashSet::from([s.project_root.as_ref().map_or(0, |r| r.root_pid)]);
    let mut team = Vec::new();
    let waiting: HashMap<_, _> = if crate::activity::fresh(s.peers_observed) {
        s.siblings()
            .filter_map(|peer| Some((peer.path.as_str(), &peer.requests.first()?.title)))
            .collect()
    } else {
        HashMap::new()
    };
    while let Some(id) = ids.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Some(p) = nodes.get(&id) else { continue };
        if let Some(children) = kids.remove(&id) {
            ids.extend(children);
        }
        let request = waiting.get(p.agent_path.as_str()).copied().cloned();
        team.push(Member {
            path: p.agent_path.clone(),
            title: p.title.clone(),
            request,
        });
    }
    team
}

pub(super) fn project(i: &Instance, actions: Vec<ActionReceipt>) -> Vec<Step> {
    let s = &i.snap;
    actions
        .into_iter()
        .map(|receipt| {
            let run = receipt.child_run.as_ref().and_then(|_| {
                s.dispatches.iter().find(|r| {
                    r.action_id.as_ref() == Some(&receipt.id) && r.receipt(s) == Some(&receipt)
                })
            });
            let live = run.is_some_and(|r| {
                i.snap_current() && i.link == crate::state::Link::Live && r.live(s)
            });
            let work = run.and_then(|r| r.stream_name.as_ref()).and_then(|name| {
                s.work
                    .iter()
                    .find(|w| &w.name == name && Some(&w.root) == s.project_root.as_ref())
            });
            // A later Resume of the same Workstream still has lineage, but
            // only the creating submission made a split on this Root Tape.
            let origin = work.and_then(|w| {
                let source = w.origin.as_ref()?;
                let number = receipt.input_number?;
                let input = s
                    .tape_frames
                    .iter()
                    .find(|f| f.input_number == Some(number))?;
                let id = input.submission_id.as_deref()?.replace('-', "");
                (id.len() == 32
                    && id.bytes().all(|b| b.is_ascii_hexdigit())
                    && w.name.strip_prefix("fork-") == Some(id.as_str()))
                .then(|| source.clone())
            });
            let team = run
                .filter(|_| live)
                .map_or_else(Vec::new, |r| members(s, r.child_pid));
            Step {
                receipt,
                boot: i.key().to_owned(),
                run: run.cloned(),
                live,
                origin,
                work: work.filter(|w| w.title != w.name).map(|w| w.title.clone()),
                team,
            }
        })
        .collect()
}

// Hide the generated launch heading only when the exact role is already
// present on the linked dispatch. The full frame stays available in detail.
pub(super) fn summarize(frame: &mut TapeFrame, steps: &[Step]) {
    if frame.kind != TapeKind::Input || frame.is_command {
        return;
    }
    let [step] = steps else { return };
    let Some(run) = &step.run else { return };
    let Some((heading, task)) = frame.body.split_once('\n') else {
        return;
    };
    let Some((verb, role)) = heading.split_once(" · ") else {
        return;
    };
    if !task.trim().is_empty() && role == run.role {
        let task = crate::state::preview(task, 88);
        frame.summary = match verb {
            "New Agent" => task,
            "Fork Tape" if step.origin.is_some() => task,
            "Resume" | "Start from result" => format!("{verb} · {task}"),
            _ => return,
        };
    }
}

fn time(ms: Option<u64>) -> String {
    ms.and_then(|t| i64::try_from(t).ok())
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}

fn origin_hint(origin: &Origin) -> View {
    let p = &origin.point;
    let text = format!(
        "{} · turn {}\n{} · {}\n{}",
        origin.title, p.through_turn, origin.stream, p.recorded_at, p.root
    );
    crate::desktop::hint(move || text.clone())
}

pub(crate) fn fork_header(origin: Origin, title: String) -> View {
    let hint = origin_hint(&origin);
    let point = origin.point;
    row()
        .gap(px(9.))
        .py(px(3.))
        .child(rail::fork_mark())
        .child(
            column()
                .gap(px(1.))
                .min_w(px(0.))
                .flex_1()
                .child(
                    caption(format!(
                        "{} · through turn {}",
                        origin.title, point.through_turn
                    ))
                    .text_color(ink::muted)
                    .truncate(),
                )
                .child(
                    small(format!("Fork · {title}"))
                        .text_color(rail::violet)
                        .truncate(),
                ),
        )
        .tooltip(hint)
}

// A source turn belongs to the recorded Workstream. Never attach it
// to a numerically equal checkpoint of the dispatcher's own Tape.
pub(crate) fn branch(i: &Instance, path: &str) -> Option<(Origin, String)> {
    let s = &i.snap;
    let mut owners = s.work.iter().filter(|w| {
        let Destination::Focus { path: target, run } = &w.destination else {
            return false;
        };
        path == target
            && w.current(i)
            && s.dispatches.iter().any(|r| {
                r.child_run_id == *run && r.stream_name.as_ref() == Some(&w.name) && r.live(s)
            })
    });
    let w = owners.next()?;
    if owners.next().is_some() {
        return None;
    }
    Some((w.origin.clone()?, w.title.clone()))
}

pub(super) fn lineage(store: Store) -> View {
    view().child(each(
        move || {
            store
                .with_focused(|i| branch(i, &i.snap.agent))
                .flatten()
                .into_iter()
                .collect::<Vec<_>>()
        },
        content_hash,
        move |row, _| {
            let (origin, title) = row.get();
            fork_header(origin, title)
        },
    ))
}

fn needs(step: &Step) -> bool {
    step.team.iter().any(|m| m.request.is_some())
}
fn failed(step: &Step) -> bool {
    step.receipt.failed()
        || step
            .run
            .as_ref()
            .and_then(|r| r.state.as_deref())
            .is_some_and(|s| matches!(s, "failed" | "timed_out" | "terminated" | "cancelled"))
}
fn status(step: &Step) -> fn() -> Hsla {
    if needs(step) {
        ink::wait
    } else if failed(step) {
        ink::danger
    } else if let Some(run) = &step.run {
        if run.state.as_deref() == Some("completed") {
            ink::run
        } else if step.live {
            ink::accent
        } else {
            ink::muted
        }
    } else if step.receipt.succeeded() {
        ink::run
    } else {
        ink::muted
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tick {
    Quiet,
    Working,
    Attention,
}
fn strip(values: Vec<Tick>) -> View {
    // One canvas, at most 32 strokes. Never average away a lone request.
    let buckets = values
        .chunks(values.len().div_ceil(32).max(1))
        .filter_map(|c| c.iter().max().copied())
        .collect::<Vec<_>>();
    let width = buckets.len() as f32 * 3.5;
    view().flex_shrink_0().child(
        canvas(move || {
            let mut p = Painter::new().line_width(2.);
            for (j, kind) in buckets.iter().enumerate() {
                let x = 2. + j as f32 * 3.5;
                let (y, col) = match kind {
                    Tick::Quiet => (6., ink::muted()),
                    Tick::Working => (4., ink::accent()),
                    Tick::Attention => (1., ink::wait()),
                };
                p = p
                    .stroke_color(col)
                    .begin_path()
                    .move_to(x, y)
                    .line_to(x, 18. - y)
                    .stroke();
            }
            p
        })
        .w(px(width))
        .h(px(18.)),
    )
}

fn people(store: Source, scope: &str, step: &Step, run: &Dispatch) -> View {
    let mut people = step.team.clone();
    if people.len() < 2 && !needs(step) {
        return view();
    }
    let scope = scope.to_owned();
    let run = run.clone();
    let open = signal(false);
    let mut block = column().gap(px(0.)).pl(px(96.));
    let n = people.len();
    let ticks = people
        .iter()
        .map(|m| {
            if m.request.is_some() {
                Tick::Attention
            } else {
                Tick::Quiet
            }
        })
        .collect();
    people.sort_by_key(|m| m.request.is_none());
    let count = people.iter().filter(|m| m.request.is_some()).count();
    let toggle = button_sized(
        move || {
            if open.get() {
                "Less".to_owned()
            } else {
                format!("{n} visible")
            }
        },
        Tone::Quiet,
        BtnSize::Xs,
        move || open.update(|v| *v = !*v),
    );
    let mut summary = row().h(px(26.)).child(strip(ticks)).child(toggle);
    if count > 0 {
        summary = summary.child(caption(format!("Needs you · {count}")).text_color(ink::wait));
    }
    block = block.child(summary);
    block.child(each(
        move || {
            // Show the first unresolved question even at rest. The full live
            // census is opt-in and stays local to this dispatch.
            let visible = if open.get() { n } else { count.min(1) };
            people[..visible].to_vec()
        },
        content_hash,
        move |item, _| {
            let m = item.get();
            let scope = scope.clone();
            let r = run.clone();
            let path = m.path.clone();
            let name = m.request.as_ref().unwrap_or(&m.title).clone();
            row()
                .child(
                    small(name)
                        .text_color(if m.request.is_some() {
                            ink::wait
                        } else {
                            ink::muted
                        })
                        .min_w(px(0.))
                        .flex_1()
                        .truncate(),
                )
                .child(button_sized(
                    format!("Tape · #{} ↗", path.trim_start_matches("/agent/")),
                    Tone::Plain,
                    BtnSize::Xs,
                    move || {
                        if let Some(i) = store.current().filter(|i| {
                            tape_scope(i) == scope
                                && r.live(&i.snap)
                                && members(&i.snap, r.child_pid).iter().any(|n| n.path == path)
                        }) {
                            store.host.inspect_tape(i.key(), &path)
                        } else {
                            store
                                .host
                                .toast
                                .set(Some(("Member changed. Review work again.".into(), false)))
                        }
                    },
                ))
        },
    ))
}

fn line(stamp: String, mark: Mark, tone: fn() -> Hsla) -> View {
    row()
        .h(px(rail::H))
        .gap(px(0.))
        .child(rail::index(stamp))
        .child(rail::edge(mark, tone))
}

fn draw_step(store: Source, scope: &str, step: Step) -> View {
    let tone = status(&step);
    let a = &step.receipt;
    let mut body = column().gap(px(0.));
    let Some(run) = &step.run else {
        let open = signal(false);
        let label = format!("{} · {} · {}", a.id, a.name, a.status);
        let scope = scope.to_owned();
        return body
            .child(
                line(a.id.clone(), Mark::Action, tone)
                    .child(small(a.title.clone()).truncate().min_w(px(0.)).flex_1())
                    .child(
                        mono_small(if a.failed() {
                            a.status.to_owned()
                        } else {
                            a.glyph().into()
                        })
                        .text_color(tone),
                    )
                    .cursor_pointer()
                    .hover(|s| s.bg(ink::hover()))
                    .accessible(true)
                    .role(AccessibilityRole::Button)
                    .label(label.clone())
                    .tooltip(crate::desktop::hint(move || label.clone()))
                    .on_press(move || open.update(|v| *v = !*v)),
            )
            .child(when(
                move || open.get(),
                move || receipts::receipt(store, scope.clone(), step.receipt.clone()),
            ));
    };
    let branch = step.origin.is_some();
    let settled = run.running == Some(false)
        && matches!(
            run.state.as_deref(),
            Some("completed" | "failed" | "cancelled" | "paused" | "terminated" | "timed_out")
        );
    let paired = settled && !branch;
    let mark = if branch {
        Mark::Fork
    } else if paired {
        Mark::Sent
    } else {
        Mark::Open
    };
    let role = if branch {
        format!("Fork · {}", run.role)
    } else if let Some(title) = &step.work
        && title != &run.role
    {
        format!("{} · {title}", run.role)
    } else {
        run.role.clone()
    };
    let color = if branch {
        rail::violet as fn() -> Hsla
    } else {
        ink::accent
    };
    let role = small(role).min_w(px(0.)).truncate().text_color(color);
    let mut first = line(time(run.started_at_ms), mark, color).child(if branch {
        role.font_weight(FontWeight::MEDIUM)
    } else {
        role.flex_1()
    });
    if let Some(source) = &step.origin {
        first = first.child(
            view()
                .pl(px(14.))
                .min_w(px(0.))
                .flex_1()
                .tooltip(origin_hint(source))
                .child(
                    caption(format!(
                        "{} · turn {}",
                        source.title, source.point.through_turn
                    ))
                    .text_color(ink::muted)
                    .truncate(),
                ),
        );
    }
    if step.live {
        first = first.child(handoffs::peek(store, step.boot.clone(), run.clone()));
    }
    if !step.live && !paired && !branch {
        first = first.child(
            view()
                .pr(px(7.))
                .child(mono_small(format!("#{}", run.child_pid))),
        );
    }
    if !settled {
        first = first.child(
            caption(run.state.clone().unwrap_or_else(|| {
                if step.live {
                    "Running".into()
                } else {
                    "Unconfirmed".into()
                }
            }))
            .text_color(tone),
        );
    }
    let open = signal(false);
    let hovered = signal(false);
    let selectable = |v: View| {
        v.cursor_pointer()
            .on_mouse_enter(move |_: &nsh_core::element::MouseEvent| hovered.set(true))
            .on_mouse_leave(move |_: &nsh_core::element::MouseEvent| hovered.set(false))
            .bg(move || {
                if branch {
                    if hovered.get() || open.get() {
                        hexa(0xa381f023)
                    } else {
                        hexa(0xa381f010)
                    }
                } else if hovered.get() || open.get() {
                    ink::hover()
                } else {
                    ink::clear()
                }
            })
            .on_press(move || open.update(|v| *v = !*v))
    };
    body = body.child(selectable(first));
    if settled {
        let result = run.state.as_deref().unwrap_or_default();
        let returned = result == "completed";
        let answer = a.child_reply.as_deref().filter(|_| returned);
        let mut reply = line(
            time(run.finished_at_ms),
            if branch {
                Mark::Tip
            } else if returned {
                Mark::Return
            } else {
                Mark::Stop
            },
            if branch { rail::violet } else { tone },
        );
        if let Some(text) = answer {
            reply = reply.child(small(text.to_owned()).min_w(px(0.)).flex_1().truncate());
        }
        if answer.is_none() {
            reply = reply.child(caption(result.to_owned()).text_color(tone));
        }
        body = body.child(selectable(reply));
    }
    body = body.child(people(store, scope, &step, run));
    let scope = scope.to_owned();
    body.child(when(
        move || open.get(),
        move || receipts::receipt(store, scope.clone(), step.receipt.clone()),
    ))
}

fn batch(store: Source, scope: String, steps: Vec<Step>) -> View {
    let n = steps.len();
    let runs = steps[0].run.is_some();
    let label = if runs {
        format!("{n} dispatches")
    } else {
        format!("{n} reads")
    };
    let ticks = steps
        .iter()
        .map(|s| {
            if needs(s) || failed(s) {
                Tick::Attention
            } else if s.live {
                Tick::Working
            } else {
                Tick::Quiet
            }
        })
        .collect();
    let open = signal(false);
    let mut head = line(String::new(), Mark::Group, ink::muted)
        .child(small(label).flex_1().min_w(px(0.)).truncate())
        .child(strip(ticks))
        .child(button_sized(
            move || if open.get() { "Less" } else { "Show" },
            Tone::Quiet,
            BtnSize::Xs,
            move || open.update(|v| *v = !*v),
        ));
    if runs {
        let done = steps
            .iter()
            .filter(|s| {
                s.run
                    .as_ref()
                    .is_some_and(|r| r.state.as_deref() == Some("completed"))
            })
            .count();
        head = head.child(caption(format!("{done}/{n}")));
    }
    column().gap(px(0.)).child(head).child(each(
        move || {
            steps
                .iter()
                .filter(|s| open.get() || needs(s) || failed(s))
                .cloned()
                .collect::<Vec<_>>()
        },
        content_hash,
        move |item, _| draw_step(store, &scope, item.get()),
    ))
}

pub(super) fn render(store: Source, scope: &str, steps: Vec<Step>, compact: bool) -> View {
    let mut body = column().gap(px(0.));
    let can_group = |s: &Step| {
        s.origin.is_none()
            && (s.run.is_some()
                || (s.receipt.succeeded()
                    && s.receipt.child_run.is_none()
                    && matches!(
                        s.receipt.name.as_str(),
                        "read" | "read_file" | "list_dir" | "grep" | "glob" | "search"
                    )))
    };
    for group in
        steps.chunk_by(|a, b| can_group(a) && can_group(b) && a.run.is_some() == b.run.is_some())
    {
        if group.len() >= 4 && compact {
            body = body.child(batch(store, scope.into(), group.to_vec()));
        } else {
            for step in group {
                body = body.child(draw_step(store, scope, step.clone()))
            }
        }
    }
    body
}
