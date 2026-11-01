use std::any::TypeId;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock, RwLockReadGuard};

use anyhow::{Context, bail};
use librqbit::storage::{BoxStorageFactory, StorageFactory, StorageFactoryExt, TorrentStorage};
use librqbit::{FileInfos, ManagedTorrentShared, TorrentMetadata};
use librqbit_core::lengths::Lengths;
use tokio::sync::Notify;

pub type ReadHook = Arc<dyn Fn(u32) + Send + Sync>;

pub struct RamStore {
    lengths: Lengths,
    file_infos: FileInfos,
    pieces: RwLock<Vec<Option<Box<[u8]>>>>,
    used: AtomicU64,
    peak: AtomicU64,
    allocations: AtomicU64,
    read_misses: AtomicU64,
    read_hook: RwLock<Option<ReadHook>>,
    allocated: Arc<Notify>,
}

impl RamStore {
    fn new(lengths: Lengths, file_infos: FileInfos, allocated: Arc<Notify>) -> Self {
        let n = lengths.total_pieces() as usize;
        Self {
            lengths,
            file_infos,
            pieces: RwLock::new((0..n).map(|_| None).collect()),
            used: AtomicU64::new(0),
            peak: AtomicU64::new(0),
            allocations: AtomicU64::new(0),
            read_misses: AtomicU64::new(0),
            read_hook: RwLock::new(None),
            allocated,
        }
    }

    pub fn used_bytes(&self) -> u64 {
        self.used.load(Ordering::Relaxed)
    }

    pub fn peak_bytes(&self) -> u64 {
        self.peak.load(Ordering::Relaxed)
    }

    pub fn allocations(&self) -> u64 {
        self.allocations.load(Ordering::Relaxed)
    }

    pub fn read_misses(&self) -> u64 {
        self.read_misses.load(Ordering::Relaxed)
    }

    pub fn set_read_hook(&self, hook: Option<ReadHook>) {
        *self.read_hook.write().unwrap() = hook;
    }

    pub fn stored_pieces(&self) -> Vec<u32> {
        let g = self.pieces.read().unwrap();
        g.iter()
            .enumerate()
            .filter(|(_, p)| p.is_some())
            .map(|(i, _)| i as u32)
            .collect()
    }

    pub fn held(&self) -> Held<'_> {
        Held(self.pieces.read().unwrap())
    }

    pub fn has_piece(&self, piece: u32) -> bool {
        self.pieces
            .read()
            .unwrap()
            .get(piece as usize)
            .is_some_and(Option::is_some)
    }

    pub fn cached_run(&self, abs: u64, max: u64) -> u64 {
        let total = self.lengths.total_length();
        let end = abs.saturating_add(max).min(total);
        if abs >= end {
            return 0;
        }
        let dpl = u64::from(self.lengths.default_piece_length());
        let pieces = self.pieces.read().unwrap();
        let mut at = abs;
        while at < end {
            let piece = (at / dpl) as usize;
            if !pieces.get(piece).is_some_and(Option::is_some) {
                break;
            }
            at = ((piece as u64 + 1) * dpl).min(end);
        }
        at - abs
    }

    pub fn copy_cached(&self, abs: u64, buf: &mut [u8]) -> bool {
        let Ok(segments) = self.segments(abs, buf.len()) else {
            return false;
        };
        let pieces = self.pieces.read().unwrap();
        let mut done = 0;
        for (piece, in_piece, n) in segments {
            let Some(Some(data)) = pieces.get(piece as usize) else {
                return false;
            };
            buf[done..done + n].copy_from_slice(&data[in_piece..in_piece + n]);
            done += n;
        }
        true
    }

    pub fn drop_piece(&self, piece: u32) -> u64 {
        let freed = self
            .pieces
            .write()
            .unwrap()
            .get_mut(piece as usize)
            .and_then(Option::take)
            .map_or(0, |b| b.len() as u64);
        self.used.fetch_sub(freed, Ordering::Relaxed);
        freed
    }

    fn abs(&self, file_id: usize, offset: u64) -> anyhow::Result<u64> {
        let fi = self.file_infos.get(file_id).context("no such file")?;
        Ok(fi.offset_in_torrent + offset)
    }

    fn segments(&self, mut abs: u64, mut len: usize) -> anyhow::Result<Vec<(u32, usize, usize)>> {
        let dpl = u64::from(self.lengths.default_piece_length());
        let mut out = Vec::new();
        while len > 0 {
            let piece = u32::try_from(abs / dpl)?;
            let valid = self
                .lengths
                .validate_piece_index(piece)
                .context("offset past the end")?;
            let in_piece = (abs % dpl) as usize;
            let n = (self.lengths.piece_length(valid) as usize - in_piece).min(len);
            out.push((piece, in_piece, n));
            abs += n as u64;
            len -= n;
        }
        Ok(out)
    }
}

