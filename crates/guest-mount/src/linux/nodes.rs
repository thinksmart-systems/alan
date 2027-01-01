//! Only LOOKUP and OPEN hold node references. A READDIR record carries
//! the same inode number, but creates neither a node nor a lookup credit.
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use alan_ap::Fid;
use fuser::{Errno, FileHandle, INodeNo};

const MAX_NODES: usize = 65_536;
const MAX_HANDLES: usize = 4_096;

pub(super) type Path = Arc<[String]>;

struct Node {
    path: Path,
    lookups: u64,
    opens: usize,
}

pub(super) struct Nodes {
    live: HashMap<INodeNo, Node>,
    handles: HashMap<FileHandle, INodeNo>,
}

pub(super) fn inode(path: &[String], qid_path: u64) -> INodeNo {
    // A qid is local to its aP service. Include the mount path so two
    // services returning the same qid do not share a FUSE inode.
    let mut hash = DefaultHasher::new();
    (path, qid_path).hash(&mut hash);
    INodeNo(hash.finish().max(2))
}

impl Nodes {
    pub(super) fn new(root: Path) -> Self {
        let root = Node {
            path: root,
            lookups: 1,
            opens: 0,
        };
        Self {
            live: HashMap::from([(INodeNo::ROOT, root)]),
            handles: HashMap::new(),
        }
    }

    pub(super) fn path(&self, ino: INodeNo) -> Result<Path, Errno> {
        self.live
            .get(&ino)
            .map(|n| n.path.clone())
            .ok_or(Errno::ESTALE)
    }

    pub(super) fn lookup(&mut self, ino: INodeNo, path: Path) -> Result<(), Errno> {
        if let Some(node) = self.live.get_mut(&ino) {
            if node.path != path {
                return Err(Errno::EIO);
            }
            node.lookups = node.lookups.checked_add(1).ok_or(Errno::EOVERFLOW)?;
        } else {
            if self.live.len() >= MAX_NODES {
                return Err(Errno::ENOSPC);
            }
            self.live.insert(
                ino,
                Node {
                    path,
                    lookups: 1,
                    opens: 0,
                },
            );
        }
        Ok(())
    }

    pub(super) fn forget(&mut self, ino: INodeNo, count: u64) {
        if ino != INodeNo::ROOT
            && let Some(node) = self.live.get_mut(&ino)
        {
            node.lookups = node.lookups.saturating_sub(count);
            if node.lookups == 0 && node.opens == 0 {
                self.live.remove(&ino);
            }
        }
    }

    pub(super) fn open(&mut self, ino: INodeNo, fid: Fid) -> Result<FileHandle, Errno> {
        if self.handles.len() >= MAX_HANDLES {
            return Err(Errno::EMFILE);
        }
        let node = self.live.get_mut(&ino).ok_or(Errno::ESTALE)?;
        node.opens += 1;
        let fh = FileHandle(fid.as_u64());
        self.handles.insert(fh, ino);
        Ok(fh)
    }

    pub(super) fn fid(&self, ino: INodeNo, fh: FileHandle) -> Result<Fid, Errno> {
        if self.handles.get(&fh) != Some(&ino) {
            return Err(Errno::EBADF);
        }
        Ok(Fid::new(fh.0))
    }

    pub(super) fn release(&mut self, ino: INodeNo, fh: FileHandle) -> Result<Fid, Errno> {
        let fid = self.fid(ino, fh)?;
        self.handles.remove(&fh);
        self.live.get_mut(&ino).ok_or(Errno::ESTALE)?.opens -= 1;
        self.forget(ino, 0);
        Ok(fid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forget_reclaims_cold_paths_but_preserves_open_and_repeated_lookups() {
        let mut nodes = Nodes::new(Arc::from(["mnt".into()]));
        let path: Path = Arc::from(["mnt".into(), "held".into()]);
        let held = inode(&path, 3);
        nodes.lookup(held, path.clone()).unwrap();
        nodes.lookup(held, path.clone()).unwrap();
        let fh = nodes.open(held, Fid::fresh()).unwrap();
        nodes.forget(held, 1);
        nodes.forget(held, 1);
        for i in 0..MAX_NODES + 1 {
            let p: Path = Arc::from(["mnt".into(), i.to_string()]);
            let ino = inode(&p, 3);
            nodes.lookup(ino, p).unwrap();
            nodes.forget(ino, 1);
        }
        assert_eq!(nodes.live.len(), 2);
        assert_eq!(nodes.path(held).unwrap(), path);
        assert_eq!(nodes.release(INodeNo::ROOT, fh), Err(Errno::EBADF));
        assert!(nodes.release(held, fh).is_ok());
        assert_eq!(nodes.release(held, fh), Err(Errno::EBADF));
        assert_eq!(nodes.path(held), Err(Errno::ESTALE));
        assert!(nodes.handles.is_empty());
        assert_eq!(nodes.live.len(), 1);
    }
}
