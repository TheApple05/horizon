//! Anvil region reading, export to a new region, and in-place chunk writes
//! as vanilla's `RegionFile` makes them (a file opened with `open_writable`).
//! Exports never overwrite a file: use a separate directory for offline
//! edits and copied .mcc data.
//! RegionFile operations coordinate through the region file itself. Readers
//! can return WouldBlock during publication. Every update reserves a
//! r.X.Z.mca.horizon-pending name. For an external record that file holds
//! the staged body. A failed header restore leaves the reservation in place
//! so a new reader cannot combine old and new data.
//! Inspect interrupted saves offline before removing any pending file.
//! This does not protect against programs ignoring advisory locks or
//! establish durability across a crash.
use crate::{
    compression::{Compression, invalid},
    nbt::{self, Limits, NamedTag},
};
use horizon_core::position::ChunkPos;
use parking_lot::{Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Weak,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

const SECTOR: usize = 4096;
const HEADER: usize = SECTOR * 2;
const MAX_COMPRESSED: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkRecord {
    pub compression: Compression,
    pub compressed: Vec<u8>,
    pub timestamp: u32,
}

/// A conditional update checks the slot again under its publication lock.
/// A missing record and an unconditional update have different meanings.
struct Observation<'a> {
    chunk: ChunkPos,
    record: Option<&'a ChunkRecord>,
}

impl ChunkRecord {
    pub fn from_nbt(
        root: &NamedTag,
        compression: Compression,
        timestamp: u32,
        limits: Limits,
    ) -> io::Result<Self> {
        let bytes = nbt::write_named(root, limits).map_err(|e| invalid(e.to_string()))?;
        Ok(Self {
            compression,
            compressed: compression.encode(&bytes)?,
            timestamp,
        })
    }
    /// `RegionFileStorage.read`: the root read straight off the decompressing
    /// stream, so bytes after it, and a damaged stream past it, are never read.
    pub fn nbt(&self, limits: Limits) -> io::Result<NamedTag> {
        self.nbt_into(limits, &mut Vec::new(), None)
            .map(|(root, _)| root)
    }

    /// As [`Self::nbt`], reusing the caller's decompression buffer. If
    /// requested, return the byte range of the named root child, including
    /// its type, name and payload. It describes the original on-disk data,
    /// before any version upgrade or mutation.
    pub fn nbt_into(
        &self,
        limits: Limits,
        bytes: &mut Vec<u8>,
        field: Option<&str>,
    ) -> io::Result<(NamedTag, Option<Range<usize>>)> {
        bytes.clear();
        let decoded = self
            .compression
            .decode_into(&self.compressed, limits.max_bytes, bytes);
        match nbt::read_named_with_field(bytes, limits, field) {
            Ok((root, _, range)) => Ok((root, range)),
            Err(e) => Err(decoded.err().unwrap_or_else(|| invalid(e.to_string()))),
        }
    }
}

pub struct RegionFile {
    file: Arc<File>,
    gate: Arc<RegionGate>,
    path: PathBuf,
    position: ChunkPos,
    offsets: [u32; 1024],
    timestamps: [u32; 1024],
    /// The sectors in use (`RegionBitmap`): the header's two and every
    /// chunk's. Empty until the first mutation.
    used: Vec<bool>,
    /// Multiple retained locations claimed at least one common sector on open.
    overlapping: bool,
    access: Access,
}

enum Access {
    ReadOnly,
    Writable,
    FailedRollback,
}

pub fn position_from_path(path: &Path) -> io::Result<ChunkPos> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("invalid region filename"))?;
    let parts: Vec<_> = name.split('.').collect();
    if parts.len() != 4 || parts[0] != "r" || parts[3] != "mca" {
        return Err(invalid("expected r.<x>.<z>.mca"));
    }
    if parts[1..3]
        .iter()
        .any(|s| s.starts_with('+') || s.starts_with("-0") || (s.starts_with('0') && s.len() > 1))
    {
        return Err(invalid("noncanonical region coordinate"));
    }
    let x: i32 = parts[1]
        .parse()
        .map_err(|_| invalid("invalid region x coordinate"))?;
    let z: i32 = parts[2]
        .parse()
        .map_err(|_| invalid("invalid region z coordinate"))?;
    // Regions outside this range cannot be addressed with signed chunk coordinates.
    if !(-67_108_864..=67_108_863).contains(&x) || !(-67_108_864..=67_108_863).contains(&z) {
        return Err(invalid("region coordinate outside chunk coordinate range"));
    }
    Ok(ChunkPos::new(x, z))
}

fn slot(region: ChunkPos, chunk: ChunkPos) -> io::Result<usize> {
    if chunk.region() != region {
        return Err(invalid("chunk does not belong to this region"));
    }
    let (x, z) = chunk.region_local();
    Ok(usize::from(x) + usize::from(z) * 32)
}
fn position(region: ChunkPos, index: usize) -> ChunkPos {
    ChunkPos::new(
        region.x * 32 + (index % 32) as i32,
        region.z * 32 + (index / 32) as i32,
    )
}
fn external_path(directory: &Path, chunk: ChunkPos) -> PathBuf {
    directory.join(format!("c.{}.{}.mcc", chunk.x, chunk.z))
}

fn read_at(file: &File, at: u64, bytes: &mut [u8]) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::FileExt::read_exact_at(file, bytes, at)
    }
    #[cfg(not(unix))]
    {
        let mut file = file;
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(bytes)
    }
}

// Every update reserves this name before changing the file. A failed
// header restoration must not depend on creating a marker after the error.
fn pending_path(path: &Path) -> PathBuf {
    path.with_extension("mca.horizon-pending")
}

fn reject_pending(path: &Path) -> io::Result<()> {
    let marker = pending_path(path);
    check_pending(cfg!(windows), || fs::symlink_metadata(&marker).map(|_| ()))
}

