//! The send pass in two steps (what each entity sends, then what each client is given), and the
//! tick's changes given as ranges of bounded shared chunks (`Body::Run`) instead of a body for
//! each packet: a client tracking consecutive entities is queued one run per chunk it spans,
//! in the entities' order, as it was queued a body for each packet.

use super::*;
use crate::lan::Body;
use crate::lan::body::{Run, RunBuf, RunBuilder, RunMark};
use std::sync::Arc;

const SEND_BATCH: usize = 4096;
type Recipient<'a, 'v> = (&'a mut Viewer<'v>, &'a [u8], Vec<Head>);

type Span = [(RunMark, RunMark); 2];

enum Pairing {
    Bodies(Bodies),
    /// All viewers are new. The pairing is already in the update stream.
    First,
    /// Other viewers already have the base. Index the separate introduction
    /// stream only on such rows so ordinary ticks need no extra span storage.
    Late(usize),
}

struct Batch {
    updates: Chunks,
    introductions: Chunks,
    late: Vec<Span>,
}

/// One entity's part of the tick: its changes and its pairing, encoded.
pub(super) struct Made<'s> {
    index: usize,
    state: &'s mut ServerEntity,
    changes: Bodies,
    pairing: Option<Pairing>,
    synced: bool,
    /// Any client tracks it / sees it this tick (from the flags): narrower than
    /// `active`, which also holds entities with a change to advance their state
    /// by but nobody to send it to. Untracked and unseen entities are not encoded.
    tracked: bool,
    sees: bool,
    /// The exact head yaw its changes carried as a byte (`RotateHead`), for a
    /// client that negotiated the head rotation channel.
    head: Option<f32>,
    /// Its changes' packets in the run chunks (marks in the Horizon and vanilla
    /// builders), set when the chunks are built.
    span: Span,
}

/// The tick's changes back to back, once for the clients of Horizon and once for the others,
/// in bounded shared chunks. A builder is filled only when a client of its kind is being sent to.
struct Chunks {
    horizon: RunBuilder,
    vanilla: RunBuilder,
    any_horizon: bool,
    any_vanilla: bool,
    /// Where [`Self::encode`] writes each packet before it is copied into the chunks.
    packet: Vec<u8>,
}

struct WriteChanges<'a> {
    chunks: &'a mut Chunks,
    entity: i32,
    head: bool,
    reuse: Option<Vec<(u8, i32, Value)>>,
}
impl Extend<play::Clientbound> for WriteChanges<'_> {
    fn extend<I: IntoIterator<Item = play::Clientbound>>(&mut self, it: I) {
        for p in it {
            self.push(p);
        }
    }
}
impl Changes for WriteChanges<'_> {
    #[inline]
    fn push(&mut self, p: play::Clientbound) {
        self.chunks.changes(std::slice::from_ref(&p));
        match p {
            play::Clientbound::SetEntityData(d) => self.reuse = Some(d.values),
            play::Clientbound::RotateHead(h) if h.id == self.entity => self.head = true,
            _ => {}
        }
    }
}

impl Chunks {
    /// A single-protocol pass with no pairings. Movement and counters
    /// carry neither NBT nor mod-specific data. Write those packets with
    /// their regular codecs straight into the current run.
    #[inline]
    fn changes(&mut self, packets: &[play::Clientbound]) {
        use horizon_protocol::buf::{Codec, Writer};
        let runs = if self.any_horizon {
            &mut self.horizon
        } else {
            &mut self.vanilla
        };
        let mut w = Writer::new();
        for p in packets {
            macro_rules! write {
                ($t:ty,$body:expr) => {
                    runs.write_packet(|data| {
                        std::mem::swap(data, &mut w.data);
                        w.varint(p.id());
                        <$t as Codec<$t>>::write($body, &mut w);
                        std::mem::swap(data, &mut w.data);
                    })
                };
            }
            match p {
                play::Clientbound::MoveEntityPos(m) => write!(MoveEntityPos, m),
                play::Clientbound::SetEntityMotion(m) => write!(SetEntityMotion, m),
                play::Clientbound::SetEntityData(d)
                    if matches!(&d.values[..], [(8, serializer::INT, Value::Int(_))]) =>
                {
                    write!(SetEntityData, d)
                }
                _ => {
                    if self.any_vanilla
                        && let play::Clientbound::SetEntityData(d) = p
                        && names_horizon_data(d)
                    {
                        if let Some(body) = vanilla_metadata(d) {
                            runs.push(&body);
                        }
                    } else {
                        p.encode_into(&mut self.packet);
                        runs.push(&self.packet);
                    }
                }
            }
        }
    }

