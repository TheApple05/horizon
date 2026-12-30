//! Tile edits and cutout handoffs without a GPU. Exercise the scheduler and
//! actual mesh inputs, including adjacent tiles of different resolutions.
use super::*;
use horizon_core::random::{LegacyRandom, RandomSource};

fn tile(x: i32, z: i32, level: u8) -> TileKey {
    TileKey { x, z, level }
}

fn column(height: i32) -> Column {
    Column::from_surface(Some(Surface {
        height,
        state: BlockStateId(1),
        biome: 0,
        water: None,
    }))
}

fn plan(keys: &[TileKey]) -> Lod {
    let mut lod = Lod::scheduler_for_test();
    let level = keys.iter().map(|key| key.level).max().unwrap();
    for &key in keys {
        lod.plan.nodes.insert(key);
        let mut node = key;
        while node.level < level {
            node = node.parent();
            lod.plan.nodes.insert(node);
            lod.plan.nodes.set_split(node, true);
        }
        if !lod.plan.roots.contains(&node) {
            lod.plan.roots.push(node);
        }
    }
    for &key in keys {
        lod.finish_sample(key, vec![column(40); 256]);
    }
    lod
}

#[test]
fn snapshots_keep_only_ready_active_levels_and_their_own_columns() {
    let mut lod = Lod::scheduler_for_test();
    let fine = tile(-1, 0, 0);
    let coarse = tile(-1, 0, MAX_LEVEL);
    let missing = tile(-1, 0, 2);
    let hidden = tile(-1, 0, 1);
    lod.active.insert(missing);
    lod.ready.insert(hidden, Arc::new(vec![column(10); 256]));
    let empty = lod.snapshot();
    assert!(empty.samples.is_empty());
    assert_eq!(empty.levels, 0);
    assert!(empty.neighbor_source(-1, 0).is_none());

    for (key, height) in [(coarse, 20), (fine, 30)] {
        lod.ready.insert(key, Arc::new(vec![column(height); 256]));
        lod.active.insert(key);
    }
    let both = lod.snapshot();
    assert_eq!(both.samples.len(), 2);
    assert_eq!(both.levels, 1 | (1 << MAX_LEVEL));

    lod.active.remove(&fine);
    Arc::make_mut(lod.ready.get_mut(&coarse).unwrap())[15] = column(40);
    let distant = lod.snapshot();
    assert_eq!(distant.levels, 1 << MAX_LEVEL);
    let (source, stride) = both.neighbor_source(-1, 0).unwrap();
    assert_eq!(stride, 1);
    assert_eq!(source, &column(30));
    let (source, stride) = distant.neighbor_source(-1, 0).unwrap();
    assert_eq!(stride, 1 << MAX_LEVEL);
    assert_eq!(source, &column(40));
    assert_eq!(both.samples[&Sample::new(coarse)][15], column(20));
}

#[test]
fn a_missing_level_never_changes_the_nearest_sample_at_signed_limits() {
    let mut lod = Lod::scheduler_for_test();
    let keys = |level: u8| {
        let size = 16_i64 << level;
        tile(
            (i64::from(i32::MIN) / size) as i32,
            (i64::from(i32::MAX) / size) as i32,
            level,
        )
    };
    for level in 0..=MAX_LEVEL {
        let key = keys(level);
        lod.active.insert(key);
        let columns = (0..256)
            .map(|i| column(i + 256 * i32::from(level)))
            .collect();
        lod.ready.insert(key, Arc::new(columns));
    }
    for level in 0..=MAX_LEVEL {
        let snapshot = lod.snapshot();
        let (source, stride) = snapshot.neighbor_source(i32::MIN, i32::MAX).unwrap();
        assert_eq!(stride, 1 << level);
        assert!(std::ptr::eq(source, &lod.ready[&keys(level)][240]));
        assert!(snapshot.neighbor_source(i32::MAX, i32::MIN).is_none());
        lod.active.remove(&keys(level));
    }
    assert_eq!(lod.snapshot().levels, 0);
}

impl Snapshot {
    fn neighbor_source(&self, wx: i32, wz: i32) -> Option<(&Column, i32)> {
        self.neighbor_tile(wx, wz)
            .map(|tile| self.neighbor_column(tile, wx, wz))
    }
}

#[test]
fn mesh_input_borrows_captured_columns_across_tile_boundaries_and_edits() {
    let mut lod = Lod::scheduler_for_test();
    let key = tile(-1, -1, 1);
    let first = tile(0, -2, 0);
    let second = tile(0, -1, 0);
    for (tile, height) in [(key, 10), (first, 20), (second, 30)] {
        lod.ready.insert(tile, Arc::new(vec![column(height); 256]));
        lod.active.insert(tile);
    }
    let saved = |height| Arc::new(std::array::from_fn(|_| column(height)));
    lod.saved.insert((0, -2), saved(40));
    lod.reduced
        .insert((-2, -2), Arc::new(ReducedColumns::new(saved(50))));
    let snapshot = lod.snapshot();
    let base = &snapshot.samples[&Sample::new(key)];
    let east = &snapshot.samples[&Sample::new(second)];
    let saved_chunk = &snapshot.saved[&(0, -2)];
    let reduction = &snapshot.reduced[&(-2, -2)];
    let owners = || {
        [
            Arc::strong_count(base),
            Arc::strong_count(east),
            Arc::strong_count(saved_chunk),
            Arc::strong_count(reduction),
        ]
    };
    let before = owners();
    let input = snapshot.mesh_input(key, Vec::new());
    assert_eq!(owners(), before);
    assert!(std::ptr::eq(input.columns[0], reduction.get(0, 0, 2)));
    assert!(std::ptr::eq(
        input.columns[7 * 16 + 7],
        reduction.get(14, 14, 2)
    ));
    assert!(std::ptr::eq(input.columns[8], &base[8]));
    let edge = &input.neighbors[1];
    assert_eq!(edge.len(), 32);
    for z in 0..16 {
        assert!(std::ptr::eq(edge[z].column, &saved_chunk[z * 16]));
        assert!(std::ptr::eq(edge[z + 16].column, &east[z * 16]));
    }

    lod.saved.insert((0, -2), saved(60));
    Arc::make_mut(lod.ready.get_mut(&second).unwrap())[0] = column(70);
    let updated = lod.snapshot();
    let next = updated.mesh_input(key, Vec::new());
    assert_eq!(next.neighbors[1][0].column, &column(60));
    assert_eq!(next.neighbors[1][16].column, &column(70));
    assert_eq!(edge[0].column, &column(40));
    assert_eq!(edge[16].column, &column(30));
}

