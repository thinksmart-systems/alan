//! One stable listing per opened union directory. Retain the source handles
//! to recheck live access without enumerating every directory for each page.
use super::{ErrorCode, Fid, FileKind, MountFs, Offset, OpenMode, Request, Resolved, Response};
use std::collections::HashSet;

const MAX_LISTING_BYTES: usize = 1 << 20;

struct Contributor {
    resolved: Resolved,
    fid: Fid,
    release: Option<Request>,
}

impl Drop for Contributor {
    fn drop(&mut self) {
        if let Some(release) = self.release.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let resolved = self.resolved.clone();
            runtime.spawn(async move {
                let _ = resolved.call(release).await;
            });
        }
    }
}

impl Contributor {
    async fn read(&mut self) -> Result<String, ErrorCode> {
        let fid = self.fid;
        let walk = Request::Walk {
            fid: Fid::ROOT,
            newfid: fid,
            names: self.resolved.rel.clone(),
        };
        match self.resolved.call(walk).await {
            Ok(Response::Walk { qid }) if qid.kind == FileKind::Dir => {}
            Ok(Response::Walk { .. }) => return Err(ErrorCode::NotDirectory),
            Err(ErrorCode::NotFound) => {
                self.release = None;
                return Err(ErrorCode::NotFound);
            }
            Err(error) => return Err(error),
            _ => return Err(ErrorCode::Io),
        }
        let open = Request::Open {
            fid,
            mode: OpenMode::Read,
        };
        if !matches!(self.resolved.call(open).await?, Response::Open { .. }) {
            return Err(ErrorCode::Io);
        }
        let mut bytes = Vec::new();
        loop {
            let remaining = MAX_LISTING_BYTES - bytes.len();
            let count = (remaining + 1).min(alan_ap::READ_CHUNK_BYTES as usize) as u32;
            let read = Request::Read {
                fid,
                offset: bytes.len() as u64,
                count,
            };
            let Response::Read { data } = self.resolved.call(read).await? else {
                return Err(ErrorCode::Io);
            };
            if data.is_empty() {
                break;
            }
            if data.len() > remaining || data.len() > count as usize {
                return Err(ErrorCode::BadRequest);
            }
            bytes.extend(data);
        }
        String::from_utf8(bytes).map_err(|_| ErrorCode::Io)
    }
}

pub(super) struct Listing {
    generation: u32,
    bytes: alan_ap::FidBuffer,
    sources: Vec<Contributor>,
}

impl Listing {
    pub(super) async fn page(
        &self,
        fs: &MountFs,
        offset: Offset,
        count: u32,
    ) -> Result<Vec<u8>, ErrorCode> {
        for source in &self.sources {
            let stat = Request::Stat { fid: source.fid };
            if !matches!(source.resolved.call(stat).await?, Response::Stat { .. }) {
                return Err(ErrorCode::Io);
            }
        }
        if fs.ns.generation() != self.generation {
            return Err(ErrorCode::NoAccess);
        }
        Ok(self.bytes.read(offset, count))
    }
}

impl MountFs {
    pub(super) async fn merge_listing(&self, path: &[String]) -> Result<Listing, ErrorCode> {
        let generation = self.ns.generation();
        let mut seen = HashSet::new();
        let mut bytes = Vec::new();
        let mut sources = Vec::new();
        let mut push = |name: &str| -> Result<(), ErrorCode> {
            if !name.is_empty() && seen.insert(name.to_owned()) {
                let len = bytes.len() + usize::from(!bytes.is_empty()) + name.len();
                if len > MAX_LISTING_BYTES {
                    return Err(ErrorCode::BadRequest);
                }
                if !bytes.is_empty() {
                    bytes.push(b'\n');
                }
                bytes.extend_from_slice(name.as_bytes());
            }
            Ok(())
        };
        for resolved in self.resolve_candidates(path) {
            let fid = Fid::fresh();
            let mut source = Contributor {
                resolved,
                fid,
                release: Some(Request::Discard { fid }),
            };
            match source.read().await {
                Ok(text) => {
                    for name in text.lines() {
                        push(name)?;
                    }
                    // The private read-only scan completed. Keep the binding
                    // for authorization checks and close with legacy Clunk.
                    source.release = Some(Request::Clunk { fid });
                    sources.push(source);
                }
                Err(ErrorCode::NotFound) => continue,
                Err(err) => return Err(err),
            }
        }
        for child in self.synthetic_children(path) {
            push(&child)?;
        }
        Ok(Listing {
            generation,
            bytes: alan_ap::FidBuffer::new(bytes)?,
            sources,
        })
    }
}
