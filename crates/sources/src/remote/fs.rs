use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io::{self, Read};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use fuser::{
    Config, Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags, Generation, INodeNo,
    LockOwner, MountOption, OpenFlags, ReplyAttr, ReplyData, ReplyDirectory, ReplyEntry, ReplyOpen,
    Request, Session,
};

use super::{Item, Meta, Remote};

const TTL: Duration = Duration::from_secs(30);
const SKIP_LIMIT: u64 = 2 * 1024 * 1024;
const KEEP: usize = 2 * 1024 * 1024;
const THREADS: usize = 4;

struct Node {
    path: String,
    meta: Meta,
    lookups: u64,
}

#[derive(Default)]
struct Tree {
    nodes: HashMap<u64, Node>,
    next_inode: u64,
    by_path: HashMap<String, u64>,
    listed: HashMap<u64, (Instant, Vec<u64>)>,
}

impl Tree {
    fn new() -> Tree {
        let mut tree = Tree::default();
        tree.nodes.insert(
            1,
            Node {
                path: String::new(),
                meta: Meta::DIR,
                lookups: 1,
            },
        );
        tree.by_path.insert(String::new(), 1);
        tree.next_inode = 2;
        tree
    }

    fn node(&self, ino: u64) -> Option<&Node> {
        self.nodes.get(&ino)
    }

    fn put(&mut self, path: String, meta: Meta) -> u64 {
        if let Some(&ino) = self.by_path.get(&path) {
            if let Some(node) = self.nodes.get_mut(&ino) {
                node.meta = meta;
            }
            return ino;
        }
        let ino = self.next_inode;
        self.next_inode += 1;
        self.nodes.insert(
            ino,
            Node {
                path: path.clone(),
                meta,
                lookups: 0,
            },
        );
        self.by_path.insert(path, ino);
        ino
    }

    fn prune(&mut self) {
        self.listed.retain(|_, (at, _)| at.elapsed() < TTL);
        let children: HashSet<_> = self
            .listed
            .values()
            .flat_map(|(_, kids)| kids.iter().copied())
            .collect();
        self.nodes.retain(|ino, node| {
            let keep = node.lookups > 0 || self.listed.contains_key(ino) || children.contains(ino);
            if !keep {
                self.by_path.remove(&node.path);
            }
            keep
        });
    }
}

pub struct Window {
    start: u64,
    data: Vec<u8>,
}

impl Window {
    fn new() -> Window {
        Window {
            start: 0,
            data: Vec::new(),
        }
    }

    fn end(&self) -> u64 {
        self.start + self.data.len() as u64
    }

    fn push(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
        if self.data.len() > KEEP * 2 {
            let cut = self.data.len() - KEEP;
            self.data.drain(..cut);
            self.start += cut as u64;
        }
    }

    fn reset(&mut self, at: u64) {
        self.start = at;
        self.data.clear();
    }

    fn slice(&self, offset: u64, size: usize) -> Option<&[u8]> {
        if offset < self.start || offset > self.end() {
            return None;
        }
        let from = (offset - self.start) as usize;
        let to = (from + size).min(self.data.len());
        (to > from || offset == self.end()).then(|| &self.data[from..to])
    }
}

pub struct Handle {
    path: String,
    size: u64,
    stream: Option<Box<dyn Read + Send>>,
    window: Window,
}

pub fn serve_read(
    remote: &dyn Remote,
    handle: &mut Handle,
    offset: u64,
    size: usize,
) -> io::Result<Vec<u8>> {
    if offset >= handle.size {
        return Ok(Vec::new());
    }
    let size = size.min((handle.size - offset) as usize);
    if let Some(hit) = handle.window.slice(offset, size)
        && hit.len() == size
    {
        return Ok(hit.to_vec());
    }
    let near = offset >= handle.window.start && offset <= handle.window.end() + SKIP_LIMIT;
    if handle.stream.is_none() || !near {
        handle.stream = Some(remote.open(&handle.path, offset)?);
        handle.window.reset(offset);
    }
    let mut chunk = vec![0u8; 256 * 1024];
    let mut retried = false;
    while handle.window.end() < offset + size as u64 {
        let Some(stream) = handle.stream.as_mut() else {
            break;
        };
        match stream.read(&mut chunk) {
            Ok(0) => {
                handle.stream = None;
                break;
            }
            Ok(n) => handle.window.push(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) if !retried => {
                retried = true;
                let at = handle.window.end();
                handle.stream = Some(remote.open(&handle.path, at)?);
            }
            Err(e) => {
                handle.stream = None;
                return Err(e);
            }
        }
    }
    Ok(handle
        .window
        .slice(offset, size)
        .map(<[u8]>::to_vec)
        .unwrap_or_default())
}

pub struct RemoteFs {
    remote: Arc<dyn Remote>,
    tree: Mutex<Tree>,
    handles: Mutex<HashMap<u64, Arc<Mutex<Handle>>>>,
    next: Mutex<u64>,
    uid: u32,
    gid: u32,
}

