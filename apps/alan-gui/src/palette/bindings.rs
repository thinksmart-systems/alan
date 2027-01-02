//! One binding drives keyboard registration, visible hints and the subset of
//! Quick Open that the SDK can actually invoke. Do not export private choices
//! (including their names and arguments) as disabled Agent options.
use super::*;

const KEYS: &[(&str, Command)] = &[
    ("mod+0", Command::ToggleDesktop),
    ("mod+o", Command::OpenProject),
    ("mod+j", Command::NextYield),
    ("mod+.", Command::Stop),
    ("mod+shift+c", Command::CopyAttach),
    ("mod+r", Command::Scan),
];

pub(crate) fn shortcuts(store: Store) {
    for (key, command) in KEYS {
        store.workbench_key(key, move || {
            if *command == Command::Stop && store.stage_obscured() {
                return;
            }
            if let Some(reason) = command.disabled(store) {
                store.toast.set(Some((reason.into(), false)));
                return;
            }
            // Global shortcuts don't dismiss an unrelated panel.
            dispatch(store, command, false);
        });
    }
}

impl Command {
    pub(super) fn disabled(&self, store: Store) -> Option<&'static str> {
        match self {
            Command::NextYield if store.attention().is_empty() => Some("No decisions waiting"),
            Command::Stop
                if !store
                    .with_focused(|i| i.snap_current() && i.link == crate::state::Link::Live)
                    .unwrap_or(false) =>
            {
                Some("Waiting for a connected Agent")
            }
            Command::CopyAttach
                if !store
                    .with_focused(|i| i.attach_command().is_some())
                    .unwrap_or(false) =>
            {
                Some("Select a live Agent")
            }
            _ => None,
        }
    }

    fn shortcut(&self) -> Option<String> {
        let &(key, _) = KEYS.iter().find(|(_, c)| self == c)?;
        let key = key.replace("mod+shift+", "shift+mod+");
        let (prefix, suffix) = key.rsplit_once('+')?;
        Some(
            crate::platform_chrome::PlatformChrome::current()
                .format_hint(&format!("{prefix}+{}", suffix.to_uppercase())),
        )
    }
}

impl Item {
    pub(super) fn resolve(&mut self, store: Store) {
        if let Some(reason) = self.command.disabled(store) {
            self.hint = reason.into();
        } else if let Some(hint) = self.command.shortcut() {
            self.hint = hint;
        }
    }

    pub(super) fn agent_item(self, store: Store) -> Option<AgentItem> {
        if guarded_control_for_command(&self.command).is_some() {
            return None;
        }
        let reason = self.command.disabled(store);
        let label = match reason {
            Some(why) => format!("{} · {why}", self.label),
            None => self.label,
        };
        Some(AgentItem::with_disabled(
            format!("{:?}", self.command),
            label,
            reason.is_some(),
        ))
    }
}

#[test]
fn native_and_agent_use_the_current_binding_and_keep_private_targets_out() {
    let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    h.with_agent(move |_| {
        let mut seen = HashSet::new();
        for (key, command) in KEYS {
            assert!(seen.insert(key));
            assert!(command.shortcut().is_some());
        }
        store.palette_query.set("decision".into());
        let next = items(store)
            .into_iter()
            .find(|i| i.command == Command::NextYield)
            .unwrap();
        let reason = next.hint.clone();
        assert_eq!(reason, "No decisions waiting");
        let sdk = next.agent_item(store).unwrap();
        assert!(sdk.is_disabled() && sdk.label.contains(&reason));
        let copy = Item {
            command: Command::CopyAttach,
            label: "private".into(),
            hint: String::new(),
        };
        assert!(copy.agent_item(store).is_none());
        store.palette_open.set(true);
        run(store, &Command::NextYield);
        assert!(store.palette_open.get_untracked());
        assert_eq!(store.toast.get_untracked().unwrap().0, reason);
    });
}
