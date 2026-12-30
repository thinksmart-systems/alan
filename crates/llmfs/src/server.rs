//! The aP `FileServer` implementation over the `/mnt/llm` tree.

use std::sync::Arc;

use alan_ap::{ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat};
use async_trait::async_trait;

use crate::connection::OperationKind;
use crate::ctl::{self, AccountCommand, PoolCommand, RootCommand, RuntimeCommand};
use crate::events::{EventKind, EventRecord};
use crate::generation::{
    Generation, Target, abort_generation, commit_request, fail_oversized_request,
};
use crate::projection::computed_bytes;
use crate::resolve;
use crate::state::Shared;
use crate::tree::{Callable, Node, is_readable, is_writable, slice};
use crate::{Len, LlmFid, LlmFs, MAX_DOC_BYTES, MAX_GENERATION_DOC_BYTES};

impl LlmFs {
    fn node_of(&self, fid: Fid) -> Result<Node, ErrorCode> {
        if fid == Fid::ROOT {
            return Ok(Node::Root);
        }
        let state = crate::lock_unpoisoned(&self.state);
        state
            .fids
            .get(&(self.view_id, fid))
            .map(|f| f.node.clone())
            .ok_or(ErrorCode::NotFound)
    }

    fn child(&self, node: &Node, name: &str) -> Result<Node, ErrorCode> {
        let state = crate::lock_unpoisoned(&self.state);
        resolve::child(&state, self, node, name)
    }

    fn computed_bytes(&self, node: &Node) -> Result<Vec<u8>, ErrorCode> {
        let state = crate::lock_unpoisoned(&self.state);
        computed_bytes(
            &state,
            &self.shared,
            node,
            self.allowed_connections.as_deref(),
            self.view_id,
        )
    }
}

/// Reserve an operation on a callable, returning the Generation target.
fn reserve_target(
    shared: &Shared,
    callable: &Callable,
    kind: OperationKind,
) -> Result<Target, ErrorCode> {
    match callable {
        Callable::Connection(name) => {
            let connection = shared.legacy(name).ok_or(ErrorCode::NotFound)?;
            connection.try_reserve(kind)?;
            Ok(Target::Connection(connection))
        }
        Callable::AccountCall { account, model } => {
            let entry = shared.account(account).ok_or(ErrorCode::NotFound)?;
            if !entry.enabled() || shared.cooldowns.is_cooling(account) {
                return Err(ErrorCode::NoAccess);
            }
            let connection = entry.call(model).ok_or(ErrorCode::NotFound)?;
            connection.try_reserve(kind)?;
            Ok(Target::Connection(connection))
        }
        Callable::Pool(name) => {
            let pool = shared.pool(name).ok_or(ErrorCode::NotFound)?;
            crate::generation::candidates::pool_candidates(&pool, shared, kind)?;
            pool.meter
                .reserve(kind, crate::ConnectionLimits::default())?;
            Ok(Target::Pool(pool))
        }
    }
}

#[async_trait]
impl FileServer for LlmFs {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        if newfid == Fid::ROOT {
            return Err(ErrorCode::BadRequest);
        }
        let mut node = self.node_of(fid)?;
        for name in names {
            node = self.child(&node, name)?;
        }
        let mut state = crate::lock_unpoisoned(&self.state);
        let newfid = (self.view_id, newfid);
        if state.fids.contains_key(&newfid) {
            return Err(ErrorCode::BadRequest);
        }
        let qid = state.qid(&self.shared, &node);
        state.fids.insert(newfid, LlmFid::at(node));
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        let mut state = crate::lock_unpoisoned(&self.state);
        let fid_key = (self.view_id, fid);
        if state.fids.get(&fid_key).is_some_and(|f| f.mode.is_some()) {
            return Err(ErrorCode::BadRequest);
        }
        let node = if fid == Fid::ROOT {
            Node::Root
        } else {
            state
                .fids
                .get(&fid_key)
                .map(|f| f.node.clone())
                .ok_or(ErrorCode::NotFound)?
        };

        if mode.is_write() && !is_writable(&node) {
            return Err(ErrorCode::NoAccess);
        }
        if mode.is_read() && !is_readable(&node) {
            return Err(ErrorCode::NoAccess);
        }