    fn finish(self) -> [Vec<Arc<RunBuf>>; 2] {
        [self.horizon.finish(), self.vanilla.finish()]
    }

    fn mark(&self) -> (RunMark, RunMark) {
        (self.horizon.mark(), self.vanilla.mark())
    }

    fn since(&self, (horizon, vanilla): (RunMark, RunMark)) -> Span {
        [
            (horizon, self.horizon.mark()),
            (vanilla, self.vanilla.mark()),
        ]
    }

    /// Adds an entity's encoded changes; returns where they are.
    fn push(&mut self, changes: &Bodies) -> Span {
        let from = self.mark();
        if self.any_horizon {
            for b in &changes.all {
                self.horizon.push(b);
            }
        }
        if self.any_vanilla {
            for b in changes.vanilla.as_ref().unwrap_or(&changes.all) {
                self.vanilla.push(b);
            }
        }
        self.since(from)
    }

    /// [`Self::push`] of `Bodies::encode(packets)`, without a body of its own for each packet.
    fn encode(&mut self, packets: &[play::Clientbound]) -> Span {
        let from = self.mark();
        for p in packets {
            p.encode_into(&mut self.packet);
            if self.any_horizon {
                self.horizon.push(&self.packet);
            }
            if self.any_vanilla {
                match p {
                    play::Clientbound::SetEntityData(data) if names_horizon_data(data) => {
                        if let Some(body) = vanilla_metadata(data) {
                            self.vanilla.push(&body);
                        }
                    }
                    _ => self.vanilla.push(&self.packet),
                }
            }
        }
        self.since(from)
    }
}

/// An empty `Vec` of one lifetime's `Made` as another's, keeping the allocation (the same layout
/// is collected in place), so a pass's scratch outlives the borrows it held.
fn recycle<A, B>(mut v: Vec<A>) -> Vec<B> {
    v.clear();
    v.into_iter().filter_map(|_| None).collect()
}

impl Entities {
    /// Whether the tick's changes go out as ranges of shared chunks.
    pub(super) fn send_runs(&self) -> bool {
        #[cfg(test)]
        {
            !self.runs_off
        }
        #[cfg(not(test))]
        {
            true
        }
    }

    /// [`Self::send_two_phase`] on several threads, a body for each packet (the send benchmark).
    #[cfg(test)]
    pub(super) fn send_on_threads(
        &mut self,
        entities: &[&EntityState],
        riding: &Riding,
        viewers: &mut [Viewer],
        active: &[usize],
    ) {
        self.send_two_phase(entities, riding, viewers, active, true, false);
    }