fn check_pending(windows: bool, mut lookup: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let busy = || {
        io::Error::new(
            io::ErrorKind::WouldBlock,
            "pending write or unresolved region recovery",
        )
    };
    match lookup() {
        Ok(()) => Err(busy()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        // On Windows a name pending deletion can briefly return
        // ERROR_ACCESS_DENIED. A successful second lookup identifies the
        // race but never authorizes this read, even if the name is gone.
        Err(e) if windows && e.raw_os_error() == Some(5) => match lookup() {
            Ok(()) => Err(busy()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err(busy()),
            Err(e) => Err(e),
        },
        Err(e) => Err(e),
    }
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

// A stream of readers can continuously reacquire a shared file lock.
// Queue by open file identity within this process, even for directory
// aliases. The file lock itself coordinates with other processes.
struct RegionGate {
    key: RegionFileId,
    access: RwLock<()>,
}
type GateMap = HashMap<RegionFileId, Weak<RegionGate>>;
static OPEN: LazyLock<Mutex<GateMap>> = LazyLock::new(Default::default);

/// Identity of an open region or derived terrain file. Keep the handle
/// alive while using the identity. Its lock follows the file, not its name.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub struct RegionFileId {
    key: (u64, u64),
}

impl RegionFileId {
    pub fn of(file: &File) -> io::Result<Self> {
        #[cfg(unix)]
        let key = {
            use std::os::unix::fs::MetadataExt;
            let info = file.metadata()?;
            (info.dev(), info.ino())
        };
        #[cfg(windows)]
        let key = {
            let info = winapi_util::file::information(file)?;
            (info.volume_serial_number(), info.file_index())
        };
        Ok(Self { key })
    }

    /// Require a unique regular file at this name. A displaced handle
    /// cannot authorize reuse or mutation of a cached index.
    pub fn check_owner(&self, path: &Path) -> io::Result<()> {
        // A name lost after open is a displaced handle. It cannot establish
        // a cacheable miss or allow the old file to accept another update.
        let displaced = |error: io::Error| {
            if error.kind() == io::ErrorKind::NotFound {
                invalid("region disappeared after open")
            } else {
                error
            }
        };
        #[cfg(unix)]
        let (key, unique) = {
            use std::os::unix::fs::MetadataExt;
            let info = fs::symlink_metadata(path).map_err(displaced)?;
            (
                (info.dev(), info.ino()),
                info.is_file() && info.nlink() == 1,
            )
        };
        #[cfg(windows)]
        let (key, unique) = {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            const FILE_ATTRIBUTE_REPARSE_POINT: u64 = 0x400;
            let owner = OpenOptions::new()
                .access_mode(0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)
                .map_err(displaced)?;
            let info = winapi_util::file::information(&owner)?;
            (
                (info.volume_serial_number(), info.file_index()),
                info.number_of_links() == 1
                    && info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            )
        };
        if key != self.key || !unique {
            return Err(invalid("region name changed or linked to another file"));
        }
        Ok(())
    }
}

impl RegionGate {
    // The marker and .mcc bodies belong to the name under this lock.
    fn check_owner(&self, path: &Path) -> io::Result<()> {
        self.key.check_owner(path)
    }

    fn for_file(file: &File) -> io::Result<Arc<Self>> {
        let key = RegionFileId::of(file)?;
        let mut open = OPEN.lock();
        if let Some(current) = open.get(&key).and_then(Weak::upgrade) {
            return Ok(current);
        }
        let gate = Arc::new(Self {
            key,
            access: RwLock::new(()),
        });
        open.insert(key, Arc::downgrade(&gate));
        Ok(gate)
    }
}
impl Drop for RegionGate {
    fn drop(&mut self) {
        // A new open may have replaced this weak entry before drop ran.
        let mut open = OPEN.lock();
        if open
            .get(&self.key)
            .is_some_and(|gate| std::ptr::eq(gate.as_ptr(), self))
        {
            open.remove(&self.key);
        }
    }
}

// Tuple fields drop in order. Unlock the file before admitting a waiter.
// No guard survives into NBT decoding or external staging.
struct RegionLock<'a>(&'a File);
impl<'a> RegionLock<'a> {
    fn read(file: &'a File, gate: &'a RegionGate) -> io::Result<(Self, RwLockReadGuard<'a, ()>)> {
        let queued = gate
            .access
            .try_read_for(Duration::from_millis(1))
            .ok_or(io::ErrorKind::WouldBlock)?;
        fs4::FileExt::try_lock_shared(file)?;
        Ok((Self(file), queued))
    }

    fn write(file: &'a File, gate: &'a RegionGate) -> io::Result<(Self, RwLockWriteGuard<'a, ()>)> {
        let deadline = Instant::now() + Duration::from_millis(250);
        let queued = gate
            .access
            .try_write_until(deadline)
            .ok_or(io::ErrorKind::WouldBlock)?;
        // Another process can briefly hold a shared lock. A stopped
        // process must not leave a saving thread asleep indefinitely.
        loop {
            match fs4::FileExt::try_lock(file) {
                Ok(()) => return Ok((Self(file), queued)),
                Err(fs4::TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_micros(100));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
}
impl Drop for RegionLock<'_> {
    fn drop(&mut self) {
        let _ = fs4::FileExt::unlock(self.0);
    }
}

impl RegionFile {
    pub fn position(&self) -> ChunkPos {
        self.position
    }
    /// A missing region can still have a pending publication, or be a
    /// dangling link. Only a genuine absence permits procedural generation.
    pub fn is_missing(path: impl AsRef<Path>) -> io::Result<bool> {
        let path = path.as_ref();
        position_from_path(path)?;
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => Ok(false),
            Ok(_) => Err(invalid("region must be a regular file")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                reject_pending(path)?;
                Ok(true)
            }
            Err(e) => Err(e),
        }
    }

    // Check the companions only on a failed open. If the header reappeared
    // between the two observations, a new operation must read it.
    fn checked_open(path: &Path, file: io::Result<File>) -> io::Result<File> {
        match file {
            Err(e) if e.kind() == io::ErrorKind::NotFound && !Self::is_missing(path)? => {
                Err(io::ErrorKind::WouldBlock.into())
            }
            other => other,
        }
    }

    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let file = Self::checked_open(path, File::open(path))?;
        Self::from_file(path, file, Access::ReadOnly)
    }

    /// Open for reading and in-place writes (`write`, `clear`), creating an
    /// empty region with `create`.
    pub fn open_writable(path: impl AsRef<Path>, create: bool) -> io::Result<Self> {
        let path = path.as_ref();
        if create {
            Self::is_missing(path)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(create)
            .truncate(false)
            .open(path);
        Self::from_file(path, Self::checked_open(path, file)?, Access::Writable)
    }

    /// Occupied local slots, with the same location validation as `chunks`.
    /// Far terrain needs neither the second (timestamp) sector nor a writer's
    /// allocation map. No chunk payloads or external records are opened.
    pub fn chunk_mask(path: impl AsRef<Path>) -> io::Result<[u64; 16]> {
        let path = path.as_ref();
        let file = Self::checked_open(path, File::open(path))?;
        position_from_path(path)?;
        let gate = RegionGate::for_file(&file)?;
        let _lock = RegionLock::read(&file, &gate)?;
        reject_pending(path)?;
        gate.check_owner(path)?;
        let (header, len) = Self::read_header::<SECTOR>(&file)?;
        let mut bits = [0u64; 16];
        for (i, word) in header.chunks_exact(4).enumerate() {
            if Self::location(word, len) != 0 {
                bits[i / 64] |= 1 << (i % 64);
            }
        }
        Ok(bits)
    }

    fn read_header<const N: usize>(mut file: &File) -> io::Result<([u8; N], u64)> {
        let len = file.metadata()?.len();
        // Short headers read as far as possible. The rest stays zero.
        let mut header = [0; N];
        let mut read = 0;
        while read < N {
            match file.read(&mut header[read..])? {
                0 => break,
                n => read += n,
            }
        }
        Ok((header, len))
    }

    fn location(word: &[u8], len: u64) -> u32 {
        let offset = u32::from_be_bytes(word.try_into().unwrap());
        // Vanilla drops entries overlapping the header, with no sectors,
        // or starting past EOF. Starting exactly at EOF is allowed here.
        let start = offset >> 8;
        let count = offset & 255;
        if start < 2 || count == 0 || u64::from(start) * SECTOR as u64 > len {
            0
        } else {
            offset
        }
    }

    fn from_file(path: &Path, file: File, access: Access) -> io::Result<Self> {
        let position = position_from_path(path)?;
        let gate = RegionGate::for_file(&file)?;
        let (header, len) = {
            let _lock = RegionLock::read(&file, &gate)?;
            reject_pending(path)?;
            gate.check_owner(path)?;
            Self::read_header::<HEADER>(&file)?
        };
        let mut offsets = [0; 1024];
        let mut timestamps = [0; 1024];
        for i in 0..1024 {
            offsets[i] = Self::location(&header[i * 4..i * 4 + 4], len);
            timestamps[i] = u32::from_be_bytes(
                header[SECTOR + i * 4..SECTOR + i * 4 + 4]
                    .try_into()
                    .unwrap(),
            );
        }
        Ok(Self {
            file: Arc::new(file),
            gate,
            path: path.to_owned(),
            position,
            offsets,
            timestamps,
            used: Vec::new(),
            overlapping: false,
            access,
        })
    }

    // A sparse file can have millions of sectors but only one chunk.
    // Materialize the same bitmap in the same order before any mutation.
    fn prepare_bitmap(&mut self) {
        if self.used.is_empty() {
            self.force(0, 2);
            for &offset in &self.offsets {
                if offset == 0 {
                    continue;
                }
                let start = (offset >> 8) as usize;
                let end = start + (offset & 255) as usize;
                if start == self.used.len() {
                    self.used.resize(end, true);
                    continue;
                }
                if end > self.used.len() {
                    self.used.resize(end, false);
                }
                let sectors = &mut self.used[start..end];
                self.overlapping |= sectors.contains(&true);
                sectors.fill(true);
            }
        }
    }

    /// `RegionBitmap.force`.
    fn force(&mut self, start: usize, count: usize) {
        if self.used.len() < start + count {
            self.used.resize(start + count, false);
        }
        self.used[start..start + count].fill(true);
    }
    /// `RegionBitmap.free`.
    fn free(&mut self, start: usize, count: usize) {
        let end = (start + count).min(self.used.len());
        if start < end {
            self.used[start..end].fill(false);
            // Vanilla accepts overlapping locations. The writer has removed
            // or replaced the old location, so keep every part of this run
            // still claimed by another slot. New allocations never overlap.
            if self.overlapping {
                for &offset in &self.offsets {
                    let other = (offset >> 8) as usize;
                    let lo = start.max(other);
                    let hi = end.min(other + (offset & 255) as usize);
                    if lo < hi {
                        self.used[lo..hi].fill(true);
                    }
                }
            }
        }
    }
    /// `RegionBitmap.allocate`: the first run of free sectors long enough
    /// (the end of the file is free).
    fn allocate(&mut self, count: usize) -> usize {
        let mut current = 0;
        loop {
            let start = (current..self.used.len())
                .find(|&s| !self.used[s])
                .unwrap_or(self.used.len());
            let end = (start..self.used.len()).find(|&s| self.used[s]);
            if end.is_none_or(|end| end - start >= count) {
                self.force(start, count);
                return start;
            }
            current = end.unwrap_or(start);
        }
    }

    fn require_writable(&self) -> io::Result<()> {
        if matches!(self.access, Access::Writable) {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "read-only region",
            ))
        }
    }

    /// `RegionFile.write`: the chunk goes to the first free run of sectors
    /// that holds it (an oversized one, 256 sectors or more, to its external
    /// `c.X.Z.mcc` file with a one-sector stub), the header points to it,
    /// and only then are its old sectors freed. The other chunks stay where
    /// they are. A chunk's last sector is padded with zeros.
    pub fn write(&mut self, chunk: ChunkPos, record: &ChunkRecord) -> io::Result<()> {
        self.with_inline(|region, group| region.write_one(chunk, record, group, None))
    }

    /// Publish only if the slot still holds exactly the observed record.
    /// Pass None to insert into an empty slot. A changed payload returns
    /// WouldBlock. As with write, reopen and recheck after any conflict.
    pub fn write_if_unchanged(
        &mut self,
        chunk: ChunkPos,
        observed: Option<&ChunkRecord>,
        record: &ChunkRecord,
    ) -> io::Result<()> {
        let check = Observation {
            chunk,
            record: observed,
        };
        self.with_inline(|region, group| region.write_one(chunk, record, group, Some(check)))
    }

    /// Apply entries in order, clearing a chunk at `timestamp` for `None`.
    /// Each slot still commits separately. A later error leaves earlier
    /// commits intact. Returns whether anything changed. Call `sync` to flush.
    pub fn update_batch(
        &mut self,
        records: &[(ChunkPos, Option<ChunkRecord>)],
        timestamp: u32,
    ) -> io::Result<bool> {
        let mut changed = false;
        // Bound the number of updates covered by one pending name. Release
        // it sooner if an oversized record needs to stage its own body.
        const GROUP: usize = 16;
        for part in records.chunks(GROUP) {
            self.with_inline(|region, group| {
                for (pos, record) in part {
                    if let Some(record) = record {
                        region.write_one(*pos, record, group, None)?;
                        changed = true;
                    } else {
                        changed |= region.clear_one(*pos, timestamp, group)?;
                    }
                }
                Ok(())
            })?;
        }
        Ok(changed)
    }

    // Keep both handles alive while individual commits mutate the bitmap.
    // Acquire exclusively only on the first real change. In particular a
    // group of empty clears never creates a marker or takes the write lock.
    fn with_inline<T>(
        &mut self,
        update: impl FnOnce(&mut Self, &mut Inline<'_>) -> io::Result<T>,
    ) -> io::Result<T> {
        let (file, gate) = (self.file.clone(), self.gate.clone());
        let mut group = Inline {
            file: &file,
            gate: &gate,
            active: None,
        };
        let result = update(self, &mut group)?;
        self.retire_inline(&mut group)?;
        Ok(result)
    }

    fn retire_inline(&mut self, inline: &mut Inline<'_>) -> io::Result<()> {
        if let Some((mut marker, _locked)) = inline.active.take() {
            // The last header already committed. If retiring the marker
            // fails, keep it for inspection and stop using this handle.
            marker.cleanup = false;
            if let Err(error) = fs::remove_file(&marker.path) {
                self.access = Access::FailedRollback;
                return Err(error);
            }
        }
        Ok(())
    }

    fn write_one(
        &mut self,
        chunk: ChunkPos,
        record: &ChunkRecord,
        inline: &mut Inline<'_>,
        observed: Option<Observation<'_>>,
    ) -> io::Result<()> {
        let i = slot(self.position, chunk)?;
        self.require_writable()?;
        if record.compressed.len() > MAX_COMPRESSED {
            return Err(invalid("compressed chunk limit exceeded"));
        }
        let required = (record.compressed.len() + 5).div_ceil(SECTOR);
        let external = required >= 256;
        let sectors = if external { 1 } else { required };
        self.prepare_bitmap();
        let start = self.allocate(sectors);
        if start + sectors > 0x100_0000 {
            self.free(start, sectors);
            return Err(invalid("region sector address limit exceeded"));
        }
        let directory = self.path.parent().unwrap_or(Path::new(".")).to_owned();
        let external_file = external_path(&directory, chunk);
        let mut data = Vec::with_capacity(sectors * SECTOR);
        if external {
            data.extend_from_slice(&1u32.to_be_bytes());
            data.push(record.compression as u8 | 128);
        } else {
            data.extend_from_slice(&(record.compressed.len() as u32 + 1).to_be_bytes());
            data.push(record.compression as u8);
            data.extend_from_slice(&record.compressed);
        }
        data.resize(sectors * SECTOR, 0);
        let result = (|| {
            let mut body;
            let staged = if external {
                self.retire_inline(inline)?;
                body = PendingUpdate::external(&self.path, &record.compressed)?;
                &mut body
            } else {
                PendingUpdate::inline(inline, &self.path)?
            };
            let location = (start as u32) << 8 | sectors as u32;
            self.commit_slot(
                i,
                (location, record.timestamp),
                &data,
                &external_file,
                staged,
                observed,
            )
        })();
        if result.is_err() {
            self.free(start, sectors);
        }
        result
    }

    /// `RegionFile.clear`: the chunk is gone; `timestamp` marks when.
    /// Returns whether the region held it.
    pub fn clear(&mut self, chunk: ChunkPos, timestamp: u32) -> io::Result<bool> {
        self.with_inline(|region, group| region.clear_one(chunk, timestamp, group))
    }

    fn clear_one(
        &mut self,
        chunk: ChunkPos,
        timestamp: u32,
        inline: &mut Inline<'_>,
    ) -> io::Result<bool> {
        let i = slot(self.position, chunk)?;
        self.require_writable()?;
        let old = self.offsets[i];
        if old == 0 {
            let _lock = if inline.active.is_none() {
                let guard = RegionLock::read(&self.file, &self.gate)?;
                reject_pending(&self.path)?;
                self.gate.check_owner(&self.path)?;
                Some(guard)
            } else {
                None
            };
            let (offset, _) = Self::current_slot(&self.file, i)?;
            if offset != 0 && u64::from(offset >> 8) * SECTOR as u64 <= self.file.metadata()?.len()
            {
                return Err(invalid("region changed since open, reopen before clearing"));
            }
            return Ok(false);
        }
        self.prepare_bitmap();
        let directory = self.path.parent().unwrap_or(Path::new("."));
        let external = external_path(directory, chunk);
        let staged = PendingUpdate::inline(inline, &self.path)?;
        self.commit_slot(i, (0, timestamp), &[], &external, staged, None)?;
        Ok(true)
    }

    /// Flush the writes to the disk.
    pub fn sync(&self) -> io::Result<()> {
        self.file.sync_data()
    }

    /// Keep the current slot and its sectors live until both the header and
    /// the external file operation succeed. This handles returned I/O errors.
    /// Two separate file updates are still not atomic across a crash.
    fn commit_slot(
        &mut self,
        slot: usize,
        (location, timestamp): (u32, u32),
        sectors: &[u8],
        external: &Path,
        staged: &mut PendingUpdate,
        observed: Option<Observation<'_>>,
    ) -> io::Result<()> {
        // A rejected write must preserve even the invalid locations that
        // vanilla would zero in the next successful full-header rewrite.
        let mut file = self.file.as_ref();
        // Inline entries already hold the group lock. External bodies are
        // staged without it and take their own lock for publication only.
        let lock = if staged.external {
            let guard = RegionLock::write(file, &self.gate)?;
            self.gate.check_owner(&self.path)?;
            Some(guard)
        } else {
            None
        };
        file.rewind()?;
        let (before, len) = Self::read_header::<HEADER>(file)?;
        let mut header = [0; HEADER];
        for (bytes, n) in header[..SECTOR].chunks_exact_mut(4).zip(&self.offsets) {
            bytes.copy_from_slice(&n.to_be_bytes());
        }
        for (bytes, n) in header[SECTOR..].chunks_exact_mut(4).zip(&self.timestamps) {
            bytes.copy_from_slice(&n.to_be_bytes());
        }
        // If the file shrank, an identical location word may no longer
        // denote a live slot. The cache only contains normalized offsets.
        let largest = self.offsets.iter().copied().max().unwrap() >> 8;
        if u64::from(largest) * SECTOR as u64 > len
            || (header != before
                && (header[SECTOR..] != before[SECTOR..]
                    || before[..SECTOR]
                        .chunks_exact(4)
                        .zip(&self.offsets)
                        .any(|(entry, &expected)| Self::location(entry, len) != expected)))
        {
            return Err(invalid("region changed since open, reopen before writing"));
        }
        // A second writer can reuse a sector and timestamp. Compare the
        // old body while still holding the same lock that commits the new
        // one. A failed insert need not read an occupied body at all.
        if let Some(check) = observed {
            let offset = self.offsets[slot];
            let unchanged = match check.record {
                None => offset == 0,
                Some(record) => {
                    self.timestamps[slot] == record.timestamp
                        && Self::read_payload(
                            file,
                            &self.path,
                            check.chunk,
                            offset,
                            self.timestamps[slot],
                            None,
                        )?
                        .as_ref()
                            == Some(record)
                }
            };
            if !unchanged {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "region slot changed before publication",
                ));
            }
        }
        let at = slot * 4;
        header[at..at + 4].copy_from_slice(&location.to_be_bytes());
        header[SECTOR + at..SECTOR + at + 4].copy_from_slice(&timestamp.to_be_bytes());

        // Count successful bytes so a denied first write needs no undo
        // and a short write restores only the prefix actually changed.
        let start = u64::from(location >> 8) * SECTOR as u64;
        let (mut written, mut changed) = (0, 0);
        let result = (|| {
            if !sectors.is_empty() {
                file.seek(SeekFrom::Start(start))?;
                write_counted(file, sectors, &mut written)?;
            }
            file.rewind()?;
            write_counted(file, &header, &mut changed)?;
            if staged.external {
                fs::rename(&staged.path, external)?;
                staged.cleanup = false;
                Ok(())
            } else {
                remove_if_exists(external)
            }
        })();
        if let Err(error) = result {
            let restore = (|| -> io::Result<()> {
                if changed > 0 {
                    // A second transient error in recovery must not expose
                    // a new stub over the old external body. Rewind even
                    // after a partial restore and retry the same prefix once.
                    let mut restore_header = || {
                        file.rewind()?;
                        file.write_all(&before[..changed])
                    };
                    if let Err(error) = restore_header().or_else(|_| restore_header()) {
                        // No further output may be possible. The existing
                        // reservation blocks use of the uncertain header.
                        staged.cleanup = false;
                        return Err(error);
                    }
                }
                // Even growth alone can revive an ignored location past EOF.
                // Never truncate a tail extending beyond our own write.
                let end = start + written as u64;
                if written > 0
                    && end > len
                    && let Err(error) = Self::undo_growth(file, len, end, &before)
                {
                    // A refused shrink can also be followed by failed
                    // repairs. Retire the marker only if readers will
                    // see precisely the old index at the current EOF.
                    staged.cleanup = Self::index_restored(file, &before, len).unwrap_or(false);
                    return Err(error);
                }
                Ok(())
            })();
            if let Err(rollback) = restore {
                self.access = Access::FailedRollback;
                return Err(io::Error::other(format!(
                    "region update failed ({error}), restoring header failed ({rollback})"
                )));
            }
            return Err(error);
        }
        drop(lock);
        let old = std::mem::replace(&mut self.offsets[slot], location);
        self.timestamps[slot] = timestamp;
        if old != 0 {
            self.free((old >> 8) as usize, (old & 255) as usize);
        }
        Ok(())
    }

    fn index_restored(mut file: &File, before: &[u8; HEADER], len: u64) -> io::Result<bool> {
        file.rewind()?;
        let (after, current_len) = Self::read_header::<HEADER>(file)?;
        Ok(current_len >= len
            && before[SECTOR..] == after[SECTOR..]
            && before[..SECTOR]
                .chunks_exact(4)
                .zip(after[..SECTOR].chunks_exact(4))
                .all(|(old, new)| Self::location(old, len) == Self::location(new, current_len)))
    }

    fn undo_growth(mut file: &File, len: u64, end: u64, before: &[u8; HEADER]) -> io::Result<()> {
        let check_end = || {
            if file.metadata()?.len() != end {
                return Err(invalid("unexpected region length during rollback"));
            }
            Ok(())
        };
        check_end()?;
        if file.set_len(len).is_ok() {
            return Ok(());
        }
        check_end()?;
        if let Err(error) = file.set_len(len) {
            // A mapped file on Windows can grow but refuse truncation.
            // Keep ignored slots absent even with the longer file. Touch
            // only locations newly revived by our own growth and report
            // the failed rollback regardless of this repair's success.
            check_end()?;
            for (i, word) in before[..SECTOR].chunks_exact(4).enumerate() {
                if Self::location(word, len) == 0 && Self::location(word, end) != 0 {
                    file.seek(SeekFrom::Start((i * 4) as u64))?;
                    file.write_all(&[0; 4])?;
                }
            }
            return Err(error);
        }
        Ok(())
    }

    /// Index snapshot at open, updated by this handle's own commits.
    pub fn chunks(&self) -> impl Iterator<Item = (ChunkPos, u32)> + '_ {
        self.offsets
            .iter()
            .enumerate()
            .filter(|(_, value)| **value != 0)
            .map(|(i, _)| (position(self.position, i), self.timestamps[i]))
    }

    // Read the location and its matching timestamp in a single span. The
    // old location may already have been recycled for an unrelated chunk.
    // Validate the start against EOF in the caller, so a successful
    // payload read doesn't also need to fetch the file length.
    fn current_slot(file: &File, i: usize) -> io::Result<(u32, u32)> {
        let mut header = [0; SECTOR + 4];
        if let Err(error) = read_at(file, (i * 4) as u64, &mut header) {
            // A short header cannot contain a sector after the header.
            if error.kind() == io::ErrorKind::UnexpectedEof {
                return Ok((0, 0));
            }
            return Err(error);
        }
        Ok((
            Self::location(&header[..4], u64::MAX),
            u32::from_be_bytes(header[SECTOR..].try_into().unwrap()),
        ))
    }

    fn check_readable(&self) -> io::Result<()> {
        if matches!(self.access, Access::FailedRollback) {
            return Err(invalid(
                "region rollback failed, inspect the region before reuse",
            ));
        }
        Ok(())
    }

    /// Read the current committed slot, even on a retained handle.
    pub fn read(&mut self, chunk: ChunkPos) -> io::Result<Option<ChunkRecord>> {
        self.check_readable()?;
        let i = slot(self.position, chunk)?;
        Self::read_slot(&self.file, &self.gate, &self.path, i, chunk)
    }

    /// Read at most 64 slots in the given order under one shared lock.
    /// The combined inline payload may be at most 256 KiB. An external
    /// record or a larger request returns InvalidInput before reading its
    /// body. Callers may fall back to individual reads. No partial batch
    /// escapes on failure, and decoding happens after the lock is dropped.
    pub fn read_inline_batch(
        &mut self,
        chunks: &[ChunkPos],
    ) -> io::Result<Vec<Option<ChunkRecord>>> {
        self.check_readable()?;
        if chunks.len() > 64 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut records = Vec::with_capacity(chunks.len());
        if chunks.is_empty() {
            return Ok(records);
        }
        let _lock = RegionLock::read(&self.file, &self.gate)?;
        reject_pending(&self.path)?;
        self.gate.check_owner(&self.path)?;
        let mut header = [0; HEADER];
        if let Err(e) = read_at(&self.file, 0, &mut header) {
            if e.kind() != io::ErrorKind::UnexpectedEof {
                return Err(e);
            }
            // A short header cannot have a payload sector after it.
            header.fill(0);
        }
        let mut left = 256 * 1024;
        for &chunk in chunks {
            let i = slot(self.position, chunk)? * 4;
            let offset = Self::location(&header[i..i + 4], u64::MAX);
            let timestamp =
                u32::from_be_bytes(header[SECTOR + i..SECTOR + i + 4].try_into().unwrap());
            let record =
                Self::read_payload(&self.file, &self.path, chunk, offset, timestamp, Some(left))?;
            if let Some(r) = &record {
                left -= r.compressed.len();
            }
            records.push(record);
        }
        reject_pending(&self.path)?;
        self.gate.check_owner(&self.path)?;
        Ok(records)
    }

    /// Read one committed chunk without building an index for the entire
    /// region. Use an open region for repeated reads from the same file.
    pub fn read_chunk(path: impl AsRef<Path>, chunk: ChunkPos) -> io::Result<Option<ChunkRecord>> {
        let path = path.as_ref();
        let file = Self::checked_open(path, File::open(path))?;
        let i = slot(position_from_path(path)?, chunk)?;
        let gate = RegionGate::for_file(&file)?;
        Self::read_slot(&file, &gate, path, i, chunk)
    }

    fn read_slot(
        file: &File,
        gate: &RegionGate,
        path: &Path,
        i: usize,
        chunk: ChunkPos,
    ) -> io::Result<Option<ChunkRecord>> {
        let _lock = RegionLock::read(file, gate)?;
        reject_pending(path)?;
        gate.check_owner(path)?;
        let (offset, timestamp) = Self::current_slot(file, i)?;
        Self::read_payload(file, path, chunk, offset, timestamp, None)
    }

    fn read_payload(
        file: &File,
        path: &Path,
        chunk: ChunkPos,
        offset: u32,
        timestamp: u32,
        inline_budget: Option<usize>,
    ) -> io::Result<Option<ChunkRecord>> {
        if offset == 0 {
            return Ok(None);
        }
        let start = u64::from(offset >> 8) * SECTOR as u64;
        let mut header = [0; 5];
        if let Err(error) = read_at(file, start, &mut header) {
            // Preserve the distinction between an ignored location past
            // EOF and an allocated but truncated record starting at EOF.
            if error.kind() == io::ErrorKind::UnexpectedEof && start > file.metadata()?.len() {
                return Ok(None);
            }
            return Err(error);
        }
        let len = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
        if len < 1 || len as u64 + 4 > (u64::from(offset & 255) * SECTOR as u64) {
            return Err(invalid("invalid chunk payload length"));
        }
        let compression = Compression::try_from(header[4] & 127)?;
        let external = header[4] & 128 != 0;
        if inline_budget.is_some_and(|bytes| external || len - 1 > bytes) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let compressed = if external {
            if len != 1 {
                return Err(invalid("external chunk stub has inline data"));
            }
            let path = external_path(path.parent().unwrap_or(Path::new(".")), chunk);
            let file = File::open(path)?;
            let mut data = Vec::new();
            file.take((MAX_COMPRESSED + 1) as u64)
                .read_to_end(&mut data)?;
            if data.len() > MAX_COMPRESSED {
                return Err(invalid("external chunk compressed limit exceeded"));
            }
            data
        } else {
            let mut data = vec![0; len - 1];
            read_at(file, start + 5, &mut data)?;
            data
        };
        Ok(Some(ChunkRecord {
            compression,
            compressed,
            timestamp,
        }))
    }

    /// Export all chunks, preserving untouched compressed bytes and timestamps.
    /// Overrides are keyed by chunk position; None deletes a chunk in the export.
    pub fn export(
        &mut self,
        destination: impl AsRef<Path>,
        changes: &[(ChunkPos, Option<ChunkRecord>)],
    ) -> io::Result<()> {
        reject_pending(&self.path)?;
        let destination = destination.as_ref();
        if position_from_path(destination)? != self.position {
            return Err(invalid("export region coordinates differ"));
        }
        let mut replacements = BTreeChanges::new();
        for (chunk, record) in changes {
            let i = slot(self.position, *chunk)?;
            if replacements.insert(i, record.as_ref()).is_some() {
                return Err(invalid("duplicate chunk override"));
            }
        }
        let mut writer = RegionWriter::create(destination)?;
        for i in 0..1024 {
            let chunk = position(self.position, i);
            if let Some(record) = replacements.get(&i) {
                if let Some(record) = record {
                    writer.write(chunk, record)?;
                }
            } else if let Some(record) = self.read(chunk)? {
                writer.write(chunk, &record)?;
            }
        }
        writer.finish()
    }
}
type BTreeChanges<'a> = std::collections::BTreeMap<usize, Option<&'a ChunkRecord>>;