/// A moved camera leaves two fallback meshes beside each other. The
/// next ready leaf starts halfway through one 32-block fallback cell.
#[test]
fn a_ready_leaf_inside_a_coarse_cell_replaces_only_its_own_edge() {
    let mut lod = Lod::scheduler_for_test();
    let west = tile(-1, 0, 5);
    let east = tile(0, 0, 5);
    let detail = tile(0, 1, 0);
    lod.replan([0, -4300], 2, 512, 0, None);
    for key in [west, east] {
        assert_eq!(lod.plan.nodes.state(&key), Some(false));
        lod.finish_sample(key, vec![column(20); 256]);
    }
    lod.replan([0, -112], 2, 512, 0, None);
    assert!(lod.plan.nodes.split(&east));
    let earlier = lod.snapshot();
    lod.finish_sample(detail, (0..256).map(|i| column(50 + i / 16)).collect());
    assert!(
        [west, east, detail]
            .iter()
            .all(|key| lod.active.contains(key))
    );
    let later = lod.snapshot();
    let before = earlier.mesh_input(west, vec![]);
    let after = later.mesh_input(west, vec![]);
    assert_eq!(before.neighbors[1].len(), 16);
    let edge = &after.neighbors[1];
    assert_eq!(edge.len(), 32);
    assert_eq!((edge[0].start, edge[0].end), (0, 16));
    assert_eq!(edge[0].column, &column(20));
    for z in 16..32 {
        let part = &edge[z as usize - 15];
        assert_eq!((part.start, part.end, part.unknown), (z, z + 1, false));
        assert_eq!(part.column, &column(50 + z - 16));
    }
    assert_eq!((edge[17].start, edge[17].end), (32, 64));
    assert_eq!(edge[17].column, &column(20));
}

/// With no drawn neighbour, the plan can still alternate between
/// pending terrain and empty space inside one very wide source cell.
#[test]
fn a_single_pending_chunk_cuts_one_hole_in_a_world_scale_edge() {
    let mut lod = Lod::scheduler_for_test();
    let key = tile(-1, -1, MAX_LEVEL);
    let pending = tile(-2, 0, 0);
    let mut node = pending;
    lod.plan.nodes.insert(key);
    lod.plan.nodes.insert(pending);
    while node.level < MAX_LEVEL {
        node = node.parent();
        lod.plan.nodes.set_split(node, true);
    }
    lod.plan.roots = vec![key, node];
    lod.ready.insert(key, Arc::new(vec![column(30); 256]));
    lod.rebuild_selection();
    assert!(lod.active.contains(&key));
    let snapshot = lod.snapshot();
    let input = snapshot.mesh_input(key, vec![]);
    let edge = &input.neighbors[3];
    assert_eq!(edge.len(), 18);
    let end = key.size();
    assert_eq!((edge[15].end, edge[15].unknown), (end - 32, false));
    assert_eq!(
        (edge[16].start, edge[16].end, edge[16].unknown),
        (end - 32, end - 16, true)
    );
    assert_eq!(
        (edge[17].start, edge[17].end, edge[17].unknown),
        (end - 16, end, false)
    );
}

#[test]
fn shared_samples_do_not_join_two_different_resolutions() {
    let mut lod = Lod::scheduler_for_test();
    let west = tile(-1, 0, 5);
    let east = tile(0, 0, 5);
    let detail = tile(0, 30, 0);
    lod.plan = Plan::new([0, 608], 2, 512);
    let samples = Arc::new(vec![column(20); 256]);
    for key in [west, east, detail] {
        lod.ready.insert(key, samples.clone());
    }
    lod.rebuild_selection();
    assert!(
        [west, east, detail]
            .iter()
            .all(|key| lod.active.contains(key))
    );
    let snapshot = lod.snapshot();
    let input = snapshot.mesh_input(west, vec![]);
    let edge = &input.neighbors[1];
    // Both slots are the last row of the same array, one block
    // across for the fine sample and 32 for the fallback.
    assert_eq!(edge.len(), 32);
    assert!(std::ptr::eq(edge[30].column, edge[31].column));
    assert_eq!((edge[30].start, edge[30].end), (495, 496));
    assert_eq!((edge[31].start, edge[31].end), (496, 512));
}

fn contents(
    snapshot: &Snapshot,
    key: TileKey,
) -> (Vec<Column>, [Vec<(i32, i32, bool, Column)>; 4]) {
    let input = snapshot.mesh_input(key, Vec::new());
    let columns = input.columns.into_iter().cloned().collect();
    let edges = input.neighbors.map(|edge| {
        edge.into_iter()
            .map(|e| (e.start, e.end, e.unknown, e.column.clone()))
            .collect()
    });
    (columns, edges)
}

#[test]
fn revisiting_a_chunk_restores_observed_columns_before_retiring_the_near_mesh() {
    let chunk = (-1, -1);
    let fine = tile(chunk.0, chunk.1, 0);
    for covered_before_replan in [false, true] {
        let mut lod = Lod::scheduler_for_test();
        let near = || Some([chunk].into_iter().collect());
        let observed = Arc::new(std::array::from_fn(|i| match i {
            0 => column(91),
            255 => column(123),
            _ => Column::default(),
        }));
        lod.replan([0, 0], 2, 32, 0, None);
        lod.finish_observed(chunk, ReducedColumns::new(observed.clone()));
        lod.replan([100_000, 100_000], 2, 32, 0, None);
        assert!(!lod.ready.contains_key(&fine));
        assert!(!lod.detail_masks.contains_key(&fine));
        assert!(lod.saved.contains_key(&chunk));

        // The new covered stand-in can be created in replan or leave_out.
        if covered_before_replan {
            lod.cover(near());
        }
        lod.replan([0, 0], 2, 32, 0, None);
        if !covered_before_replan {
            lod.cover(near());
        }
        lod.publish_cutout_if_ready();
        assert_eq!(lod.take_cutout(), near());
        assert!(!lod.active.contains(&fine));
        // Unloading resubmits the same observation. A server sampler has no
        // detail channel, so no seed detail reply will rescue this handoff.
        lod.finish_observed(chunk, ReducedColumns::new(Arc::new((*observed).clone())));
        lod.cover(Some(FxHashSet::default()));
        lod.prune_retiring();
        assert!(
            lod.retiring.is_empty(),
            "visited column still waiting for detail"
        );
        assert!(lod.active.contains(&fine));
        assert_eq!(lod.detail_masks[&fine], [u64::MAX; 4]);
        assert_eq!(lod.ready[&fine][..], observed[..]);
        lod.publish_cutout_if_ready();
        assert!(lod.take_cutout().is_none(), "old mesh retired too soon");
        lod.accept_mesh(
            fine,
            lod.mesh_version[&fine],
            SectionMesh::default(),
            false,
            &mut Vec::new(),
        );
        lod.publish_cutout_if_ready();
        assert_eq!(lod.take_cutout(), Some(FxHashSet::default()));
    }
}

