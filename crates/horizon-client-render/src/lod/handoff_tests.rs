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
            lod.plan.split.insert(node);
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

fn contents(
    snapshot: &Snapshot,
    key: TileKey,
) -> (Vec<Column>, [Vec<(i32, i32, bool, Column)>; 4]) {
    let input = snapshot.mesh_input(key, Vec::new());
    let columns = input.columns().into_iter().cloned().collect();
    let edges = input.neighbors.map(|edge| {
        edge.into_iter()
            .map(|e| (e.start, e.end, e.unknown, e.column.get().clone()))
            .collect()
    });
    (columns, edges)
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

#[test]
fn coarsening_a_retiring_column_waits_for_the_new_ancestor_revision() {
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
    lod.pending.insert(parent);
    lod.rebuild_selection();
    lod.release_removed();
    lod.publish_cutout_if_ready();
    assert!(lod.take_cutout().is_none());
    assert!(lod.removed().is_empty());
    assert!(lod.cutout_waiting.contains(&parent));
    lod.finish_sample(parent, vec![column(40); 256]);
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
        lod.release_removed();
        assert!(lod.removed().is_empty());
        lod.publish_cutout_if_ready();
        assert!(lod.take_cutout().is_none());
    }
    lod.accept_mesh(parent, latest, SectionMesh::default(), false, &mut meshes);
    lod.publish_cutout_if_ready();
    assert_eq!(lod.take_cutout(), Some(FxHashSet::default()));
    lod.release_removed();
    assert_eq!(lod.removed(), [fine]);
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

#[test]
fn reduced_work_stays_superseded_across_a_round_trip() {
    let mut lod = Lod::scheduler_for_test();
    let key = tile(0, 0, 0);
    lod.set_reduced_detail(true);
    lod.plan.nodes.insert(key);
    lod.pending.insert(key);
    lod.set_reduced_detail(false);
    lod.replan([100_000, 0], 0, 1, 0, None);
    assert!(!lod.plan.nodes.contains(&key));
    assert!(lod.restale.contains(&key));
    lod.plan.nodes.insert(key);
    lod.finish_sample(key, vec![column(41); 256]);
    assert!(lod.stale.contains(&key));
    assert!(!lod.restale.contains(&key));
    lod.finish_sample(key, vec![column(83); 256]);
    assert!(!lod.stale.contains(&key));
}
