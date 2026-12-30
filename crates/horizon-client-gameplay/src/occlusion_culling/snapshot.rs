use super::{ChunkKey, opaque as state_is_opaque};
use horizon_client::{blocks::BlockFacts, chunk::Chunk, ghost_blocks::GhostBlocks, world::World};
use std::sync::{Arc, Weak};

type Entry = (ChunkKey, Weak<Chunk>);

pub(crate) const MAX_SNAPSHOT_CHUNKS: i64 = 4_096;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SnapshotKey {
    pub(crate) world_revision: u64,
    pub(crate) chunks_revision: u64,
    pub(crate) ghosts_revision: u64,
    pub(crate) bottom_y: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChunkBounds {
    pub(crate) min_x: i32,
    pub(crate) max_x: i32,
    pub(crate) min_z: i32,
    pub(crate) max_z: i32,
}

/// Workers keep weak references here so the world can still edit chunks in place.
/// A particle worker pins one chunk while a geometry worker pins up to four.
#[derive(Clone)]
pub(crate) struct OcclusionSnapshot {
    pub(crate) chunks: Vec<Entry>,
    pub(crate) ghosts: Arc<GhostBlocks>,
    pub(crate) opaque_states: Arc<[bool]>,
}

#[derive(Default)]
pub(crate) struct ChunkSlot {
    key: Option<ChunkKey>,
    value: Option<Arc<Chunk>>,
}

pub(crate) fn chunk_key(pos: [i32; 3]) -> ChunkKey {
    (pos[0] >> 4, pos[2] >> 4)
}

impl OcclusionSnapshot {
    pub(crate) fn capture(
        world: &World,
        bounds: ChunkBounds,
        cache: &mut Option<Arc<[bool]>>,
        facts: &BlockFacts,
    ) -> Arc<Self> {
        let mut snapshot = Self {
            chunks: Vec::new(),
            ghosts: Arc::clone(&world.ghosts),
            opaque_states: Arc::clone(
                cache.get_or_insert_with(|| facts.states.iter().map(state_is_opaque).collect()),
            ),
        };
        snapshot.refresh_chunks(world, bounds);
        Arc::new(snapshot)
    }

    pub(crate) fn refresh_chunks(&mut self, world: &World, bounds: ChunkBounds) {
        if !Arc::ptr_eq(&self.ghosts, &world.ghosts) {
            self.ghosts = Arc::clone(&world.ghosts);
        }
        self.chunks.clear();
        // Keep (x, z) order for binary search.
        for x in bounds.min_x..=bounds.max_x {
            for z in bounds.min_z..=bounds.max_z {
                if let Some(chunk) = world.chunks.get(&(x, z)) {
                    self.chunks.push(((x, z), Arc::downgrade(chunk)));
                }
            }
        }
    }

    pub(crate) fn opaque<const GHOSTS: bool>(&self, pos: [i32; 3], slot: &mut ChunkSlot) -> bool {
        let key = chunk_key(pos);
        if slot.key != Some(key) {
            slot.key = Some(key);
            slot.value = chunk(&self.chunks, key).and_then(Weak::upgrade);
        }
        let Some(chunk) = slot.value.as_ref() else {
            return false;
        };
        let ghost = if GHOSTS { self.ghosts.at(pos) } else { None };
        let state = ghost.unwrap_or_else(|| chunk.block(pos[0] & 15, pos[1], pos[2] & 15));
        self.opaque_states
            .get(state.0 as usize)
            .copied()
            .unwrap_or(false)
    }
}

fn chunk(chunks: &[Entry], key: ChunkKey) -> Option<&Weak<Chunk>> {
    chunks
        .binary_search_by_key(&key, |(key, _)| *key)
        .ok()
        .map(|index| &chunks[index].1)
}

pub(crate) fn record_chunk(proof: &mut Vec<Entry>, chunks: &[Entry], key: ChunkKey) -> bool {
    if let Err(index) = proof.binary_search_by_key(&key, |(key, _)| *key) {
        let Some(source) = chunk(chunks, key).filter(|c| c.strong_count() != 0) else {
            return false;
        };
        proof.insert(index, (key, source.clone()));
    }
    true
}

pub(crate) fn chunks_match(chunks: &[Entry], world: &World) -> bool {
    chunks.iter().all(|(key, expected)| {
        world
            .chunks
            .get(key)
            .is_some_and(|current| std::ptr::eq(expected.as_ptr(), Arc::as_ptr(current)))
    })
}

#[cfg(test)]
pub(crate) fn wall(hole: Option<[i32; 3]>) -> (Arc<OcclusionSnapshot>, Vec<Arc<Chunk>>) {
    use horizon_client::chunk::ColumnLayout;
    let (chunks, live) = [-1, 0]
        .into_iter()
        .map(|chunk_z| {
            let mut chunk = Chunk::with_layout(0, chunk_z, ColumnLayout::VANILLA);
            for y in -1..=0 {
                for z in -1..=0 {
                    let pos = [4, y, z];
                    if hole != Some(pos) {
                        chunk.set(pos[0] & 15, pos[1], pos[2] & 15, 1);
                    }
                }
            }
            let chunk = Arc::new(chunk);
            (((0, chunk_z), Arc::downgrade(&chunk)), chunk)
        })
        .unzip();
    (
        Arc::new(OcclusionSnapshot {
            chunks,
            ghosts: Default::default(),
            opaque_states: Arc::from([false, true]),
        }),
        live,
    )
}