#[test]
fn a_revisited_empty_chunk_replaces_seed_terrain_even_without_another_observation() {
    let mut lod = Lod::scheduler_for_test();
    let chunk = (0, 0);
    let fine = tile(0, 0, 0);
    let air = Arc::new(std::array::from_fn(|_| Column::default()));
    lod.finish_observed(chunk, ReducedColumns::new(air.clone()));
    lod.replan([0, 0], 2, 32, 0, None);
    lod.finish_sample(fine, vec![column(40); 256]);
    lod.cover(Some([chunk].into_iter().collect()));
    lod.cover(Some(FxHashSet::default()));
    lod.prune_retiring();
    assert_eq!(lod.ready[&fine][0], Column::default());
    assert_eq!(lod.ready[&fine][..], air[..]);
    assert!(lod.retiring.is_empty());
    assert!(lod.cutout_waiting.contains(&fine));

    // A newer observation arriving during the handoff must win even if
    // the mesh for the restored columns finishes first.
    let restored = lod.mesh_version[&fine];
    let mut edited = air;
    Arc::make_mut(&mut edited)[7] = column(101);
    lod.finish_observed(chunk, ReducedColumns::new(edited.clone()));
    lod.accept_mesh(
        fine,
        restored,
        SectionMesh::default(),
        false,
        &mut Vec::new(),
    );
    lod.publish_cutout_if_ready();
    assert!(lod.take_cutout().is_none());
    assert_eq!(lod.ready[&fine][..], edited[..]);
    lod.accept_mesh(
        fine,
        lod.mesh_version[&fine],
        SectionMesh::default(),
        false,
        &mut Vec::new(),
    );
    lod.publish_cutout_if_ready();
    assert_eq!(lod.take_cutout(), Some(FxHashSet::default()));
}

#[test]
fn a_retiring_chunk_that_becomes_fine_only_requests_detail_if_unobserved() {
    let mut lod = Lod::scheduler_for_test();
    let (visited, unknown) = ((-1, -1), (0, 0));
    lod.replan([1000, 0], 2, 128, 0, None);
    let seen = Arc::new(std::array::from_fn(|_| column(112)));
    lod.finish_observed(visited, ReducedColumns::new(seen.clone()));
    lod.cover(Some([visited, unknown].into_iter().collect()));
    lod.cover(Some(FxHashSet::default()));
    assert!(!lod.plan.nodes.contains(&tile(-1, -1, 0)));
    lod.replan([0, 0], 2, 128, 0, None);
    lod.prune_retiring();
    assert_eq!(lod.retiring, [unknown].into_iter().collect());
    assert_eq!(lod.ready[&tile(-1, -1, 0)][..], seen[..]);
    lod.detail_request_at -= std::time::Duration::from_secs(1);
    lod.request_detail([0, 0]);
    let jobs = lod.shared.jobs.lock().unwrap();
    let Some(Job::RequestDetail { chunks, .. }) = jobs.front() else {
        panic!("missing detail request");
    };
    assert_eq!(chunks, &[unknown]);
}

#[test]
fn mixed_resolution_edit_bursts_match_a_clean_rebuild_including_shared_edges() {
    let keys = [tile(-1, 0, 0), tile(-1, 1, 0), tile(0, 0, 1), tile(5, 5, 1)];
    let chunks = [(-1, 0), (-1, 1), (0, 0), (0, 1)];
    let mut rng = LegacyRandom::new(18245);
    let mut edits = Saved::default();
    let mut lod = plan(&keys);
    for step in 0..24 {
        lod.dirty.clear();
        let old = lod.snapshot();
        let before = keys.map(|key| contents(&old, key));
        let key = chunks[rng.next_int_bound(chunks.len() as i32).unwrap() as usize];
        let x = if key.0 < 0 { 15 } else { 0 };
        let index = rng.next_int_bound(16).unwrap() as usize * 16 + x;
        let columns = edits
            .entry(key)
            .or_insert_with(|| Arc::new(std::array::from_fn(|_| column(40))));
        // Multiple changes to the same column before any mesh dispatch.
        for height in [Some(60 + step), None, Some(100 + step)] {
            Arc::make_mut(columns)[index] = height.map_or_else(Column::default, column);
            lod.finish_observed(key, ReducedColumns::new(columns.clone()));
        }
        let after = lod.snapshot();
        let mut rebuilt = plan(&keys);
        for key in chunks.into_iter().rev() {
            if let Some(columns) = edits.get(&key) {
                rebuilt.finish_observed(key, ReducedColumns::new(columns.clone()));
            }
        }
        let expected = rebuilt.snapshot();
        for (i, tile) in keys.into_iter().enumerate() {
            let actual = contents(&after, tile);
            assert_eq!(actual, contents(&expected, tile), "step {step}: {tile:?}");
            assert_eq!(before[i], contents(&old, tile), "old mesh job was mutated");
            if before[i] != actual {
                assert!(
                    lod.dirty.contains_key(&tile),
                    "stale mesh or edge: {tile:?}"
                );
            }
        }
        assert!(
            !lod.dirty.contains_key(&keys[3]),
            "distant tile invalidated"
        );
        assert!(lod.dirty.len() <= 3);
    }
}

#[test]
fn a_seed_reply_after_a_late_tile_cannot_skip_observed_coarse_detail() {
    for level in [1, 2, 4] {
        let key = tile(-1, -1, level);
        let mut lod = Lod::scheduler_for_test();
        lod.plan.nodes.insert(key);
        lod.pending.insert(key);
        let edited = Arc::new(std::array::from_fn(|_| column(95)));
        lod.finish_observed((-1, -1), ReducedColumns::new(edited));
        // The tile was not ready when the observation was applied.
        lod.finish_sample(key, vec![column(40); 256]);
        lod.finish_detail(
            (-1, -1),
            ReducedColumns::new(Arc::new(std::array::from_fn(|_| column(30)))),
        );
        let expected = (16usize >> level).pow(2);
        assert_eq!(lod.ready[&key][255].spans[0].max, 95);
        assert_eq!(detail_count(&lod.detail_masks[&key]), expected);
        // A subsequent coarse refresh must honour exactly those bits.
        lod.finish_sample(key, vec![column(25); 256]);
        assert_eq!(lod.ready[&key][255].spans[0].max, 95);
        assert_eq!(lod.ready[&key][0].spans[0].max, 25);
    }
}

fn coarsen_retiring(ready: bool) -> (Lod, TileKey) {
    let fine = tile(-1, -1, 0);
    let parent = fine.parent();
    let mut lod = plan(&[fine]);
    lod.detail_masks.insert(fine, [u64::MAX; 4]);
    lod.cover(Some([(-1, -1)].into_iter().collect()));
    lod.cover(Some(FxHashSet::default()));
    lod.prune_retiring();
    assert!(lod.cutout_waiting.contains(&fine));
    // A camera move removes the child before the uncut fine mesh arrives.
    lod.plan = Plan::default();
    lod.plan.nodes.insert(parent);
    lod.plan.roots.push(parent);
    lod.ready.remove(&fine);
    if ready {
        lod.ready.insert(parent, Arc::new(vec![column(40); 256]));
    } else {
        lod.pending.insert(parent);
    }
    lod.rebuild_selection();
    (lod, parent)
}

