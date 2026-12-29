//! Background `aP` event and output tail tasks spawned per live Host attachment.

use tokio::sync::{Notify, mpsc};

use crate::client::Session;
use crate::model::Utf8Carry;

use super::Update;

/// Any bytes on an owner event stream mark the projection dirty.
pub(super) async fn hint_tail(session: Session, path: String, dirty: std::sync::Arc<Notify>) {
    let Ok(length) = session.shell.stat(&path).await.map(|s| s.length) else {
        return;
    };
    let Ok(mut tail) = session.shell.tail_from(&path, length).await else {
        return;
    };
    while let Ok(bytes) = tail.read(4096).await {
        if bytes.is_empty() {
            break;
        }
        dirty.notify_one();
    }
}

/// Live assistant text between Tape commits; starts at the current edge.
pub(super) async fn output_tail(
    session: Session,
    agent: String,
    route: tokio::sync::watch::Receiver<super::feeds::Route>,
    key: String,
    updates: mpsc::UnboundedSender<Update>,
) {
    let path = format!("{agent}/io/output");
    let Ok(length) = session.shell.stat(&path).await.map(|s| s.length) else {
        return;
    };
    let Ok(mut tail) = session.shell.tail_from(&path, length).await else {
        return;
    };
    let mut offset = length;
    let mut carry = Utf8Carry::default();
    while let Ok(bytes) = tail.read(4096).await {
        if bytes.is_empty() {
            break;
        }
        offset = offset.saturating_add(bytes.len() as u64);
        let text = carry.push(&bytes);
        let end_offset = carry.decoded_end(offset);
        let route = *route.borrow();
        if !text.is_empty()
            && let Some(ticket) = route.ticket
        {
            let _ = updates.send(Update::TileOutput {
                key: key.clone(),
                agent: agent.clone(),
                ticket,
                end_offset,
                text: text.clone(),
            });
        }
        if !text.is_empty()
            && let Some(epoch) = route.epoch
            && updates
                .send(Update::Output {
                    key: key.clone(),
                    agent: agent.clone(),
                    epoch,
                    end_offset,
                    text,
                })
                .is_err()
        {
            break;
        }
    }
}
