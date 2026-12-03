use nsh_core::prelude::*;

use crate::components::{column, control, heading, label};
use crate::projection::{FIXTURE, Row};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Section {
    #[default]
    NeedsYou,
    Inbox,
    Projects,
}

impl Section {
    pub const ALL: [Self; 3] = [Self::NeedsYou, Self::Inbox, Self::Projects];

    pub const fn title(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs You",
            Self::Inbox => "Inbox",
            Self::Projects => "Projects",
        }
    }

    pub const fn rows(self) -> &'static [Row] {
        match self {
            Self::NeedsYou => FIXTURE.attention,
            Self::Inbox => FIXTURE.inbox,
            Self::Projects => FIXTURE.projects,
        }
    }
}

pub(crate) fn render(section: Signal<Section>) -> View {
    let mut rail = column()
        .w(px(170.0))
        .flex_shrink(0.0)
        .child(heading("Workspace"));
    for item in Section::ALL {
        rail = rail.child(control(
            move || {
                let marker = if section.get() == item { "▸ " } else { "" };
                format!("{marker}{} · {}", item.title(), item.rows().len())
            },
            move || section.set(item),
        ));
    }
    rail.child(label("No project is connected"))
}