        if let Node::CallableClone(callable)
        | Node::CallableEvaluate(callable)
        | Node::CallableDecide(callable) = &node
        {
            if !matches!(mode, OpenMode::ReadWrite) {
                return Err(ErrorCode::NoAccess);
            }
            let kind = match &node {
                Node::CallableClone(_) => OperationKind::Generation,
                Node::CallableEvaluate(_) => OperationKind::Evaluation,
                Node::CallableDecide(_) => OperationKind::Decision,
                _ => unreachable!(),
            };
            let target = reserve_target(&self.shared, callable, kind)?;
            let next = state.next_gen.entry(self.view_id).or_default();
            let sequence = *next;
            *next += 1;
            state.listing_version += 1;
            let key = callable.key();
            let display_name = callable.display_name();
            let mut generation = Generation::new(
                target,
                key.clone(),
                display_name,
                self.shared.clone(),
                sequence,
                kind,
            );
            generation.view_id = self.view_id;
            generation.account = callable.account().map(str::to_string);
            generation.role_default_reasoning_effort = self.default_reasoning_effort;
            let id = generation.id();
            state.gens.insert(
                crate::operation_key(self.view_id, &id),
                Arc::new(generation),
            );
            if let Some(f) = state.fids.get_mut(&fid_key) {
                f.clone_gen = Some(id);
            }
            crate::reap_terminal_generations(&mut state, &key, self.view_id);
        }

        let opened_events = if let Node::GenEvents(id) = &node {
            Some(state.gens.get(id).ok_or(ErrorCode::NotFound)?.events())
        } else if let Node::Events = &node {
            Some(self.shared.events.stream())
        } else {
            None
        };
        let qid = state.qid(&self.shared, &node);
        if let Some(f) = state.fids.get_mut(&fid_key) {
            f.mode = Some(mode);
            f.events = opened_events;
        }
        Ok(qid)
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        let (node, clone_gen, opened_events) = {
            let state = crate::lock_unpoisoned(&self.state);
            if fid == Fid::ROOT {
                (Node::Root, None, None)
            } else {
                let f = state
                    .fids
                    .get(&(self.view_id, fid))
                    .ok_or(ErrorCode::NotFound)?;
                if !f.mode.is_some_and(OpenMode::is_read) {
                    return Err(ErrorCode::NoAccess);
                }
                (f.node.clone(), f.clone_gen.clone(), f.events.clone())
            }
        };
        if let Some(id) = clone_gen {
            return Ok(slice(id.into_bytes(), offset, count));
        }

        if let Node::GenEvents(id) = &node {
            let events = if let Some(events) = opened_events {
                events
            } else {
                let state = crate::lock_unpoisoned(&self.state);
                state.gens.get(id).ok_or(ErrorCode::NotFound)?.events()
            };
            return Ok(events.read(offset, count).await);
        }
        if let Node::Events = &node {
            let events = opened_events.unwrap_or_else(|| self.shared.events.stream());
            return Ok(events.read(offset, count).await);
        }

        let bytes = self.computed_bytes(&node)?;
        Ok(slice(bytes, offset, count))
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        // Phase 1, under the lock: check write intent, resolve the node, and
        // either buffer a `data` write or extract a control command.
        enum Action {
            Buffered,
            AbortGeneration(Arc<Generation>),
            Root(RootCommand),
            Account(String, AccountCommand),
            Pool(String, PoolCommand),
        }