fn errno(error: &io::Error) -> Errno {
    match error.kind() {
        io::ErrorKind::NotFound => Errno::ENOENT,
        io::ErrorKind::PermissionDenied => Errno::EACCES,
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Errno::ETIMEDOUT,
        _ => Errno::EIO,
    }
}

impl RemoteFs {
    pub fn new(remote: Box<dyn Remote>) -> RemoteFs {
        RemoteFs {
            remote: Arc::from(remote),
            tree: Mutex::new(Tree::new()),
            handles: Mutex::new(HashMap::new()),
            next: Mutex::new(1),
            uid: unsafe { libc::geteuid() },
            gid: unsafe { libc::getegid() },
        }
    }

    fn attr(&self, ino: u64, meta: &Meta) -> FileAttr {
        let time = meta.modified.unwrap_or(SystemTime::UNIX_EPOCH);
        FileAttr {
            ino: INodeNo(ino),
            size: meta.size,
            blocks: meta.size.div_ceil(512),
            atime: time,
            mtime: time,
            ctime: time,
            crtime: time,
            kind: if meta.dir {
                FileType::Directory
            } else {
                FileType::RegularFile
            },
            perm: if meta.dir { 0o555 } else { 0o444 },
            nlink: if meta.dir { 2 } else { 1 },
            uid: self.uid,
            gid: self.gid,
            rdev: 0,
            blksize: 128 * 1024,
            flags: 0,
        }
    }

    fn children(&self, ino: u64) -> io::Result<Vec<u64>> {
        let path = {
            let tree = self.tree.lock().map_err(|_| io::ErrorKind::Other)?;
            if let Some((at, kids)) = tree.listed.get(&ino)
                && at.elapsed() < TTL
            {
                return Ok(kids.clone());
            }
            let node = tree.node(ino).ok_or(io::ErrorKind::NotFound)?;
            if !node.meta.dir {
                return Err(io::Error::from_raw_os_error(libc::ENOTDIR));
            }
            node.path.clone()
        };
        let items: Vec<Item> = self.remote.list(&path)?;
        let mut tree = self.tree.lock().map_err(|_| io::ErrorKind::Other)?;
        let kids: Vec<u64> = items
            .into_iter()
            .map(|item| {
                let child = if path.is_empty() {
                    item.name
                } else {
                    format!("{path}/{}", item.name)
                };
                tree.put(child, item.meta)
            })
            .collect();
        tree.listed.insert(ino, (Instant::now(), kids.clone()));
        tree.prune();
        Ok(kids)
    }

    fn lookup_child(&self, parent: u64, name: &str) -> io::Result<(u64, Meta)> {
        let kids = self.children(parent)?;
        let mut tree = self.tree.lock().map_err(|_| io::ErrorKind::Other)?;
        for ino in kids {
            if let Some(node) = tree.nodes.get_mut(&ino)
                && node.path.rsplit('/').next() == Some(name)
            {
                node.lookups = node.lookups.saturating_add(1);
                return Ok((ino, node.meta));
            }
        }
        Err(io::ErrorKind::NotFound.into())
    }
}

impl Filesystem for RemoteFs {
    fn forget(&self, _: &Request, ino: INodeNo, count: u64) {
        if ino.0 != 1
            && let Ok(mut tree) = self.tree.lock()
            && let Some(node) = tree.nodes.get_mut(&ino.0)
        {
            node.lookups = node.lookups.saturating_sub(count);
        }
    }

    fn lookup(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let Some(name) = name.to_str() else {
            return reply.error(Errno::ENOENT);
        };
        match self.lookup_child(parent.0, name) {
            Ok((ino, meta)) => reply.entry(&TTL, &self.attr(ino, &meta), Generation(0)),
            Err(e) => reply.error(errno(&e)),
        }
    }

    fn getattr(&self, _: &Request, ino: INodeNo, _: Option<FileHandle>, reply: ReplyAttr) {
        let meta = self
            .tree
            .lock()
            .ok()
            .and_then(|tree| tree.node(ino.0).map(|n| n.meta));
        match meta {
            Some(meta) => reply.attr(&TTL, &self.attr(ino.0, &meta)),
            None => reply.error(Errno::ENOENT),
        }
    }

    fn open(&self, _: &Request, ino: INodeNo, flags: OpenFlags, _: bool, reply: ReplyOpen) {
        if flags.0 & libc::O_ACCMODE != libc::O_RDONLY {
            return reply.error(Errno::EROFS);
        }
        let node = self.tree.lock().ok().and_then(|tree| {
            tree.node(ino.0)
                .filter(|n| !n.meta.dir)
                .map(|n| (n.path.clone(), n.meta.size))
        });
        let Some((path, size)) = node else {
            return reply.error(Errno::ENOENT);
        };
        let Ok(mut next) = self.next.lock() else {
            return reply.error(Errno::EIO);
        };
        let fh = *next;
        *next += 1;
        drop(next);
        let handle = Handle {
            path,
            size,
            stream: None,
            window: Window::new(),
        };
        if let Ok(mut handles) = self.handles.lock() {
            handles.insert(fh, Arc::new(Mutex::new(handle)));
        }
        reply.opened(FileHandle(fh), FopenFlags::FOPEN_KEEP_CACHE);
    }