#[test]
fn coarsening_a_retiring_column_waits_for_the_new_ancestor_revision() {
    let (mut lod, parent) = coarsen_retiring(true);
    lod.publish_cutout_if_ready();
    assert!(
        lod.take_cutout().is_none(),
        "near mesh retired before its replacement"
    );
    let older = lod.mesh_version[&parent];
    lod.mark_mesh(parent);
    let latest = lod.mesh_version[&parent];
    let mut meshes = Vec::new();
    for (version, canceled) in [(older, false), (latest, true)] {
        lod.accept_mesh(
            parent,
            version,
            SectionMesh::default(),
            canceled,
            &mut meshes,
        );
        lod.publish_cutout_if_ready();
        assert!(lod.take_cutout().is_none());
    }
    lod.accept_mesh(parent, latest, SectionMesh::default(), false, &mut meshes);
    lod.publish_cutout_if_ready();
    assert_eq!(lod.take_cutout(), Some(FxHashSet::default()));
}

#[test]
fn pending_parent_keeps_the_old_tile_and_cutout_until_meshed_or_out_of_range() {
    let fine = tile(-1, -1, 0);
    for leaves_range in [false, true] {
        let (mut lod, parent) = coarsen_retiring(false);
        lod.rebuild_selection(); // another plan before the sample arrives
        lod.release_removed();
        lod.publish_cutout_if_ready();
        assert!(lod.take_cutout().is_none());
        assert!(lod.removed().is_empty());
        if leaves_range {
            lod.plan = Plan::default();
            lod.rebuild_selection();
        } else {
            lod.finish_sample(parent, vec![column(52); 256]);
            lod.release_removed();
            lod.publish_cutout_if_ready();
            assert!(lod.take_cutout().is_none());
            assert!(lod.removed().is_empty());
            lod.accept_mesh(
                parent,
                lod.mesh_version[&parent],
                SectionMesh::default(),
                false,
                &mut Vec::new(),
            );
        }
        lod.release_removed();
        lod.publish_cutout_if_ready();
        assert_eq!(lod.removed(), [fine]);
        assert_eq!(lod.take_cutout(), Some(FxHashSet::default()));
    }
}

#[test]
fn a_parent_still_clipped_around_the_child_cannot_release_it() {
    let fine = tile(-1, -1, 0);
    let parent = fine.parent();
    let mut lod = plan(&[parent]);
    lod.plan.nodes.extend(parent.children());
    lod.plan.nodes.set_split(parent, true);
    lod.finish_sample(fine, vec![column(44); 256]);
    lod.rebuild_selection();
    assert!(lod.active.contains(&fine) && lod.active.contains(&parent));
    let clipped = lod.mesh_version[&parent];
    lod.plan.nodes.set_split(parent, false);
    lod.plan.nodes.retain(|key| key == parent);
    lod.rebuild_selection();
    let uncut = lod.mesh_version[&parent];
    assert!(uncut > clipped);
    let mut meshes = Vec::new();
    lod.accept_mesh(parent, clipped, SectionMesh::default(), false, &mut meshes);
    assert_eq!(meshes.len(), 1, "older mesh can still fill the frame");
    lod.release_removed();
    assert!(lod.removed().is_empty());
    lod.accept_mesh(parent, uncut, SectionMesh::default(), false, &mut meshes);
    lod.release_removed();
    assert_eq!(lod.removed(), [fine]);
}

#[test]
fn leaving_and_returning_cannot_promote_a_running_reduced_sample_to_full() {
    let mut lod = Lod::scheduler_for_test();
    lod.set_reduced_detail(true);
    lod.replan([0, 0], 2, 128, 0, None);
    let key = tile(-1, -1, 0);
    let discarded = tile(0, 0, 0);
    assert!(lod.plan.nodes.contains(&key) && lod.plan.nodes.contains(&discarded));
    lod.pending.extend([key, discarded]);
    lod.set_reduced_detail(false);
    lod.replan([100_000, 100_000], 2, 128, 0, None);
    lod.finish_sample(discarded, vec![column(41); 256]);
    assert!(!lod.restale.contains(&discarded));
    assert!(!lod.ready.contains_key(&discarded));
    lod.replan([0, 0], 2, 128, 0, None);
    lod.finish_sample(key, vec![column(41); 256]);
    assert!(!lod.sampled(key));
    lod.request_samples([0, 0]);
    assert!(lod.pending.contains(&key));
    lod.finish_sample(key, vec![column(91); 256]);
    assert!(lod.sampled(key));
    assert_eq!(lod.ready[&key][0], column(91));
}

#[test]
fn returning_to_full_detail_replaces_cached_and_running_reduced_samples_once() {
    let cached = tile(-1, 0, 4);
    let running = tile(0, 0, 4);
    let queued = tile(2, 0, 4);
    let observed = tile(18, 0, 0);
    let mut lod = Lod::scheduler_for_test();
    lod.set_reduced_detail(true);
    lod.plan.nodes.extend([cached, running, observed, queued]);
    lod.finish_sample(cached, vec![column(40); 256]);
    lod.pending.extend([running, queued]);
    lod.shared
        .jobs
        .lock()
        .unwrap()
        .push_back(Job::Sample(queued));
    let edit = || ReducedColumns::new(Arc::new(std::array::from_fn(|_| column(83))));
    lod.finish_observed((-16, 0), edit());
    lod.finish_observed((18, 0), edit());
    assert_eq!(lod.progress(), (4, 2));
    lod.set_reduced_detail(false);
    lod.finish_sample(running, vec![column(41); 256]); // read before the switch
    assert_eq!(lod.progress(), (4, 1));
    assert_eq!(
        lod.ready[&cached][1],
        column(40),
        "keep the old columns while refreshing"
    );
    lod.request_samples([0, 0]);
    assert_eq!(lod.pending, [cached, running, queued].into_iter().collect());
    assert_eq!(lod.shared.jobs.lock().unwrap().drain(..).count(), 3);
    lod.set_reduced_detail(false); // called every frame
    lod.finish_sample(cached, vec![column(97); 256]);
    lod.finish_sample(running, vec![column(98); 256]);
    lod.finish_sample(queued, vec![column(99); 256]);
    assert_eq!(lod.progress(), (4, 4));
    assert_eq!(
        lod.ready[&cached][0].spans,
        column(83).spans,
        "keep the edit"
    );
    assert_eq!(lod.ready[&cached][1], column(97));
    assert_eq!(lod.ready[&running][0], column(98));
    lod.set_reduced_detail(true); // Full is already adequate for Reduced
    assert_eq!(lod.progress(), (4, 4));
}

fn revisited_air() -> Lod {
    let mut lod = Lod::scheduler_for_test();
    lod.finish_observed(
        (0, 0),
        ReducedColumns::new(Arc::new(std::array::from_fn(|_| Column::default()))),
    );
    lod.replan([0, 0], 2, 32, 0, None);
    lod.cover(Some([(0, 0)].into_iter().collect()));
    lod.publish_cutout_if_ready();
    assert_eq!(lod.take_cutout(), Some([(0, 0)].into_iter().collect()));
    lod
}