pub struct Held<'a>(RwLockReadGuard<'a, Vec<Option<Box<[u8]>>>>);

impl Held<'_> {
    pub fn has(&self, piece: u32) -> bool {
        self.0.get(piece as usize).is_some_and(Option::is_some)
    }
}

pub struct RamStorage(Arc<RamStore>);

impl std::ops::Deref for RamStorage {
    type Target = RamStore;
    fn deref(&self) -> &RamStore {
        &self.0
    }
}

impl TorrentStorage for RamStorage {
    fn init(&mut self, _: &ManagedTorrentShared, _: &TorrentMetadata) -> anyhow::Result<()> {
        Ok(())
    }

    fn pread_exact(&self, file_id: usize, offset: u64, buf: &mut [u8]) -> anyhow::Result<()> {
        let segments = self.segments(self.abs(file_id, offset)?, buf.len())?;
        let hook = self.read_hook.read().unwrap().clone();
        if let Some(hook) = hook {
            for (piece, _, _) in &segments {
                hook(*piece);
            }
        }
        let pieces = self.pieces.read().unwrap();
        let mut done = 0;
        for (piece, in_piece, n) in segments {
            let Some(Some(data)) = pieces.get(piece as usize) else {
                self.read_misses.fetch_add(1, Ordering::Relaxed);
                bail!("piece {piece} is not in RAM");
            };
            buf[done..done + n].copy_from_slice(&data[in_piece..in_piece + n]);
            done += n;
        }
        Ok(())
    }

    fn pwrite_all(&self, file_id: usize, offset: u64, buf: &[u8]) -> anyhow::Result<()> {
        let segments = self.segments(self.abs(file_id, offset)?, buf.len())?;
        let mut pieces = self.pieces.write().unwrap();
        let mut done = 0;
        let mut allocated = false;
        for (piece, in_piece, n) in segments {
            let valid = self
                .lengths
                .validate_piece_index(piece)
                .context("bad piece")?;
            let data = pieces[piece as usize].get_or_insert_with(|| {
                let len = self.lengths.piece_length(valid) as usize;
                let now = self.used.fetch_add(len as u64, Ordering::Relaxed) + len as u64;
                self.peak.fetch_max(now, Ordering::Relaxed);
                self.allocations.fetch_add(1, Ordering::Relaxed);
                allocated = true;
                vec![0u8; len].into_boxed_slice()
            });
            data[in_piece..in_piece + n].copy_from_slice(&buf[done..done + n]);
            done += n;
        }
        drop(pieces);
        if allocated {
            self.allocated.notify_one();
        }
        Ok(())
    }

    fn remove_file(&self, _: usize, _: &Path) -> anyhow::Result<()> {
        Ok(())
    }

    fn remove_directory_if_empty(&self, _: &Path) -> anyhow::Result<()> {
        Ok(())
    }

    fn ensure_file_length(&self, _: usize, _: u64) -> anyhow::Result<()> {
        Ok(())
    }

    fn take(&self) -> anyhow::Result<Box<dyn TorrentStorage>> {
        Ok(Box::new(RamStorage(self.0.clone())))
    }
}

#[derive(Clone, Default)]
pub struct RamStorageFactory {
    store: Arc<OnceLock<Arc<RamStore>>>,
    allocated: Arc<Notify>,
}

impl RamStorageFactory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn store(&self) -> Option<Arc<RamStore>> {
        self.store.get().cloned()
    }

    pub fn allocated(&self) -> Arc<Notify> {
        self.allocated.clone()
    }

    pub fn boxed_factory(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}

impl StorageFactory for RamStorageFactory {
    type Storage = RamStorage;

    fn create(
        &self,
        _: &ManagedTorrentShared,
        metadata: &TorrentMetadata,
    ) -> anyhow::Result<RamStorage> {
        let store = Arc::new(RamStore::new(
            *metadata.lengths(),
            metadata.file_infos.clone(),
            self.allocated.clone(),
        ));
        Ok(RamStorage(self.store.get_or_init(|| store).clone()))
    }

    fn is_type_id(&self, type_id: TypeId) -> bool {
        TypeId::of::<Self>() == type_id
    }

    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}