    /// `parallel`: on several threads. `runs`: what a client tracks of the tick's changes is
    /// given as ranges of shared chunks built once for all (`Body::Run`, bounded by
    /// `body::RUN_MAX_BYTES` a chunk), not one body for each packet.
    pub(super) fn send_two_phase(
        &mut self,
        entities: &[&EntityState],
        riding: &Riding,
        viewers: &mut [Viewer],
        active: &[usize],
        parallel: bool,
        runs: bool,
    ) {
        let mut wanted = std::mem::take(&mut self.wanted_scratch);
        let mut made: Vec<Made> = recycle(std::mem::take(&mut self.made_scratch));
        let Self {
            states,
            pairs,
            is_moved,
            synced: synced_ranges,
            flags,
            joined,
            deferred_first,
            ..
        } = self;
        // A single writer per run can put changes directly into its chunks.
        // A client viewing from another level is still given a body for each packet.
        let direct = runs && !parallel && viewers.iter().all(|v| v.sources.is_none());
        // One pass over each client's flags in index order (they are read in lanes), not a
        // lookup of every active entity in every client's flags.
        let requests = if let [only] = flags.as_slice() {
            only.as_slice()
        } else {
            wanted.clear();
            wanted.resize(states_len(flags), 0);
            for viewer in flags.iter() {
                for (all, flag) in wanted.iter_mut().zip(viewer) {
                    *all |= *flag;
                }
            }
            wanted.as_slice()
        };
        let (pairs, is_moved, synced_ranges) = (&*pairs, &*is_moved, &*synced_ranges);
        let (joined, deferred_first) = (&*joined, &*deferred_first);
        let advance = |index: usize,
                       s: &mut ServerEntity,
                       e: &EntityState,
                       packets: &mut Vec<play::Clientbound>,
                       meta: &mut Vec<(u8, i32, Value)>| {
            // Changes have already been encoded for all viewers. A
            // changing fuse ends with SetEntityData on every tick.
            // Recycle that buffer within this lane, never across frames.
            if let Some(play::Clientbound::SetEntityData(data)) = packets.last_mut() {
                *meta = std::mem::take(&mut data.values);
            }
            packets.clear();
            // As in `send_in_order`: paired as it joined, its first changes go out with
            // the pairing; an idle one sends only its leash.
            let synced = s.added
                && e.kind != "minecraft:player"
                && !s.arrow
                && !Self::deferred_first(s, e)
                && synced_ranges
                    .iter()
                    .any(|&(after, through)| e.id > after && e.id <= through);
            let before = synced.then(|| s.last_sent());
            if !s.added || synced {
                if e.idle && !is_moved[index] && !e.needs_sync {
                    s.send_leash(e, packets);
                } else {
                    s.send_changes(
                        deferred_first.get(&e.id).unwrap_or(e),
                        riding,
                        packets,
                        meta,
                    );
                }
            }
            s.added = false;
            // The exact head yaw the byte-sized updates carry this tick.
            let head = packets.iter().find_map(|p| match p {
                play::Clientbound::RotateHead(h) if h.id == e.id => Some(e.head_yaw),
                _ => None,
            });
            (synced, before, head)
        };
        let batch_lanes = if direct && active.len() >= SEND_BATCH * 2 {
            crate::parallel::helper_lanes().min(4)
        } else {
            1
        };
        let window = SEND_BATCH * batch_lanes;

        // A viewer with no new pairs receives every packet we encode: there
        // are no gaps in these chunks. Avoid a body list and two protocol
        // spans for each entity. Keep the same batch and chunk boundaries.
        if direct
            && active.len() >= 512
            && let [only] = viewers
            && active
                .iter()
                .all(|&i| requests[i] & SEES == 0 || requests[i] & TRACKS != 0)
        {
            let horizon = only.horizon;
            let head_sync = only.head_sync;
            let mut heads = Vec::<Head>::new();
            let mut pending: Vec<(usize, &mut ServerEntity)> =
                Vec::with_capacity(active.len().min(window));
            let mut flush = |pending: &mut Vec<(usize, &mut ServerEntity)>| {
                let mut batches: Vec<_> = pending
                    .chunks_mut(SEND_BATCH)
                    .map(|rows| {
                        (
                            rows,
                            Chunks {
                                horizon: RunBuilder::default(),
                                vanilla: RunBuilder::default(),
                                any_horizon: horizon,
                                any_vanilla: !horizon,
                                packet: Vec::new(),
                            },
                            Vec::<Head>::new(),
                        )
                    })
                    .collect();
                crate::parallel::par_chunks_mut_on(&mut batches, 1, batch_lanes, |group| {
                    for (rows, chunks, yaws) in group {
                        let mut packets = Vec::new();
                        let mut meta = Vec::new();
                        for (index, state) in rows.iter_mut() {
                            let i = *index;
                            let e = entities[i];
                            if requests[i] & TRACKS != 0 && !state.added && !e.idle {
                                let mut write = WriteChanges {
                                    chunks,
                                    entity: e.id,
                                    head: false,
                                    reuse: None,
                                };
                                state.send_changes(
                                    deferred_first.get(&e.id).unwrap_or(e),
                                    riding,
                                    &mut write,
                                    &mut meta,
                                );
                                if let Some(reuse) = write.reuse {
                                    meta = reuse;
                                }
                                if head_sync && write.head {
                                    yaws.push(Head {
                                        id: e.id,
                                        yaw: e.head_yaw,
                                    });
                                }
                            } else {
                                let (_, _, head) = advance(i, state, e, &mut packets, &mut meta);
                                if requests[i] & TRACKS != 0 {
                                    chunks.changes(&packets);
                                    if head_sync && let Some(yaw) = head {
                                        yaws.push(Head { id: e.id, yaw });
                                    }
                                }
                            }
                        }
                    }
                });
                for (_, chunks, yaws) in batches {
                    let [h, v] = chunks.finish();
                    for buf in if horizon { h } else { v } {
                        only.out.push(Run::new(&buf, 0, buf.mark()).into_body());
                    }
                    heads.extend(yaws);
                }
                pending.clear();
            };
            states.for_indices_mut(active, |index, state| {
                pending.push((index, state));
                if pending.len() == window {
                    flush(&mut pending);
                }
            });
            if !pending.is_empty() {
                flush(&mut pending);
            }
            for chunk in heads.chunks(horizon_protocol::head_rotation_sync::MAX_HEADS) {
                only.out.extend(head_sync_body(chunk.to_vec()));
            }
            self.wanted_scratch = wanted;
            self.made_scratch = recycle(made);
            return;
        }
        let phase_one = |part: &mut [Made], mut direct: Option<&mut Batch>| {
            let mut packets = Vec::new();
            let mut meta = Vec::new();
            let dense = part.len() >= 256;
            for m in part {
                let (s, e) = (&mut *m.state, entities[m.index]);
                let (synced, before, head) = advance(m.index, s, e, &mut packets, &mut meta);
                m.synced = synced;
                m.head = head;
                // A new viewer needs the base at last_sent, not this tick's
                // relative updates. Keep each stream contiguous even on late
                // joins, when other viewers still need the updates.
                if m.sees
                    && pairs[m.index]
                    && !e.bare
                    && dense
                    && e.tnt_data.is_some()
                    && !s.general
                    && let (Some(batch), Some(kind)) = (direct.as_deref_mut(), s.kind)
                {
                    if m.tracked {
                        m.span = batch.updates.encode(&packets);
                    }
                    if !m.synced {
                        packets.clear();
                    }
                    let changes = packets.len();
                    let pairing_state = joined.get(&e.id).unwrap_or(e);
                    let at = before.unwrap_or_else(|| s.last_sent());
                    s.pairing(pairing_state, at, kind, riding, &mut packets);
                    packets.rotate_left(changes);
                    m.pairing = Some(if m.tracked {
                        let index = batch.late.len();
                        batch.late.push(batch.introductions.encode(&packets));
                        Pairing::Late(index)
                    } else {
                        m.span = batch.updates.encode(&packets);
                        Pairing::First
                    });
                    continue;
                }
                // The state advanced above whatever anybody is sent; the packets are
                // encoded only for a client that gets them (tracking, or seeing a
                // synced entity's first changes).
                if m.tracked || (m.sees && m.synced) {
                    match direct.as_deref_mut().map(|b| &mut b.updates) {
                        // Only tracking clients read them, and they read the chunks.
                        Some(chunks) if !m.synced => m.span = chunks.encode(&packets),
                        direct => {
                            m.changes.encode(&packets);
                            if let Some(chunks) = direct {
                                m.span = chunks.push(&m.changes);
                            }
                        }
                    }
                }
                if m.sees && pairs[m.index] && !e.bare {
                    let pairing_state = if s.general {
                        e
                    } else {
                        joined.get(&e.id).unwrap_or(e)
                    };
                    let at = before.unwrap_or_else(|| s.last_sent());
                    m.pairing = s
                        .pairing_bodies(pairing_state, at, riding, &mut packets)
                        .map(Pairing::Bodies);
                }
            }
        };
        let lanes = crate::parallel::worker_lanes();
        let any_horizon = viewers.iter().any(|v| v.horizon);
        let any_vanilla = viewers.iter().any(|v| !v.horizon);
        let mut clients: Vec<Recipient<'_, '_>> = viewers
            .iter_mut()
            .zip(&*flags)
            .map(|(viewer, flags)| (viewer, flags.as_slice(), Vec::new()))
            .collect();
        // Both phases read the same precomputed tracking flags. Deliver one
        // bounded block of entities before borrowing the next, in active order.
        // A run can end a little early here. Its packets, per-client charges
        // and tracking events stay ordered. Exact heads follow the whole tick.
        // Pairings, movement bodies and run boundaries depend only on an entity's
        // state and its own batch. Build several independent batches on the same
        // helper pool as the many-viewer sender. Cap scratch even on big servers.
        // Deliver each batch in active order, with one writer per viewer.
        let empty_chunks = || Chunks {
            horizon: RunBuilder::default(),
            vanilla: RunBuilder::default(),
            any_horizon,
            any_vanilla,
            packet: Vec::new(),
        };
        let empty_batch = || Batch {
            updates: empty_chunks(),
            introductions: empty_chunks(),
            late: Vec::new(),
        };
        let mut deliver = |made_ref: &[Made], batch: Batch| {
            let updates = batch.updates.finish();
            let introductions = batch.introductions.finish();
            let append = |v: &mut Viewer, streams: &[Vec<Arc<RunBuf>>; 2], span: Span| {
                let protocol = usize::from(!v.horizon);
                let buffers = &streams[protocol];
                let (from, to) = span[protocol];
                for chunk in from.chunk..=to.chunk {
                    let (lo, hi) = (
                        if chunk == from.chunk { from.packet } else { 0 },
                        if chunk == to.chunk {
                            to.packet
                        } else {
                            buffers.get(chunk).map_or(0, |b| b.mark())
                        },
                    );
                    if lo >= hi {
                        continue;
                    }
                    let Some(buf) = buffers.get(chunk) else {
                        continue;
                    };
                    let joined = match v.out.last_mut() {
                        Some(Body::Run(last)) => last.extend(buf, lo, hi),
                        _ => false,
                    };
                    if !joined {
                        v.out.push(Run::new(buf, lo, hi).into_body());
                    }
                }
            };
            let phase_two = |part: &mut [Recipient<'_, '_>]| {
                for (v, flags, heads) in part {
                    let out_start = v.out.len();
                    for m in made_ref {
                        let f = flags[m.index];
                        if f & TRACKS != 0 {
                            if runs && v.sources.is_none() {
                                append(v, &updates, m.span);
                            } else {
                                v.out.extend(m.changes.to(v).iter().cloned());
                            }
                            if v.head_sync
                                && let Some(yaw) = m.head
                            {
                                heads.push(Head {
                                    id: entities[m.index].id,
                                    yaw,
                                });
                            }
                        } else if f & SEES != 0 {
                            match &m.pairing {
                                Some(Pairing::First) => append(v, &updates, m.span),
                                Some(Pairing::Late(i)) => append(v, &introductions, batch.late[*i]),
                                Some(Pairing::Bodies(pairing)) => {
                                    v.out.extend(pairing.to(v).iter().cloned());
                                    if m.synced {
                                        v.out.extend(m.changes.to(v).iter().cloned());
                                    }
                                }
                                None => continue,
                            }
                            let id = entities[m.index].id;
                            if v.head_sync {
                                heads.push(Head {
                                    id,
                                    yaw: entities[m.index].head_yaw,
                                });
                            }
                            if v.tracker
                                .seen
                                .insert(id, Arc::clone(&m.state.tracked))
                                .is_none()
                            {
                                v.tracker.events.push(TrackEvent {
                                    start: true,
                                    entity: id,
                                    tracked: Arc::clone(&m.state.tracked),
                                });
                            }
                        }
                    }
                    if runs && v.sources.is_none() {
                        // Only this client's last run into each chunk pays for the whole
                        // chunk; its earlier runs into it pay for their range only, so
                        // scattered tracking is not charged per run. Frames drop in order:
                        // the last run is dropped last, which keeps the chunk charged
                        // while any run into it is queued (see `RunBuf`).
                        let mut paid: Vec<*const RunBuf> = Vec::new();
                        for body in v.out[out_start..].iter_mut().rev() {
                            if let Body::Run(run) = body {
                                let buf = Arc::as_ptr(run.parts().0);
                                if paid.contains(&buf) {
                                    run.set_charges_buffer(false);
                                } else {
                                    paid.push(buf);
                                }
                            }
                        }
                    }
                }
            };
            if parallel {
                crate::parallel::par_chunks_mut_on(&mut clients, 4, lanes, phase_two);
            } else {
                phase_two(&mut clients);
            }
        };
        let mut send = |made: &mut Vec<Made>| {
            if batch_lanes > 1 && made.len() > SEND_BATCH {
                let mut batches: Vec<_> = made
                    .chunks_mut(SEND_BATCH)
                    .map(|batch| (batch, empty_batch()))
                    .collect();
                crate::parallel::par_chunks_mut_on(&mut batches, 1, batch_lanes, |group| {
                    for (batch, chunks) in group {
                        phase_one(batch, Some(chunks));
                    }
                });
                // No cross-batch run offsets or copies. Empty spans add no bodies.
                for (batch, chunks) in batches {
                    deliver(batch, chunks);
                }
            } else {
                let mut chunks = empty_batch();
                if parallel {
                    crate::parallel::par_chunks_mut_on(made, 64, lanes, |part| {
                        phase_one(part, None)
                    });
                } else {
                    phase_one(made, direct.then_some(&mut chunks));
                }
                // Nothing to send and nobody to pair with.
                made.retain(|m| {
                    !m.changes.all.is_empty()
                        || m.pairing.is_some()
                        || m.span.iter().any(|(from, to)| from != to)
                });
                // Where each entity's changes are in the chunks (a span's marks).
                if runs && !direct {
                    for m in made.iter_mut() {
                        m.span = chunks.updates.push(&m.changes);
                    }
                }
                deliver(made, chunks);
            }
            made.clear();
        };
        made.reserve(active.len().min(window));
        states.for_indices_mut(active, |index, state| {
            let flag = requests.get(index).copied().unwrap_or(0);
            made.push(Made {
                index,
                state,
                changes: Bodies::default(),
                pairing: None,
                synced: false,
                tracked: flag & TRACKS != 0,
                sees: flag & SEES != 0,
                head: None,
                span: [(RunMark::default(), RunMark::default()); 2],
            });
            if made.len() == window {
                send(&mut made);
            }
        });
        if !made.is_empty() {
            send(&mut made);
        }
        for (viewer, _, heads) in clients {
            // The reader takes several messages. A batch past MAX_HEADS
            // must be split or some heads keep their quantized yaw.
            for chunk in heads.chunks(horizon_protocol::head_rotation_sync::MAX_HEADS) {
                viewer.out.extend(head_sync_body(chunk.to_vec()));
            }
        }
        self.wanted_scratch = wanted;
        self.made_scratch = recycle(made);
    }
}

/// The longest of the clients' flag rows.
fn states_len(flags: &[Vec<u8>]) -> usize {
    flags.iter().map(Vec::len).max().unwrap_or(0)
}