#[test]
fn retiring_waits_for_the_last_queued_or_running_observation() {
    let key = (0, 0);
    let fine = tile(0, 0, 0);
    for changed in [false, true] {
        let mut lod = revisited_air();
        let queue = |lod: &mut Lod| lod.queue_observation(Arc::new(Chunk::empty(0, 0)));
        let begin = |lod: &Lod| {
            let job = lod.shared.jobs.lock().unwrap().pop_front();
            assert!(matches!(job, Some(Job::Observe((0, 0)))));
            lod.shared.observed.lock().unwrap().remove(&key).unwrap();
        };
        queue(&mut lod);
        begin(&lod);
        queue(&mut lod);
        queue(&mut lod); // coalesces with the job that has not started
        assert_eq!(lod.observing(), 1);
        lod.cover(Some(FxHashSet::default()));
        lod.prune_retiring();
        assert!(lod.retiring.contains(&key), "older saved terrain won");
        let mut latest = lod.saved[&key].clone();
        lod.finish_observed(key, ReducedColumns::new(latest.clone()));
        begin(&lod);
        assert_eq!(lod.observing(), 0);
        lod.prune_retiring();
        assert!(lod.retiring.contains(&key), "summary still running");
        if changed {
            Arc::make_mut(&mut latest)[7] = column(101);
        }
        lod.finish_observed(key, ReducedColumns::new(latest.clone()));
        lod.prune_retiring();
        assert!(lod.retiring.is_empty());
        assert_eq!(lod.ready[&fine][..], latest[..]);
        lod.publish_cutout_if_ready();
        assert!(lod.take_cutout().is_none());
        lod.accept_mesh(
            fine,
            lod.mesh_version[&fine],
            SectionMesh::default(),
            false,
            &mut Vec::new(),
        );
        lod.publish_cutout_if_ready();
        assert_eq!(lod.take_cutout(), Some(FxHashSet::default()));
    }
}

#[test]
fn edits_after_mesh_acceptance_rearm_only_the_affected_cutout() {
    let mut lod = revisited_air();
    let fine = tile(0, 0, 0);
    lod.cover(Some(FxHashSet::default()));
    lod.prune_retiring();
    let old = lod.mesh_version[&fine];
    lod.accept_mesh(fine, old, SectionMesh::default(), false, &mut Vec::new());
    // The same receive loop can accept a mesh before a changed summary.
    let mut edited = lod.saved[&(0, 0)].clone();
    Arc::make_mut(&mut edited)[7] = column(101);
    lod.finish_observed((0, 0), ReducedColumns::new(edited));
    let latest = lod.mesh_version[&fine];
    assert!(latest > old);
    lod.publish_cutout_if_ready();
    assert!(
        lod.take_cutout().is_none(),
        "released against the empty mesh"
    );
    let other = tile(18, 0, 0);
    lod.active.insert(other);
    lod.mark_mesh(other);
    lod.accept_mesh(fine, latest, SectionMesh::default(), false, &mut Vec::new());
    lod.publish_cutout_if_ready();
    assert_eq!(lod.take_cutout(), Some(FxHashSet::default()));
}

#[test]
fn a_pending_observation_cannot_hold_unrelated_or_departed_terrain() {
    let mut lod = revisited_air();
    lod.queue_observation(Arc::new(Chunk::empty(77, 77)));
    lod.cover(Some(FxHashSet::default()));
    lod.prune_retiring();
    assert!(lod.retiring.is_empty());
    let fine = tile(0, 0, 0);
    lod.accept_mesh(
        fine,
        lod.mesh_version[&fine],
        SectionMesh::default(),
        false,
        &mut Vec::new(),
    );
    lod.publish_cutout_if_ready();
    assert_eq!(lod.take_cutout(), Some(FxHashSet::default()));
    assert!(lod.cutout_accepted.is_empty());

    let mut lod = revisited_air();
    lod.queue_observation(Arc::new(Chunk::empty(0, 0)));
    lod.cover(Some(FxHashSet::default()));
    lod.prune_retiring();
    assert!(lod.retiring.contains(&(0, 0)));
    lod.replan([100_000, 100_000], 2, 32, 0, None);
    lod.prune_retiring();
    assert!(lod.retiring.is_empty());
    assert_eq!(lod.observing(), 1);
}

#[test]
fn a_ready_coarse_leaf_waits_for_the_retiring_chunks_observation() {
    let chunk = (-1, -1);
    for level in [1, 2, 4] {
        let key = tile(-1, -1, level);
        let mut lod = plan(&[key]);
        lod.cover(Some([chunk].into_iter().collect()));
        let clipped = lod.mesh_version[&key];
        lod.accept_mesh(key, clipped, SectionMesh::default(), false, &mut Vec::new());
        lod.publish_cutout_if_ready();
        assert_eq!(lod.take_cutout(), Some([chunk].into_iter().collect()));

        // The server removed the entire column. A previously sampled coarse
        // tile must not bring it back while the worker summarizes the edit.
        lod.queue_observation(Arc::new(Chunk::empty(-1, -1)));
        lod.cover(Some(FxHashSet::default()));
        lod.prune_retiring();
        assert!(
            lod.retiring.contains(&chunk),
            "early handoff at level {level}"
        );
        assert_eq!(lod.mesh_version[&key], clipped);
        let job = lod.shared.jobs.lock().unwrap().pop_front();
        assert!(matches!(job, Some(Job::Observe((-1, -1)))));
        lod.shared.observed.lock().unwrap().remove(&chunk).unwrap();
        lod.prune_retiring();
        assert!(lod.retiring.contains(&chunk));
        lod.finish_observed(
            chunk,
            ReducedColumns::new(Arc::new(std::array::from_fn(|_| Column::default()))),
        );
        lod.prune_retiring();
        assert!(lod.retiring.is_empty());
        assert_eq!(lod.ready[&key][255], Column::default());
        assert_eq!(lod.ready[&key][0], column(40));
        lod.publish_cutout_if_ready();
        assert!(lod.take_cutout().is_none());
        lod.accept_mesh(
            key,
            lod.mesh_version[&key],
            SectionMesh::default(),
            false,
            &mut Vec::new(),
        );
        lod.publish_cutout_if_ready();
        assert_eq!(lod.take_cutout(), Some(FxHashSet::default()));
    }
}

#[test]
fn a_drawn_parent_entering_the_seam_waits_for_all_four_fine_meshes() {
    let parent = tile(2, 0, 1);
    let mut lod = Lod::scheduler_for_test();
    lod.replan([-240, 0], 2, 32, 0, None);
    lod.finish_sample(parent, vec![column(40); 256]);
    lod.accept_mesh(
        parent,
        lod.mesh_version[&parent],
        SectionMesh::default(),
        false,
        &mut Vec::new(),
    );
    assert!(lod.meshed.contains(&parent));
    // Now 64 blocks away. No fresh coarse fallback may be selected
    // this close, but the one already displayed still covers the seam.
    lod.replan([0, 0], 2, 32, 0, None);
    assert!(lod.plan.nodes.split(&parent));
    assert!(!lod.active.contains(&parent));
    assert!(!lod.complete[&parent]);
    for child in parent.children() {
        lod.release_removed();
        assert!(
            lod.removed().is_empty(),
            "removed before sampling {child:?}"
        );
        lod.finish_sample(child, vec![column(41); 256]);
    }
    assert!(lod.complete[&parent]);
    for child in parent.children() {
        lod.release_removed();
        assert!(lod.removed().is_empty(), "removed before meshing {child:?}");
        lod.accept_mesh(
            child,
            lod.mesh_version[&child],
            SectionMesh::default(),
            false,
            &mut Vec::new(),
        );
    }
    lod.release_removed();
    assert_eq!(lod.removed(), [parent]);
}