        let action = {
            let mut state = crate::lock_unpoisoned(&self.state);
            let fid = (self.view_id, fid);
            let f = state.fids.get(&fid).ok_or(ErrorCode::NotFound)?;
            if !f.mode.is_some_and(OpenMode::is_write) {
                return Err(ErrorCode::NoAccess);
            }
            match f.node.clone() {
                Node::GenData(id) => {
                    let max_doc_bytes = match state.gens.get(&id).map(|g| g.kind()) {
                        Some(OperationKind::Generation) => MAX_GENERATION_DOC_BYTES,
                        _ => MAX_DOC_BYTES,
                    };
                    let start = usize::try_from(offset).map_err(|_| ErrorCode::BadRequest)?;
                    let end = start.checked_add(data.len()).ok_or(ErrorCode::BadRequest)?;
                    if end > max_doc_bytes {
                        if let Some(f) = state.fids.get_mut(&fid) {
                            f.write_overflowed = true;
                            f.write_buf.clear();
                        }
                        return Err(ErrorCode::BadRequest);
                    }
                    let fid_entry = state.fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
                    if fid_entry.write_overflowed {
                        return Err(ErrorCode::BadRequest);
                    }
                    let buf = &mut fid_entry.write_buf;
                    if buf.len() < end {
                        buf.resize(end, 0);
                    }
                    buf[start..end].copy_from_slice(data);
                    Action::Buffered
                }
                Node::GenCtl(id) => {
                    if data.len() > MAX_DOC_BYTES {
                        return Err(ErrorCode::BadRequest);
                    }
                    if String::from_utf8_lossy(data).trim() != "abort" {
                        return Err(ErrorCode::BadRequest);
                    }
                    Action::AbortGeneration(
                        state.gens.get(&id).cloned().ok_or(ErrorCode::NotFound)?,
                    )
                }
                Node::Ctl => Action::Root(ctl::parse_root(data)?),
                Node::AccountCtl(account) => Action::Account(account, ctl::parse_account(data)?),
                Node::PoolCtl(pool) => Action::Pool(pool, ctl::parse_pool(data)?),
                _ => return Err(ErrorCode::Unsupported),
            }
        };

        match action {
            Action::Buffered => Ok(data.len() as u32),
            Action::AbortGeneration(generation) => {
                abort_generation(&generation).await?;
                Ok(data.len() as u32)
            }
            Action::Root(command) => {
                self.apply_root_command(command)?;
                Ok(data.len() as u32)
            }
            Action::Account(account, command) => {
                self.apply_account_command(&account, command)?;
                Ok(data.len() as u32)
            }
            Action::Pool(pool, command) => {
                self.apply_pool_command(&pool, command)?;
                Ok(data.len() as u32)
            }
        }
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let (qid, len, writable) = {
            let state = crate::lock_unpoisoned(&self.state);
            let (node, opened_events) = if fid == Fid::ROOT {
                (Node::Root, None)
            } else {
                let f = state
                    .fids
                    .get(&(self.view_id, fid))
                    .ok_or(ErrorCode::NotFound)?;
                (f.node.clone(), f.events.clone())
            };
            let qid = state.qid(&self.shared, &node);
            let len = match &node {
                Node::GenEvents(id) => match opened_events {
                    Some(events) => Len::Events(events),
                    None => match state.gens.get(id) {
                        Some(generation) => Len::Events(generation.events()),
                        None => Len::Now(0),
                    },
                },
                Node::Events => {
                    Len::Events(opened_events.unwrap_or_else(|| self.shared.events.stream()))
                }
                other => Len::Now(
                    computed_bytes(
                        &state,
                        &self.shared,
                        other,
                        self.allowed_connections.as_deref(),
                        self.view_id,
                    )
                    .map(|b| b.len() as u64)
                    .unwrap_or(0),
                ),
            };
            let writable = is_writable(&node);
            (qid, len, writable)
        };
        let length = match len {
            Len::Now(n) => n,
            Len::Events(s) => s.len().await,
        };
        Ok(Stat {
            name: String::new(),
            qid,
            length,
            executable: false,
            writable,
        })
    }

    async fn create(
        &self,
        _fid: Fid,
        _newfid: Fid,
        _name: &str,
        _kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    async fn remove(&self, _fid: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        if fid == Fid::ROOT {
            return Ok(());
        }
        let commit = {
            let mut state = crate::lock_unpoisoned(&self.state);
            let Some(f) = state.fids.remove(&(self.view_id, fid)) else {
                return Err(ErrorCode::NotFound);
            };
            match f.node {
                Node::GenData(id) if f.mode.is_some_and(OpenMode::is_write) => {
                    let generation = state.gens.get(&id).cloned().ok_or(ErrorCode::BadRequest)?;
                    Some((f.write_buf, f.write_overflowed, generation))
                }
                _ => None,
            }
        };

        let Some((buf, write_overflowed, generation)) = commit else {
            return Ok(());
        };
        if write_overflowed {
            return fail_oversized_request(generation).await;
        }
        commit_request(buf, generation).await
    }
}

