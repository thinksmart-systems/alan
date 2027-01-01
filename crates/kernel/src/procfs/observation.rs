//! A Process publishes its IO and notifications under the same state lock.
//! Replay and subsequent events share a queue. Only the consumer calls sinks.

use std::collections::VecDeque;
use std::sync::Arc;

use alan_ap::{
    ErrorCode, ProcessEvent, ProcessEventSink, ProcessEventSource, ProcessInputEventSink,
    ProcessInputEventSource, ProcessIoEventKind, ProcessIoEventSink, ProcessIoEventSource,
    ProcessOutputEventSink, ProcessOutputEventSource,
};
use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot};

use super::{Pid, ProcFs, Status, parse_pid};

// This is transient notification replay. IO bytes and exit records live
// separately. Reserve the last two queue entries for runner output and exit.
const HISTORY: usize = 4096;
const QUEUED: usize = 256;

enum Sink {
    All(Arc<dyn ProcessEventSink>),
    Io(Arc<dyn ProcessIoEventSink>),
    Input(Arc<dyn ProcessInputEventSink>),
    Output(Arc<dyn ProcessOutputEventSink>),
}

impl Sink {
    async fn deliver(&self, pid: &str, event: &ProcessEvent) {
        use ProcessEvent::{Input, Output};
        match (self, event) {
            (Self::All(sink), event) => sink.process_event(pid, event.clone()).await,
            (Self::Input(sink), Input { count }) => sink.input_appended(pid, *count).await,
            (Self::Output(sink), Output { count }) => sink.output_appended(pid, *count).await,
            (Self::Io(sink), Input { count }) => {
                sink.io_appended(pid, ProcessIoEventKind::Input, *count)
                    .await
            }
            (Self::Io(sink), Output { count }) => {
                sink.io_appended(pid, ProcessIoEventKind::Output, *count)
                    .await
            }
            _ => {}
        }
    }
}

enum Notification {
    Subscribe(Sink, VecDeque<ProcessEvent>),
    Event(ProcessEvent),
}

type Message = (Notification, Option<oneshot::Sender<()>>);
pub(super) type Receipt = Option<oneshot::Receiver<()>>;

pub(super) async fn delivered(receipt: Receipt) {
    if let Some(receipt) = receipt {
        let _ = receipt.await;
    }
}

struct Delivery {
    tx: mpsc::Sender<Message>,
    worker: tokio::task::Id,
}

impl Delivery {
    fn start(pid: Pid) -> Self {
        let (tx, mut rx) = mpsc::channel::<Message>(QUEUED);
        let worker = tokio::spawn(async move {
            let mut sinks: Vec<Sink> = Vec::new();
            let pid = pid.as_u64().to_string();
            while let Some((message, mut done)) = rx.recv().await {
                match message {
                    Notification::Subscribe(sink, history) => {
                        let replay = async {
                            for event in &history {
                                sink.deliver(&pid, event).await;
                            }
                        };
                        if let Some(mut ready) = done.take() {
                            // Cancelling a pending registration must also
                            // drop a blocked callback and unblock the queue.
                            tokio::select! {
                                biased;
                                () = ready.closed() => continue,
                                () = replay => {}
                            }
                            if ready.send(()).is_err() {
                                continue;
                            }
                        } else {
                            replay.await;
                        }
                        sinks.push(sink);
                    }
                    Notification::Event(event) => {
                        for sink in &sinks {
                            sink.deliver(&pid, &event).await;
                        }
                    }
                }
                if let Some(done) = done {
                    let _ = done.send(());
                }
            }
        });
        Self {
            tx,
            worker: worker.id(),
        }
    }

    fn send(&self, notification: Notification) -> Receipt {
        // A callback can write to this Process. Queue it in commit order, but
        // it cannot wait for the current callback to return.
        let (done, receipt) = if tokio::task::try_id() == Some(self.worker) {
            (None, None)
        } else {
            let (tx, rx) = oneshot::channel();
            (Some(tx), Some(rx))
        };
        let queued = self.tx.try_send((notification, done));
        debug_assert!(!matches!(queued, Err(mpsc::error::TrySendError::Full(_))));
        receipt
    }
}

#[derive(Default)]
pub(super) struct Observations {
    history: VecDeque<ProcessEvent>,
    delivery: Option<Delivery>,
}

impl Observations {
    pub(super) fn check_capacity(&self) -> Result<(), ErrorCode> {
        if self.delivery.as_ref().is_some_and(|d| d.tx.capacity() <= 2) {
            return Err(ErrorCode::RateLimited);
        }
        Ok(())
    }

    pub(super) fn publish(&mut self, event: ProcessEvent) -> Receipt {
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(event.clone());
        self.delivery
            .as_ref()
            .and_then(|d| d.send(Notification::Event(event)))
    }

    pub(super) fn finish(&mut self) -> Receipt {
        let receipt = self.publish(ProcessEvent::Status {
            status: "exited".into(),
        });
        self.delivery = None;
        receipt
    }
}

impl ProcFs {
    async fn subscribe(&self, pid: &str, sink: Sink) -> Result<(), ErrorCode> {
        let pid = parse_pid(pid).ok_or(ErrorCode::BadRequest)?;
        let receipt = {
            let mut state = self.state.lock().await;
            let running =
                state.table.get(pid).ok_or(ErrorCode::NotFound)?.status == Status::Running;
            let log = state
                .observations
                .get_mut(&pid)
                .ok_or(ErrorCode::NotFound)?;
            log.check_capacity()?;
            let worker = log.delivery.get_or_insert_with(|| Delivery::start(pid));
            let receipt = worker.send(Notification::Subscribe(sink, log.history.clone()));
            if !running {
                log.delivery = None;
            }
            receipt
        };
        delivered(receipt).await;
        Ok(())
    }
}

#[async_trait]
impl ProcessOutputEventSource for ProcFs {
    async fn subscribe_process_output(
        &self,
        pid: &str,
        sink: Arc<dyn ProcessOutputEventSink>,
    ) -> Result<(), ErrorCode> {
        self.subscribe(pid, Sink::Output(sink)).await
    }
}

#[async_trait]
impl ProcessInputEventSource for ProcFs {
    async fn subscribe_process_input(
        &self,
        pid: &str,
        sink: Arc<dyn ProcessInputEventSink>,
    ) -> Result<(), ErrorCode> {
        self.subscribe(pid, Sink::Input(sink)).await
    }
}

#[async_trait]
impl ProcessIoEventSource for ProcFs {
    async fn subscribe_process_io(
        &self,
        pid: &str,
        sink: Arc<dyn ProcessIoEventSink>,
    ) -> Result<(), ErrorCode> {
        self.subscribe(pid, Sink::Io(sink)).await
    }
}

#[async_trait]
impl ProcessEventSource for ProcFs {
    async fn subscribe_process_events(
        &self,
        pid: &str,
        sink: Arc<dyn ProcessEventSink>,
    ) -> Result<(), ErrorCode> {
        self.subscribe(pid, Sink::All(sink)).await
    }
}
