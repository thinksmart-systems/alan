//! Only Settings can change the selected machine's external client access.
use super::*;
use crate::ap_model::ExternalAccess;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ClientRow {
    path: String,
    title: String,
    expected: ExternalAccess,
    boot: Option<String>,
}

impl MobileUiState {
    pub(crate) fn client_access(&self) -> Vec<ClientRow> {
        if !matches!(self.transport_state, TransportState::Connected { .. }) {
            return Vec::new();
        }
        let streams = &self.snapshot.workstreams;
        streams
            .iter()
            .filter_map(|ws| {
                Some(ClientRow {
                    expected: ws.delegation?,
                    boot: self.host_boot_id.clone(),
                    path: ws.agent_path.clone(),
                    title: ws.display_title(streams),
                })
            })
            .collect()
    }
}

pub(crate) fn connection(
    host: &str,
    transport: &TransportState,
    banner: Option<&str>,
    clients: Vec<ClientRow>,
    dispatch: &ActionCallback,
) -> View {
    let machine = host_connection_section(host, transport, banner, dispatch);
    if clients.is_empty() {
        return machine;
    }
    let mut rows = vstack().w_full();
    for (i, client) in clients.into_iter().enumerate() {
        let ClientRow {
            path,
            title,
            expected,
            boot,
        } = client;
        if i > 0 {
            rows = rows.child(inset_divider());
        }
        let (action, detail) = match expected {
            ExternalAccess::Allowed(_) => (
                Some(("Revoke Access", ThemePalette::STATUS_DANGER)),
                "Blocks external input and pauses the queue. The current turn can finish.",
            ),
            ExternalAccess::Revoked(_) => (
                Some(("Restore Access", ThemePalette::ACTION_PRIMARY)),
                "Allows the same client to send input again. This won’t resume queued work.",
            ),
            ExternalAccess::Waiting => (None, "Review this connection on the workstation."),
        };
        let mut row = vstack()
            .w_full()
            .px(px(16.))
            .py(px(10.))
            .gap(px(4.))
            .child(
                text(title.clone())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ThemePalette::TEXT_PRIMARY),
            )
            .child(
                text(detail)
                    .text_size(px(14.))
                    .text_color(ThemePalette::TEXT_SECONDARY),
            );
        if let Some((label, color)) = action {
            let send = dispatch.clone();
            row = row.child(
                pill_button(
                    label,
                    None,
                    ThemePalette::SURFACE_GROUPED_CARD,
                    color,
                    move || {
                        send(UiAction::ChangeClientAccess {
                            agent_path: path.clone(),
                            expected,
                            boot: boot.clone(),
                        });
                    },
                )
                .role(AccessibilityRole::Button)
                .label(format!("{label} · {title}"))
                .w_full(),
            );
        }
        rows = rows.child(row);
    }
    vstack()
        .w_full()
        .gap(px(22.))
        .child(machine)
        .child(grouped_section("EXTERNAL CLIENT ACCESS", rows))
}