#[test]
fn a_clipped_parent_refining_before_its_uncut_mesh_preserves_the_near_column() {
    let parent = tile(2, 0, 1);
    let chunk = (4, 0);
    for leaves_range in [true, false] {
        let mut lod = Lod::scheduler_for_test();
        lod.replan([-240, 0], 2, 32, 0, None);
        lod.finish_sample(parent, vec![column(40); 256]);
        lod.cover(Some([chunk].into_iter().collect()));
        lod.accept_mesh(
            parent,
            lod.mesh_version[&parent],
            SectionMesh::default(),
            false,
            &mut Vec::new(),
        );
        lod.publish_cutout_if_ready();
        assert_eq!(lod.take_cutout(), Some([chunk].into_iter().collect()));

        lod.cover(Some(FxHashSet::default()));
        lod.prune_retiring();
        assert!(lod.cutout_waiting.contains(&parent));
        // Before the uncut mesh arrives, the camera returns to the seam.
        // Keeping the old parent alone cannot fill the column it left out.
        lod.replan([0, 0], 2, 32, 0, None);
        lod.publish_cutout_if_ready();
        assert!(lod.take_cutout().is_none(), "no child has arrived");
        if leaves_range {
            lod.replan([100_000, 100_000], 2, 32, 0, None);
        } else {
            for child in parent.children() {
                lod.finish_sample(child, vec![column(41); 256]);
            }
            // Accept the tile with the old cutout last.
            for child in parent.children().into_iter().rev() {
                lod.publish_cutout_if_ready();
                assert!(lod.take_cutout().is_none(), "unfilled near column");
                lod.accept_mesh(
                    child,
                    lod.mesh_version[&child],
                    SectionMesh::default(),
                    false,
                    &mut Vec::new(),
                );
            }
        }
        lod.publish_cutout_if_ready();
        assert_eq!(lod.take_cutout(), Some(FxHashSet::default()));
    }
}

#[test]
fn deleting_an_observed_build_on_a_late_tile_redraws_its_shared_edge() {
    for level in 0..=4 {
        let mut lod = Lod::scheduler_for_test();
        let key = tile(-1, -1, level);
        let east = tile(0, -1, level);
        // Both seed tiles arrive after the observation. The last block
        // column of the build touches the east tile at every resolution.
        let build = Arc::new(std::array::from_fn(|_| column(95)));
        lod.finish_observed((-1, -1), ReducedColumns::new(build.clone()));
        for k in [key, east] {
            lod.plan.nodes.insert(k);
            lod.finish_sample(k, vec![Column::default(); 256]);
        }
        let old = lod.snapshot();
        let before = contents(&old, east);
        assert_eq!(contents(&old, key).0[255].spans[0].max, 95);
        assert_eq!(before.1[0].last().unwrap().3.spans[0].max, 95);
        lod.dirty.clear();
        lod.finish_observed((-1, -1), ReducedColumns::new(build));
        assert!(lod.dirty.is_empty(), "unchanged observation");
        lod.finish_observed(
            (-1, -1),
            ReducedColumns::new(Arc::new(std::array::from_fn(|_| Column::default()))),
        );
        let new = lod.snapshot();
        assert!(contents(&new, key).0[255].spans.is_empty());
        assert!(contents(&new, east).1[0].last().unwrap().3.spans.is_empty());
        assert_eq!(contents(&old, east), before, "worker input changed");
        for k in [key, east] {
            assert!(lod.dirty.contains_key(&k), "stale mesh at {k:?}");
        }
    }
}

#[test]
fn a_late_fine_tile_and_the_aiming_ray_agree_on_the_observed_build() {
    let mut lod = Lod::scheduler_for_test();
    let key = tile(-1, -1, 0);
    let build = Arc::new(std::array::from_fn(|_| column(95)));
    lod.finish_observed((-1, -1), ReducedColumns::new(build));
    lod.plan.nodes.insert(key);
    lod.finish_sample(key, vec![column(40); 256]);
    assert_eq!(contents(&lod.snapshot(), key).0[255], column(95));
    assert_eq!(lod.ground(-1, -1), Some((95, BlockStateId(1))));
}

#[test]
fn an_older_mesh_cannot_replace_a_build_after_leaving_and_returning() {
    let mut lod = Lod::scheduler_for_test();
    let key = tile(-1, -1, 0);
    let dispatch = |lod: &mut Lod, height| {
        lod.finish_sample(key, vec![column(height); 256]);
        lod.dispatch_meshes([0, 0]);
        let job = lod.shared.mesh_jobs.lock().unwrap().pop().unwrap().job;
        assert_eq!(contents(&job.snapshot, key).0[255], column(height));
        job
    };
    let mut meshes = Vec::new();
    let finish = |lod: &mut Lod, job: MeshJob, meshes: &mut Vec<_>| {
        lod.accept_mesh(
            key,
            job.version,
            SectionMesh::default(),
            job.canceled.load(Ordering::Acquire),
            meshes,
        );
    };
    lod.replan([0, 0], 2, 32, 0, None);
    let old = dispatch(&mut lod, 40);
    let edited = dispatch(&mut lod, 95);
    let owner = Arc::downgrade(&old.snapshot.nodes);
    assert!(std::ptr::eq(&*lod.plan.nodes, &*old.snapshot.nodes));
    assert!(Arc::ptr_eq(&old.snapshot.nodes, &edited.snapshot.nodes));
    assert_eq!(contents(&old.snapshot, key).0[255], column(40));
    finish(&mut lod, edited, &mut meshes);
    assert_eq!(meshes.len(), 1);
    meshes.clear();
    lod.replan([100_000, 100_000], 2, 32, 0, None);
    lod.replan([0, 0], 2, 32, 0, None);
    let current = dispatch(&mut lod, 100);
    assert!(!Arc::ptr_eq(&current.snapshot.nodes, &old.snapshot.nodes));
    finish(&mut lod, old, &mut meshes);
    assert!(owner.upgrade().is_none(), "retained the old view");
    assert!(meshes.is_empty(), "stale mesh returned to the renderer");
    finish(&mut lod, current, &mut meshes);
    assert_eq!(meshes.len(), 1);
}