static NEXT_TEMP: AtomicU32 = AtomicU32::new(0);

fn temporary_file(parent: &Path) -> io::Result<(PathBuf, File)> {
    loop {
        let path = parent.join(format!(
            ".horizon-{}-{}.tmp",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Like write_all, retaining progress for rollback on an I/O error.
fn write_counted(mut file: &File, bytes: &[u8], written: &mut usize) -> io::Result<()> {
    while *written < bytes.len() {
        match file.write(&bytes[*written..]) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => *written += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// An empty file protects inline records and deletions. For an external
/// update the pending file is the new body, consumed by its final rename.
/// On an ordinary error remove only this operation's reservation.
struct PendingUpdate {
    path: PathBuf,
    file: File,
    cleanup: bool,
    external: bool,
}

type HeldWrite<'a> = (RegionLock<'a>, RwLockWriteGuard<'a, ()>);
struct Inline<'a> {
    file: &'a File,
    gate: &'a RegionGate,
    // Drop the pending file before releasing its write lock on error.
    active: Option<(PendingUpdate, HeldWrite<'a>)>,
}

impl PendingUpdate {
    fn reserve(region: &Path, external: bool) -> io::Result<Self> {
        let path = pending_path(region);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Hold DELETE access from creation through rename or cleanup.
            // Otherwise a reader denying delete sharing can strand a stage
            // after an ordinary timeout. Never use delete-on-close here:
            // failed restoration must leave the pending name intact.
            const GENERIC_WRITE: u32 = 0x4000_0000;
            const DELETE: u32 = 0x0001_0000;
            options.access_mode(GENERIC_WRITE | DELETE);
        }
        let file = options.open(&path)?;
        Ok(Self {
            path,
            file,
            cleanup: true,
            external,
        })
    }

    fn inline<'a>(group: &'a mut Inline<'_>, region: &Path) -> io::Result<&'a mut Self> {
        if group.active.is_none() {
            let lock = RegionLock::write(group.file, group.gate)?;
            group.gate.check_owner(region)?;
            let marker = Self::reserve(region, false).map_err(|error| {
                if error.kind() == io::ErrorKind::AlreadyExists {
                    io::Error::from(io::ErrorKind::WouldBlock)
                } else {
                    error
                }
            })?;
            group.active = Some((marker, lock));
        }
        Ok(&mut group
            .active
            .as_mut()
            .expect("inline reservation just acquired")
            .0)
    }

    fn external(region: &Path, bytes: &[u8]) -> io::Result<Self> {
        let mut stage = Self::reserve(region, true)?;
        stage.file.write_all(bytes)?;
        stage.file.sync_all()?;
        Ok(stage)
    }
}

impl Drop for PendingUpdate {
    fn drop(&mut self) {
        if self.cleanup {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Writes a complete new region to a temporary sibling, then publishes it with
/// an atomic, non-overwriting hard link. Drop rolls back unpublished files.
pub struct RegionWriter {
    file: File,
    temporary: PathBuf,
    destination: PathBuf,
    position: ChunkPos,
    offsets: [u32; 1024],
    timestamps: [u32; 1024],
    next_sector: u32,
    externals: Vec<PathBuf>,
    committed: bool,
    failed: bool,
}
impl RegionWriter {
    pub fn create(destination: impl AsRef<Path>) -> io::Result<Self> {
        let destination = destination.as_ref().to_owned();
        let position = position_from_path(&destination)?;
        reject_pending(&destination)?;
        if destination.try_exists()? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination region already exists",
            ));
        }
        let parent = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let (temporary, file) = temporary_file(parent)?;
        let mut writer = Self {
            file,
            temporary,
            destination,
            position,
            offsets: [0; 1024],
            timestamps: [0; 1024],
            next_sector: 2,
            externals: Vec::new(),
            committed: false,
            failed: false,
        };
        writer.file.write_all(&[0; HEADER])?;
        Ok(writer)
    }

    pub fn write(&mut self, chunk: ChunkPos, record: &ChunkRecord) -> io::Result<()> {
        if self.failed {
            return Err(invalid("region writer failed previously"));
        }
        let result = self.write_record(chunk, record);
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    fn write_record(&mut self, chunk: ChunkPos, record: &ChunkRecord) -> io::Result<()> {
        let i = slot(self.position, chunk)?;
        if self.offsets[i] != 0 {
            return Err(invalid("chunk already written"));
        }
        if record.compressed.len() > MAX_COMPRESSED {
            return Err(invalid("compressed chunk limit exceeded"));
        }
        let required = (record.compressed.len() + 5).div_ceil(SECTOR);
        let external = required >= 256;
        let sectors = if external { 1 } else { required as u32 };
        if self.next_sector + sectors > 0x100_0000 {
            return Err(invalid("region sector address limit exceeded"));
        }
        if external {
            let path = external_path(self.destination.parent().unwrap_or(Path::new(".")), chunk);
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)?;
            self.externals.push(path);
            file.write_all(&record.compressed)?;
            file.sync_all()?;
        }
        self.file
            .seek(SeekFrom::Start(u64::from(self.next_sector) * SECTOR as u64))?;
        let len = if external {
            1
        } else {
            record.compressed.len() as u32 + 1
        };
        self.file.write_all(&len.to_be_bytes())?;
        self.file
            .write_all(&[record.compression as u8 | if external { 128 } else { 0 }])?;
        if !external {
            self.file.write_all(&record.compressed)?;
        }
        self.offsets[i] = self.next_sector << 8 | sectors;
        self.timestamps[i] = record.timestamp;
        self.next_sector += sectors;
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<()> {
        if self.failed {
            return Err(invalid("cannot publish a failed region writer"));
        }
        self.file
            .set_len(u64::from(self.next_sector) * SECTOR as u64)?;
        self.file.seek(SeekFrom::Start(0))?;
        for value in self.offsets {
            self.file.write_all(&value.to_be_bytes())?;
        }
        for value in self.timestamps {
            self.file.write_all(&value.to_be_bytes())?;
        }
        self.file.sync_all()?;
        // Hard-link publication fails atomically if another writer won the name.
        fs::hard_link(&self.temporary, &self.destination)?;
        self.committed = true;
        Ok(())
    }
}
impl Drop for RegionWriter {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.temporary);
        if !self.committed {
            for path in &self.externals {
                let _ = fs::remove_file(path);
            }
        }
    }
}

#[test]
fn pending_name_races_allow_only_one_recheck_and_never_authorize_a_read() {
    use io::ErrorKind::{NotFound, WouldBlock};
    let denied = || io::Error::from_raw_os_error(5);
    let run = |windows, mut steps: Vec<io::Result<()>>| {
        let outcome = check_pending(windows, || steps.remove(0));
        assert!(steps.is_empty());
        outcome
    };
    for windows in [true, false] {
        run(windows, vec![Err(NotFound.into())]).unwrap();
        assert_eq!(run(windows, vec![Ok(())]).unwrap_err().kind(), WouldBlock);
        let sharing = io::Error::from_raw_os_error(32);
        assert_eq!(
            run(windows, vec![Err(sharing)]).unwrap_err().raw_os_error(),
            Some(32)
        );
    }
    // Code 5 is EIO on Linux. It must still propagate immediately there.
    assert_eq!(
        run(false, vec![Err(denied())]).unwrap_err().raw_os_error(),
        Some(5)
    );
    for second in [Ok(()), Err(NotFound.into())] {
        assert_eq!(
            run(true, vec![Err(denied()), second]).unwrap_err().kind(),
            WouldBlock
        );
    }
    for code in [5, 32] {
        let result = run(
            true,
            vec![Err(denied()), Err(io::Error::from_raw_os_error(code))],
        );
        assert_eq!(result.unwrap_err().raw_os_error(), Some(code));
    }
}

#[test]
fn region_gate_follows_the_open_file_and_releases_the_last_handle() {
    let (path, file) = temporary_file(&std::env::temp_dir()).unwrap();
    let alias = path.with_extension("alias");
    fs::hard_link(&path, &alias).unwrap();
    let other = File::open(&alias).unwrap();
    let a = RegionGate::for_file(&file).unwrap();
    let b = RegionGate::for_file(&other).unwrap();
    assert!(Arc::ptr_eq(&a, &b));
    let key = a.key;
    let held = a.access.write();
    assert!(b.access.try_read().is_none());
    drop(held);
    drop(a);
    assert!(b.access.try_read().is_some());
    drop(b);
    assert!(!OPEN.lock().contains_key(&key));
    drop((file, other));
    fs::remove_file(alias).unwrap();
    fs::remove_file(path).unwrap();
}

#[test]
fn inline_publication_keeps_both_locks_until_the_marker_retires() -> io::Result<()> {
    let (path, file) = temporary_file(&std::env::temp_dir())?;
    let dir = path.with_extension("dir");
    fs::create_dir(&dir)?;
    let region = dir.join("r.0.0.mca");
    let mut writer = RegionFile::open_writable(&region, true)?;
    let observer = File::open(&region)?;
    let gate = RegionGate::for_file(&observer)?;
    let marker = pending_path(&region);
    let check_open = || -> io::Result<()> {
        assert!(!marker.exists());
        let _shared = RegionLock::read(&observer, &gate)?;
        Ok(())
    };
    let chunk = ChunkPos::new(0, 0);
    let empty = ChunkPos::new(31, 31);
    let record = ChunkRecord {
        compression: Compression::None,
        compressed: vec![1, 2, 3],
        timestamp: 7,
    };
    writer.with_inline(|region, group| {
        assert!(!region.clear_one(empty, 9, group)?);
        check_open()?;
        region.write_one(chunk, &record, group, None)?;
        for _ in 0..2 {
            assert!(marker.is_file());
            assert!(gate.access.try_read().is_none());
            assert!(matches!(
                fs4::FileExt::try_lock_shared(&observer),
                Err(fs4::TryLockError::WouldBlock)
            ));
            assert!(!region.clear_one(empty, 9, group)?);
        }
        assert!(region.clear_one(chunk, 9, group)?);
        Ok(())
    })?;
    check_open()?;
    assert!(RegionFile::read_chunk(&region, chunk)?.is_none());
    drop((writer, observer, file));
    fs::remove_file(path)?;
    fs::remove_file(region)?;
    fs::remove_dir(dir)
}

#[test]
fn failed_shrink_needs_a_verified_index_before_releasing_the_marker() {
    let (path, mut file) = temporary_file(&std::env::temp_dir()).unwrap();
    let mut before = [0; HEADER];
    let len = HEADER as u64;
    let end = 3 * SECTOR as u64;
    for i in [0, 1023] {
        before[i * 4..i * 4 + 4].copy_from_slice(&0x301u32.to_be_bytes());
    }
    file.write_all(&before).unwrap();
    file.set_len(end).unwrap();
    // Even a byte-identical header can now point to a newly occupied slot.
    assert!(!RegionFile::index_restored(&file, &before, len).unwrap());
    for i in [0, 1023] {
        file.seek(SeekFrom::Start(i * 4)).unwrap();
        file.write_all(&[0; 4]).unwrap();
        assert_eq!(
            RegionFile::index_restored(&file, &before, len).unwrap(),
            i == 1023
        );
    }
    file.seek(SeekFrom::Start(SECTOR as u64)).unwrap();
    file.write_all(&1u32.to_be_bytes()).unwrap();
    assert!(!RegionFile::index_restored(&file, &before, len).unwrap());
    file.seek(SeekFrom::Start(SECTOR as u64)).unwrap();
    file.write_all(&[0; 4]).unwrap();
    file.set_len(len - 1).unwrap();
    assert!(!RegionFile::index_restored(&file, &before, len).unwrap());
    drop(file);
    fs::remove_file(path).unwrap();
}

#[cfg(windows)]
#[test]
fn pending_updates_exclude_handles_that_would_deny_cleanup() {
    use std::os::windows::fs::OpenOptionsExt;
    let (path, file) = temporary_file(&std::env::temp_dir()).unwrap();
    let name = pending_path(&path);
    for external in [false, true] {
        let update = PendingUpdate::reserve(&path, external).unwrap();
        let denied = OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(&name)
            .unwrap_err();
        assert_eq!(denied.raw_os_error(), Some(32)); // ERROR_SHARING_VIOLATION
        let shared = File::open(&name).unwrap();
        drop(update);
        drop(shared);
        assert!(!name.exists());

        let mut interrupted = PendingUpdate::reserve(&path, external).unwrap();
        interrupted.cleanup = false;
        drop(interrupted);
        assert!(name.is_file());
        fs::remove_file(&name).unwrap();
    }
    drop(file);
    fs::remove_file(path).unwrap();
}

#[test]
fn open_race_needs_a_new_check_instead_of_caching_absence() {
    let dir = std::env::temp_dir().join(format!("region-open-race-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("r.-1.-1.mca");
    assert!(RegionFile::is_missing(&path).unwrap());
    let miss = File::open(&path);
    assert_eq!(miss.as_ref().unwrap_err().kind(), io::ErrorKind::NotFound);
    fs::write(&path, []).unwrap();
    assert_eq!(
        RegionFile::checked_open(&path, miss).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert!(!RegionFile::is_missing(&path).unwrap());
    let mut open = RegionFile::open(&path).unwrap();
    fs::rename(&path, dir.join("prior")).unwrap();
    assert_eq!(
        open.read(ChunkPos::new(-1, -1)).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    drop(open);
    fs::remove_dir_all(dir).unwrap();
}
