//! Read the existing procfs projection. Neither a grant nor a client listing is
//! evidence that a process has a mount.
use super::*;

impl Store {
    pub(crate) fn agent_resources(&self, boot: &str, agent: &str) {
        let Some(path) = self
            .live_agent(boot, agent)
            .and_then(|a| a.strip_prefix("/agent/")?.parse::<u64>().ok())
            .map(|pid| format!("/proc/{pid}/namespace"))
        else {
            self.toast
                .set(Some(("Agent resources unavailable".into(), false)));
            return;
        };
        self.browse(boot.into(), path);
    }
}

pub(super) fn process(path: &str) -> Option<u64> {
    path.strip_prefix("/proc/")?
        .strip_suffix("/namespace")?
        .parse()
        .ok()
}

fn complete_lines(file: &FsPreview) -> impl Iterator<Item = &str> {
    let text = if file.truncated {
        file.content
            .rsplit_once('\n')
            .map_or("", |(lines, _)| lines)
    } else {
        &file.content
    };
    text.lines()
}

fn access(line: &str) -> (&str, &'static str) {
    match line.rsplit_once(' ') {
        Some((path, "ro")) if path.starts_with('/') => (path, "Read"),
        Some((path, "rw")) if path.starts_with('/') => (path, "Read / write"),
        _ => (line, "Unknown"),
    }
}

fn system_path(path: &str) -> bool {
    matches!(
        path.split('/').nth(1),
        Some("bin" | "man" | "lib" | "srv" | "proc" | "agent" | "dev" | "sys")
    )
}

fn mount_row(line: &str) -> View {
    let (mount, rights) = access(line);

    row()
        .h(px(24.))
        .gap(px(8.))
        .items_center()
        .child(
            mono(mount.to_owned())
                .text_size(px(ts::PATH))
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .tooltip(crate::desktop::hint(mount.to_owned())),
        )
        .child(caption(rights))
}

pub(super) fn render(store: Store, key: String, seq: u64, pid: u64, file: FsPreview) -> View {
    let raw = signal(false);
    let machine = super::super::island::machine_label(store, &key);
    let mounts = file.clone();
    let mount_list = move || {
        let file = &mounts;
        let mut list = column().px(px(14.)).gap(px(4.));
        if file.truncated || file.content.is_empty() {
            list = list.child(caption(if file.truncated {
                "Partial mount list · refresh for changes"
            } else {
                "No mounts reported"
            }));
        }
        list = list.child(
            caption("Mount modes at last read · source, lease and service access unknown")
                .truncate()
                .tooltip(crate::desktop::hint(
                    "A mount mode alone does not establish service access or lease validity.",
                )),
        );
        let (system, work): (Vec<_>, Vec<_>) =
            complete_lines(file).partition(|line| system_path(access(line).0));
        for line in work {
            list = list.child(mount_row(line));
        }
        if !system.is_empty() {
            let expanded = signal(false);
            let count = system.len();
            let items: Vec<_> = system.into_iter().map(str::to_string).collect();
            list = list
                .child(button_sized(
                    move || {
                        format!(
                            "{} System paths · {count}",
                            if expanded.get() { "▾" } else { "▸" }
                        )
                    },
                    Tone::Quiet,
                    BtnSize::Xs,
                    move || expanded.update(|v| *v = !*v),
                ))
                .child(when(
                    move || expanded.get(),
                    move || {
                        items.iter().fold(column().gap(px(4.)), |list, line| {
                            list.child(mount_row(line))
                        })
                    },
                ));
        }
        scroll().flex_1().child(list)
    };
    column()
        .flex_1()
        .min_h(px(0.))
        .child(
            row()
                .px(px(14.))
                .h(px(36.))
                .gap(px(6.))
                .child(
                    body(format!("{machine} · /agent/{pid}"))
                        .flex_1()
                        .truncate(),
                )
                .child(button(
                    move || if raw.get() { "Mounts" } else { "Raw" },
                    Tone::Quiet,
                    move || raw.update(|v| *v = !*v),
                )),
        )
        .child(when(move || !raw.get(), mount_list))
        .child(when(
            move || raw.get(),
            move || floating_ask::file_preview(store, key.clone(), seq, file.clone()),
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_process_records_describe_mount_modes() {
        let file = FsPreview {
            path: "/proc/9/namespace".into(),
            content: "/mnt/peer/mini ro\n/mnt/term/partial rw".into(),
            truncated: true,
        };
        assert_eq!(
            complete_lines(&file).collect::<Vec<_>>(),
            vec!["/mnt/peer/mini ro"]
        );
        assert!(system_path("/bin/task"));
        assert!(!system_path("/mnt/peer/mini/bin"));
        assert!(!system_path("/binary"));
        assert_eq!(process("/proc/9/namespace"), Some(9));
        assert_eq!(process("/agent/9"), None);
        assert_eq!(process("/proc/self/namespace"), None);
        assert_eq!(
            access("/mnt/peer/mini/docs rw"),
            ("/mnt/peer/mini/docs", "Read / write")
        );
        assert_eq!(
            access("/mnt/term/My docs ro"),
            ("/mnt/term/My docs", "Read")
        );
        assert_eq!(access("/mnt/proj r").1, "Unknown");
    }
}