#[test]
fn a_late_tile_keeps_the_observed_footprint_after_summary_eviction() {
    for level in 0..=4 {
        let key = tile(-1, -1, level);
        let mut lod = Lod::scheduler_for_test();
        let build = Arc::new(std::array::from_fn(|_| column(95)));
        lod.finish_observed((-1, -1), ReducedColumns::new(build));
        lod.plan.nodes.insert(key);
        lod.finish_sample(key, vec![Column::default(); 256]);
        let air = Arc::new(std::array::from_fn(|_| Column::default()));
        for i in 0..MAX_SAVED {
            lod.finish_observed((i as i32, 7), ReducedColumns::new(air.clone()));
        }
        assert!(!lod.saved.contains_key(&(-1, -1)));
        let columns = contents(&lod.snapshot(), key).0;
        let side = CELLS >> key.level;
        for (i, col) in columns.iter().enumerate() {
            let built = i % CELLS >= CELLS - side && i / CELLS >= CELLS - side;
            assert_eq!(
                col.spans.last().map(|s| s.max),
                built.then_some(95),
                "{key:?} cell {i}"
            );
        }
    }
}

#[test]
fn aiming_across_a_coarse_cell_uses_the_build_and_the_air_beside_it() {
    for level in 1..=4 {
        let mut lod = Lod::scheduler_for_test();
        let key = tile(-1, -1, level);
        let mut seen = std::array::from_fn(|_| Column::default());
        seen[255] = column(95);
        lod.finish_observed((-1, -1), ReducedColumns::new(Arc::new(seen)));
        lod.plan.nodes.insert(key);
        lod.finish_sample(key, vec![column(40); 256]);
        assert_eq!(contents(&lod.snapshot(), key).0[255].spans[0].max, 95);
        assert_eq!(lod.ground(-1, -1), Some((95, BlockStateId(1))));
        assert_eq!(lod.ground(-2, -1), None);
        assert_eq!(lod.ground(-17, -1), Some((40, BlockStateId(1))));
    }
}

#[test]
fn side_updates_match_wide_block_intervals_at_and_between_world_corners() {
    fn bounds(key: TileKey) -> [i64; 4] {
        let size = 16i64 << key.level;
        let x = i64::from(key.x) * size;
        let z = i64::from(key.z) * size;
        [x, z, x + size, z + size]
    }
    for level in 0..=MAX_LEVEL {
        let low = i32::MIN >> (4 + level);
        let high = i32::MAX >> (4 + level);
        for (x, dx) in [(low, 1), (high, -1), (-3, 1), (0, -1), (2, -1)] {
            for (z, dz) in [(low, 1), (high, -1), (-2, 1), (-1, 1), (3, -1)] {
                let changed = tile(x, z, level);
                let mut lod = Lod::scheduler_for_test();
                // Include a diagonal, fallback parents, finer side tiles
                // and decoys beyond the near face and across the world.
                let mut add = |mut node: TileKey| {
                    lod.active.insert(node);
                    lod.plan.nodes.insert(node);
                    while node.level < MAX_LEVEL {
                        node = node.parent();
                        lod.plan.nodes.set_split(node, true);
                    }
                };
                for key in [
                    tile(x + dx, z, level),
                    tile(x, z + dz, level),
                    tile(x + dx, z + dz, level),
                    tile(x + 2 * dx, z, level),
                    tile(x, z + 2 * dz, level),
                    tile(!x, z, level),
                    tile(x, !z, level),
                ] {
                    add(key);
                    if level > 0 {
                        for child in key.children() {
                            add(child);
                        }
                    }
                }
                let [x, z, end_x, end_z] = bounds(changed);
                let mut visits = Vec::new();
                for &key in &lod.active {
                    let [u, v, end_u, end_v] = bounds(key);
                    let (side, boundary, along) = if z < end_v && v < end_z && x == end_u {
                        (0, x, v)
                    } else if z < end_v && v < end_z && u == end_x {
                        (1, u, v)
                    } else if x < end_u && u < end_x && z == end_v {
                        (2, z, u)
                    } else if x < end_u && u < end_x && v == end_z {
                        (3, v, u)
                    } else {
                        continue;
                    };
                    // Each aligned ancestor issues another version, in
                    // face order with parents before their children.
                    for ancestor in level..=MAX_LEVEL {
                        if boundary % (16i64 << ancestor) == 0 {
                            visits.push((ancestor, side, along, std::cmp::Reverse(key.level), key));
                        }
                    }
                }
                visits.sort_unstable();
                let mut expected = FxHashMap::default();
                let mut version = lod.next_version;
                for (_, _, _, _, key) in visits {
                    expected.insert(key, version);
                    version += 1;
                }
                lod.mark_side_neighbors_of(changed);
                assert_eq!(lod.next_version, version, "{changed:?}");
                assert_eq!(lod.dirty, expected, "{changed:?}");
                assert_eq!(lod.unmeshed.len(), expected.len());
                assert!(expected.keys().all(|key| lod.unmeshed.contains(key)));
            }
        }
    }
}

#[test]
fn a_surviving_mesh_tracks_pending_edges_after_growing_or_shrinking_the_view() {
    for (key, from, start, to, end, east) in [
        (tile(0, 0, 0), [-10, 0], 1, [-10, 0], 2, true),
        (tile(0, 0, 0), [-10, 0], 2, [-10, 0], 1, false),
        // The departing eastern leaf is coarser than the new root grid.
        (tile(-1, 0, 0), [-256, 8], 32, [-19, 8], 1, false),
    ] {
        let mut lod = Lod::scheduler_for_test();
        let take = |lod: &mut Lod, camera| {
            lod.dispatch_meshes(camera);
            let job = lod.shared.mesh_jobs.lock().unwrap().pop().unwrap().job;
            assert_eq!(job.key, key);
            job
        };
        let unknown = |job: &MeshJob, pending| {
            let input = job.snapshot.mesh_input(key, Vec::new());
            assert_eq!(input.neighbors[1].len(), 16);
            assert!(
                input.neighbors[1]
                    .iter()
                    .all(|edge| edge.unknown == pending)
            );
        };
        lod.replan(from, 0, start, 0, None);
        lod.finish_sample(key, vec![column(40); 256]);
        let old = take(&mut lod, from);
        unknown(&old, !east);
        lod.replan(to, 0, end, 0, None);
        assert!(lod.active.contains(&key));
        assert!(lod.unmeshed.contains(&key));
        assert!(lod.dirty.get(&key).is_some_and(|v| *v > old.version));
        let fresh = take(&mut lod, to);
        unknown(&old, !east);
        unknown(&fresh, east);
        let version = fresh.version;
        let mut meshes = Vec::new();
        for job in [fresh, old] {
            lod.accept_mesh(key, job.version, SectionMesh::default(), false, &mut meshes);
        }
        assert_eq!(meshes.len(), 1);
        assert_eq!(lod.shown_version[&key], version);
        assert!(!lod.unmeshed.contains(&key));
        lod.replan(to, 0, end, 0, None);
        assert!(lod.dirty.is_empty());
    }
}