    fn read(
        &self,
        _: &Request,
        _: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let handle = self
            .handles
            .lock()
            .ok()
            .and_then(|handles| handles.get(&fh.0).cloned());
        let Some(handle) = handle else {
            return reply.error(Errno::EBADF);
        };
        let Ok(mut handle) = handle.lock() else {
            return reply.error(Errno::EIO);
        };
        match serve_read(self.remote.as_ref(), &mut handle, offset, size as usize) {
            Ok(data) => reply.data(&data),
            Err(e) => reply.error(errno(&e)),
        }
    }

    fn release(
        &self,
        _: &Request,
        _: INodeNo,
        fh: FileHandle,
        _: OpenFlags,
        _: Option<LockOwner>,
        _: bool,
        reply: fuser::ReplyEmpty,
    ) {
        if let Ok(mut handles) = self.handles.lock() {
            handles.remove(&fh.0);
        }
        reply.ok();
    }

    fn readdir(
        &self,
        _: &Request,
        ino: INodeNo,
        _: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let kids = match self.children(ino.0) {
            Ok(kids) => kids,
            Err(e) => return reply.error(errno(&e)),
        };
        let Ok(tree) = self.tree.lock() else {
            return reply.error(Errno::EIO);
        };
        let mut entries: Vec<(u64, FileType, String)> = vec![
            (ino.0, FileType::Directory, ".".into()),
            (ino.0, FileType::Directory, "..".into()),
        ];
        entries.extend(kids.iter().filter_map(|kid| {
            let node = tree.node(*kid)?;
            let kind = if node.meta.dir {
                FileType::Directory
            } else {
                FileType::RegularFile
            };
            Some((*kid, kind, node.path.rsplit('/').next()?.to_string()))
        }));
        for (i, (kid, kind, name)) in entries.into_iter().enumerate().skip(offset as usize) {
            if reply.add(INodeNo(kid), (i + 1) as u64, kind, name) {
                break;
            }
        }
        reply.ok();
    }
}

pub fn mount(remote: Box<dyn Remote>, dir: &Path, name: &str) -> io::Result<Session<RemoteFs>> {
    let mut config = Config::default();
    config.mount_options = vec![
        MountOption::RO,
        MountOption::NoExec,
        MountOption::NoSuid,
        MountOption::NoDev,
        MountOption::NoAtime,
        MountOption::FSName(name.to_string()),
        MountOption::Subtype("mio".into()),
    ];
    config.n_threads = Some(THREADS);
    Session::new(RemoteFs::new(remote), dir, &config)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct Bytes {
        data: Vec<u8>,
        opens: AtomicUsize,
    }

    impl Remote for Bytes {
        fn list(&self, _: &str) -> io::Result<Vec<Item>> {
            Ok(Vec::new())
        }

        fn open(&self, _: &str, offset: u64) -> io::Result<Box<dyn Read + Send>> {
            self.opens.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(io::Cursor::new(
                self.data[offset as usize..].to_vec(),
            )))
        }
    }

    fn handle(size: u64) -> Handle {
        Handle {
            path: "a.mkv".into(),
            size,
            stream: None,
            window: Window::new(),
        }
    }

    #[test]
    fn pruning_keeps_live_inodes_and_current_directory_entries() {
        let mut tree = Tree::new();
        let live = tree.put("live.mkv".into(), Meta::DIR);
        tree.nodes.get_mut(&live).unwrap().lookups = 1;
        let stale = tree.put("stale.mkv".into(), Meta::DIR);
        let listed = tree.put("listed.mkv".into(), Meta::DIR);
        tree.listed.insert(1, (Instant::now(), vec![listed]));
        tree.prune();
        assert!(tree.node(live).is_some());
        assert!(tree.node(listed).is_some());
        assert!(tree.node(stale).is_none());
        assert_ne!(tree.put("stale.mkv".into(), Meta::DIR), stale);
    }

    #[test]
    fn sequential_and_shuffled_reads_reuse_one_stream() {
        let data: Vec<u8> = (0..4 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
        let remote = Bytes {
            data: data.clone(),
            opens: AtomicUsize::new(0),
        };
        let mut h = handle(data.len() as u64);
        let k = 128 * 1024;
        for offset in [0, k, 3 * k, 2 * k, 4 * k] {
            let got = serve_read(&remote, &mut h, offset as u64, k).unwrap();
            assert_eq!(got, data[offset..offset + k]);
        }
        assert_eq!(remote.opens.load(Ordering::SeqCst), 1);
        let far = 3 * 1024 * 1024 + 7;
        let got = serve_read(&remote, &mut h, far as u64, 100).unwrap();
        assert_eq!(got, data[far..far + 100]);
        assert_eq!(remote.opens.load(Ordering::SeqCst), 2);
        let tail = serve_read(&remote, &mut h, data.len() as u64 - 10, 4096).unwrap();
        assert_eq!(tail.len(), 10);
        assert!(
            serve_read(&remote, &mut h, data.len() as u64, 10)
                .unwrap()
                .is_empty()
        );
    }
}