impl LlmFs {
    fn enqueue(&self, command: RuntimeCommand) -> Result<(), ErrorCode> {
        if let Some(sender) = crate::lock_unpoisoned(&self.shared.commands).as_ref() {
            sender.try_send(command).map_err(|_| ErrorCode::Io)?;
        }
        Ok(())
    }

    fn apply_root_command(&self, command: RootCommand) -> Result<(), ErrorCode> {
        match command {
            RootCommand::Reload => {
                self.enqueue(RuntimeCommand::Reload)?;
                self.shared
                    .events
                    .emit(EventRecord::new(EventKind::Control).reason("reload"));
            }
            RootCommand::RefreshAllQuotas => {
                self.enqueue(RuntimeCommand::RefreshAllQuotas)?;
                self.shared
                    .events
                    .emit(EventRecord::new(EventKind::Quota).reason("refresh-all-quotas"));
            }
            RootCommand::RefreshStaleQuotas(stale_secs) => {
                self.enqueue(RuntimeCommand::RefreshStaleQuotas {
                    account: None,
                    stale_secs,
                })?;
                self.shared
                    .events
                    .emit(EventRecord::new(EventKind::Quota).reason("refresh-stale-quotas"));
            }
        }
        Ok(())
    }

    fn apply_account_command(
        &self,
        account: &str,
        command: AccountCommand,
    ) -> Result<(), ErrorCode> {
        let entry = self.shared.account(account).ok_or(ErrorCode::NotFound)?;
        match command {
            AccountCommand::RefreshQuota => {
                self.enqueue(RuntimeCommand::RefreshQuota(account.to_string()))?;
                self.shared.events.emit(
                    EventRecord::new(EventKind::Quota)
                        .account(account)
                        .reason("refresh-quota"),
                );
            }
            AccountCommand::RefreshQuotaIfStale(stale_secs) => {
                self.enqueue(RuntimeCommand::RefreshStaleQuotas {
                    account: Some(account.to_string()),
                    stale_secs,
                })?;
                self.shared.events.emit(
                    EventRecord::new(EventKind::Quota)
                        .account(account)
                        .reason("refresh-quota-if-stale"),
                );
            }
            AccountCommand::ClearCooldown => {
                self.shared.cooldowns.clear_explicitly(account);
                self.shared.events.emit(
                    EventRecord::new(EventKind::Control)
                        .account(account)
                        .reason("clear-cooldown"),
                );
            }
            AccountCommand::Disable => {
                entry.set_enabled(false);
                self.shared.events.emit(
                    EventRecord::new(EventKind::Control)
                        .account(account)
                        .reason("disable"),
                );
            }
            AccountCommand::Enable => {
                entry.set_enabled(true);
                self.shared.events.emit(
                    EventRecord::new(EventKind::Control)
                        .account(account)
                        .reason("enable"),
                );
            }
        }
        Ok(())
    }

    fn apply_pool_command(&self, pool: &str, command: PoolCommand) -> Result<(), ErrorCode> {
        let entry = self.shared.pool(pool).ok_or(ErrorCode::NotFound)?;
        match command {
            PoolCommand::ClearAffinity => {
                self.shared.affinity.clear(pool);
                self.shared.events.emit(
                    EventRecord::new(EventKind::Control)
                        .pool(pool)
                        .reason("clear-affinity"),
                );
            }
            PoolCommand::Pin(account) => {
                if self.shared.account(&account).is_none() {
                    return Err(ErrorCode::NotFound);
                }
                self.shared.affinity.pin(pool, &account);
                self.shared.events.emit(
                    EventRecord::new(EventKind::Control)
                        .pool(pool)
                        .account(account)
                        .reason("pin"),
                );
            }
            PoolCommand::Unpin => {
                self.shared.affinity.unpin(pool);
                self.shared.events.emit(
                    EventRecord::new(EventKind::Control)
                        .pool(pool)
                        .reason("unpin"),
                );
            }
        }
        let _ = entry;
        Ok(())
    }
}