#[test]
fn losing_a_fallback_above_the_new_roots_remeshes_surviving_descendants() {
    let mut lod = Lod::scheduler_for_test();
    let coarse = tile(-1, 0, 10);
    let fine = tile(-5, 8, 3);
    lod.replan([480, -384], 2, 555, 0, None);
    lod.finish_sample(coarse, vec![column(22); 256]);
    lod.finish_sample(fine, vec![column(95); 256]);
    assert!(lod.active.contains(&coarse) && lod.active.contains(&fine));
    let before = lod.snapshot();
    let version = lod.mesh_version[&fine];
    lod.replan([463, 541], 2, 185, 32, None);
    assert!(!lod.active.contains(&coarse));
    assert!(lod.active.contains(&fine));
    assert!(lod.dirty[&fine] > version);
    let after = lod.snapshot();
    for (view, pending) in [(&before, false), (&after, true)] {
        let input = view.mesh_input(fine, Vec::new());
        for side in input.neighbors {
            assert!(!side.is_empty());
            assert!(side.iter().all(|edge| edge.unknown == pending));
        }
    }
}

#[test]
fn a_refresh_at_a_world_corner_tracks_the_right_requests_and_retries() {
    let (low, high) = (i32::MIN >> 4, i32::MAX >> 4);
    let edge = |c| if c == low { i32::MIN } else { i32::MAX - 1 };
    for (x, z) in [(low, high), (high, low), (high, high), (low, low)] {
        let (a, b) = (edge(x), edge(z));
        let patch = [a, b, a + 1, b + 1];
        for count in [8, 127, 128, 129] {
            let mut lod = Lod::scheduler_for_test();
            let fine = tile(x, z, 0);
            let near = tile(x >> 1, z >> 1, 1);
            let root = tile(x >> MAX_LEVEL, z >> MAX_LEVEL, MAX_LEVEL);
            let far = tile(!x, !z, 0);
            lod.covered.insert((x, z));
            lod.ready.insert(fine, Arc::new(vec![column(1); 256]));
            lod.detail_masks.insert(fine, [u64::MAX; 4]);
            lod.pending.extend([fine, near, root, far]);
            for key in [near, root, far] {
                lod.retry.insert(key, std::time::Instant::now());
            }
            for i in 8..count {
                lod.pending.insert(tile(i, -i, 0));
            }
            let asked = lod.refreshes;
            lod.refresh(patch, (1, 16));
            assert!(lod.wanted_stale);
            assert_eq!(lod.stale, [near].into_iter().collect());
            assert_eq!(lod.restale, lod.stale);
            assert!(!lod.retry.contains_key(&near));
            assert!(lod.retry.contains_key(&root) && lod.retry.contains_key(&far));
            assert_eq!(lod.detail_masks[&fine], [u64::MAX; 4]);
            assert!(lod.refreshed_since((x, z), asked));
            let next = |c| if c == low { c + 1 } else { c - 1 };
            assert!(lod.refreshed_since((next(x), next(z)), asked));
            assert!(!lod.refreshed_since((!x, !z), asked));
            let after = lod.refreshes;
            lod.refresh([a, b, a, b + 1], (1, i32::MAX));
            assert_eq!(lod.refreshes, after);
            lod.refresh(patch, (17, i32::MAX));
            assert!(lod.stale.contains(&root) && lod.restale.contains(&root));
            assert!(!lod.retry.contains_key(&root));
            assert!(lod.refreshed_since((x, z), after));
            assert!(!lod.refreshed_since((x, z), lod.refreshes));
        }
    }
}

#[test]
fn detail_after_refresh_matches_a_wide_per_cell_scan_at_every_level() {
    for level in 0..=MAX_LEVEL {
        let step = 1i64 << level;
        let lo = i32::MIN >> (level + 4);
        let hi = i32::MAX >> (level + 4);
        for (x, z) in [(lo, hi), (hi, lo), (-1, 0), (0, -1)] {
            let key = tile(x, z, level);
            let ox = i64::from(x) * 16 * step;
            let oz = i64::from(z) * 16 * step;
            let clip = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
            let area = [
                clip(ox + 3 * step - 17),
                clip(oz + step + 1),
                clip(ox + 12 * step + 16),
                clip(oz + 16 * step),
            ];
            let [x0, z0, x1, z1] = area.map(i64::from);
            let mask = [0x55aa_aba0_8a89_fadf, u64::MAX, 0, 0xfedc_ba98_7654_3210];
            let saved = |(cx, cz): (i32, i32)| (cx ^ cz) & 3 == 1;
            let mut actual = mask;
            forget_detail(key, area, &mut actual, saved);
            for i in 0..256 {
                let chunk = |origin: i64, n: usize| (origin + n as i64 * step).div_euclid(16);
                let (cx, cz) = (chunk(ox, i % 16), chunk(oz, i / 16));
                let touched =
                    cx * 16 < x1 && (cx + 1) * 16 > x0 && cz * 16 < z1 && (cz + 1) * 16 > z0;
                let keep = !touched || saved((cx as i32, cz as i32));
                let bit = 1u64 << (i % 64);
                assert_eq!(
                    actual[i / 64] & bit != 0,
                    keep && mask[i / 64] & bit != 0,
                    "{key:?}, cell {i}"
                );
            }
        }
    }
}

#[test]
fn only_tiles_reached_by_the_sample_skirt_are_retried_at_the_requested_width() {
    // The changed block is just close enough for a sample at the
    // preceding tile's corner to read it. Include a coarse cell whose
    // depth reads farther than the one-block skirt around a chunk.
    for level in [0, 4, 5, MAX_LEVEL] {
        let width = 1 << level;
        let margin = if level <= 4 { 1 } else { width };
        let start = 16 * width + margin - 1;
        let area = [start, start, start + 1, start + 1];
        for extra in [0, 256] {
            let mut lod = Lod::scheduler_for_test();
            for x in -1..=2 {
                for z in -1..=2 {
                    lod.pending.insert(tile(x, z, level));
                }
            }
            for x in 4..4 + extra {
                lod.pending.insert(tile(x, 1, 0));
            }
            lod.refresh(area, (width, width));
            let touched = [
                tile(0, 0, level),
                tile(0, 1, level),
                tile(1, 0, level),
                tile(1, 1, level),
            ];
            assert_eq!(lod.stale, touched.into_iter().collect());
            assert_eq!(lod.restale, lod.stale);
        }
    }
}

#[test]
fn seen_fine_detail_and_requests_after_the_last_matching_refresh_survive() {
    let mut mask = [u64::MAX; 4];
    forget_detail(tile(0, 0, 0), [0, 0, 1, 1], &mut mask, |chunk| {
        chunk == (0, 0)
    });
    assert_eq!(mask, [u64::MAX; 4]);
    let mut lod = Lod::scheduler_for_test();
    lod.refresh([0, 0, 1, 1], (1, 16));
    let asked = lod.refreshes;
    for _ in 0..MAX_REFRESHED {
        lod.refresh([2048, 2048, 2064, 2064], (1, 16));
        assert!(!lod.refreshed_since((0, 0), asked));
    }
    assert!(lod.refreshed_since((-100, -100), 0));
    assert!(!lod.refreshed_since((-100, -100), asked));
}
