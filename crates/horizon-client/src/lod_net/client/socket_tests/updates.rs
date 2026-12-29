//! Test-only comparison, with the transfer policy fixed before opening TCP.
//! Each page is a full row in the original reply. The sampler and access
//! checks run for every request, including unchanged or repeated tiles.
use super::*;
use crate::lod::Span;
use crate::lod_net::MAX_REPLY;
use horizon_protocol::buf::{Reader, Writer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Policy {
    Tile,
    Pages,
    Delta,
    Hybrid,
}

#[derive(Clone)]
struct Snapshot {
    epoch: u32,
    key: Request,
    header: Vec<u8>,
    rows: [Vec<u8>; SIDE],
}

fn token(epoch: u32, id: u32) -> i64 {
    (i64::from(epoch) << 32) | i64::from(id)
}

impl Snapshot {
    fn matches(&self, epoch: u32, key: Request, base: i64) -> bool {
        self.epoch == epoch
            && token(epoch, self.key.id) == base
            && Request {
                id: self.key.id,
                ..key
            } == self.key
    }

    // Split only trusted local service output. Preserve all bytes including
    // the palette, fluids, gaps between spans, and both light components.
    fn split(epoch: u32, key: Request, data: &[u8]) -> Self {
        let mut r = Reader::new(data);
        assert_eq!(r.varint().unwrap() as u32, key.id);
        assert_eq!(r.u8().unwrap(), 0);
        for _ in 0..r.varint().unwrap() {
            r.string(256).unwrap();
        }
        assert_eq!(r.varint().unwrap(), (SIDE * SIDE) as i32);
        let header = data[..data.len() - r.remaining()].to_vec();
        let rows = std::array::from_fn(|_| {
            let start = data.len() - r.remaining();
            for _ in 0..SIDE {
                if r.bool().unwrap() {
                    r.i32().unwrap();
                    r.varint().unwrap();
                    if r.bool().unwrap() {
                        r.i32().unwrap();
                        r.varint().unwrap();
                    }
                    r.varint().unwrap();
                }
                for _ in 0..r.varint().unwrap() {
                    r.bytes(4).unwrap();
                    r.varint().unwrap();
                    r.varint().unwrap();
                    r.u16().unwrap();
                }
            }
            data[start..data.len() - r.remaining()].to_vec()
        });
        assert_eq!(r.remaining(), 0);
        Self {
            epoch,
            key,
            header,
            rows,
        }
    }

    fn join(&self) -> Vec<u8> {
        let mut bytes = self.header.clone();
        for row in &self.rows {
            bytes.extend_from_slice(row);
        }
        bytes
    }

    fn frames(&self, base: Option<&Self>) -> Vec<Vec<u8>> {
        let tag = token(self.epoch, self.key.id);
        let mut frames = Vec::new();
        let mut mask = 0;
        for (i, row) in self.rows.iter().enumerate() {
            if base.is_some_and(|s| s.rows[i] == *row) {
                continue;
            }
            mask |= 1 << i;
            let mut page = Writer::new();
            page.i64(tag);
            page.u8(i as u8);
            page.bytes(row);
            frames.push(page.data);
        }
        let mut header = Writer::new();
        header.i64(tag);
        header.i64(base.map_or(0, |s| token(s.epoch, s.key.id)));
        header.u16(mask);
        header.bytes(&self.header);
        frames.insert(0, header.data);
        assert!(frames.iter().map(Vec::len).sum::<usize>() <= MAX_REPLY);
        frames
    }

    fn assemble(epoch: u32, key: Request, last: Option<&Self>, frames: &[Vec<u8>]) -> Option<Self> {
        let tag = token(epoch, key.id);
        let (first, rest) = frames.split_first()?;
        let mut r = Reader::new(first);
        if r.i64().ok()? != tag {
            return None;
        }
        let base = r.i64().ok()?;
        let mut mask = r.u16().ok()?;
        let header = r.bytes(r.remaining()).ok()?.to_vec();
        if reply_id(&header)? != key.id || rest.len() != mask.count_ones() as usize {
            return None;
        }
        let mut rows = if base == 0 {
            if mask != u16::MAX {
                return None;
            }
            std::array::from_fn(|_| Vec::new())
        } else {
            last.filter(|s| s.matches(epoch, key, base))?.rows.clone()
        };
        for data in rest {
            let mut r = Reader::new(data);
            if r.i64().ok()? != tag {
                return None;
            }
            let i = usize::from(r.u8().ok()?);
            if i >= SIDE || mask & (1 << i) == 0 {
                return None;
            }
            mask &= !(1 << i);
            rows[i] = r.bytes(r.remaining()).ok()?.to_vec();
        }
        let result = Self {
            epoch,
            key,
            header,
            rows,
        };
        (mask == 0
            && result.header.len() + result.rows.iter().map(Vec::len).sum::<usize>() <= MAX_REPLY)
            .then_some(result)
    }
}

struct Saved {
    columns: Vec<Column>,
}
struct Sample(Arc<Saved>);
impl LodSource for Saved {
    fn sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
        Box::new(Sample(self))
    }
}
impl LodSampler for Sample {
    fn sample(&mut self, x: i32, z: i32) -> Option<Surface> {
        self.column(x, z).surface
    }
    fn column(&mut self, x: i32, z: i32) -> Column {
        self.0.columns[((x + 16) + 16 * z) as usize].clone()
    }
}

fn fixture(rev: u32, detailed: bool) -> Vec<Column> {
    (0..SIDE * SIDE)
        .map(|i| {
            let update = match rev {
                0 => 0,
                1 | 2 if i == 63 => rev,
                1 | 2 => 0,
                _ => rev,
            };
            let k = if detailed {
                (i as u32 * 173) ^ (i as u32 * i as u32)
            } else {
                0
            };
            let height = (k % 32 + update) as i32 + 80;
            let state = BlockStateId(1 + k % 1800);
            let biome = (k % 3) as u16;
            let surface = Surface {
                height,
                state,
                biome,
                water: (i % 5 == 0).then_some((height + 1, BlockStateId(2))),
            };
            let mut c = Column::from_surface(Some(surface));
            if detailed {
                c.spans = (0..=k % 9)
                    .map(|j| {
                        let top = height as i16 - ((k % 9 - j) * 4) as i16;
                        Span {
                            min: top - 3,
                            max: top,
                            state: BlockStateId(1 + (k + j * 83) % 1800),
                            biome: ((k + j) % 3) as u16,
                            light: ((((k + j) % 16) << 8) | (((k >> 3) + j) % 16)) as u16,
                        }
                    })
                    .collect();
            }
            c
        })
        .collect()
}

fn remap(col: &mut Column) {
    if let Some(s) = &mut col.surface {
        s.biome = 9 - s.biome;
    }
    for span in &mut col.spans {
        span.biome = 9 - span.biome;
    }
}

#[derive(Debug, Default)]
struct Stats {
    asks: i64,
    replies: i64,
    columns: usize,
    lost: usize,
    refused: usize,
}

// Dropping the last received message models a lost application reply.
// Account for the entire transmission, including every discarded byte.
fn compare(policy: Policy, detailed: bool, threshold: Option<i32>) -> Stats {
    let started = Instant::now();
    let names: Vec<_> = ["test:plains", "test:bay", "test:forest"]
        .map(String::from)
        .into();
    let client = HashMap::from([
        (names[0].clone(), 9),
        (names[1].clone(), 8),
        (names[2].clone(), 7),
    ]);
    let mut service = Service::new(64, names);
    let mut totals = Stats::default();
    let mut old = None;
    for epoch in 1..=2 {
        let mut wire = Link::open(threshold);
        let offer = wire.configure(service.offer());
        assert_eq!(offer, Offer::new(if epoch == 1 { 64 } else { 32 }));
        let mut client_base: Option<Snapshot> = None;
        let mut server_base: Option<Snapshot> = None;
        let mut replies = 1;
        let mut prev = (0, 0);
        let versions: &[u32] = if epoch == 1 {
            &[0, 0, 0, 1, 2, 2, 3]
        } else {
            &[3, 3, 3]
        };
        for (i, &rev) in versions.iter().enumerate() {
            let start = Instant::now();
            let key = Request {
                id: i as u32 + 1,
                x: -16,
                z: 0,
                stride: 1,
                approximate: false,
            };
            let mut req = key.encode();
            if matches!(policy, Policy::Delta | Policy::Hybrid) {
                let ack = client_base.as_ref().map_or(0, |s| token(s.epoch, s.key.id));
                req.extend_from_slice(&ack.to_be_bytes());
            }
            let req = wire.request(req);
            let (data, ack) = if matches!(policy, Policy::Delta | Policy::Hybrid) {
                let (head, tail) = req.split_at(req.len() - 8);
                (head, i64::from_be_bytes(tail.try_into().unwrap()))
            } else {
                (req.as_slice(), 0)
            };
            let allowed = i != 0;
            if !allowed {
                let Verdict::Refuse(no) = service.request(7, data, [0.; 3], false, Instant::now())
                else {
                    panic!("closed tile")
                };
                let refusal = wire.reply(no);
                assert_eq!(reply_id(&refusal), Some(key.id));
                assert_eq!(decode_reply(&refusal, &client, 2048).unwrap(), None);
                replies += 1;
                totals.refused += 1;
            } else {
                let mut expected = fixture(rev, detailed);
                let source: Arc<dyn LodSource> = Arc::new(Saved {
                    columns: expected.clone(),
                });
                assert_eq!(Request::decode(data).unwrap(), key);
                sample(&mut service, &source, data);
                let data = collect(&mut service, 1).pop().unwrap();
                let lost = epoch == 1 && i == 4;
                let got = if policy == Policy::Tile {
                    replies += 1;
                    let reply = wire.reply(data);
                    (!lost).then_some(reply)
                } else {
                    let snapshot = Snapshot::split(epoch, key, &data);
                    let prior = server_base.as_ref().filter(|s| s.matches(epoch, key, ack));
                    let mut frames = snapshot.frames(prior);
                    let changed = if policy == Policy::Pages || matches!(i, 1 | 5 | 6) {
                        16
                    } else if epoch == 1 && (i == 3 || i == 4) {
                        1
                    } else {
                        0
                    };
                    assert_eq!(frames.len(), 1 + changed);
                    if matches!(policy, Policy::Delta | Policy::Hybrid) {
                        server_base = Some(snapshot);
                    }
                    frames[1..].reverse();
                    let mut frames: Vec<_> = if policy == Policy::Hybrid {
                        replies += 1;
                        let mut w = Writer::new();
                        if frames.len() == SIDE + 1 {
                            // A complete snapshot needs no row directory.
                            w.varint(0);
                            w.i64(token(epoch, key.id));
                            w.bytes(&data);
                        } else {
                            for page in frames {
                                w.varint(page.len() as i32);
                                w.bytes(&page);
                            }
                        }
                        assert!(w.data.len() <= MAX_REPLY);
                        let packet = wire.reply(w.data);
                        let mut r = Reader::new(&packet);
                        let mut pages = Vec::new();
                        while r.remaining() > 0 {
                            let n = r.varint().unwrap() as usize;
                            if n == 0 {
                                assert!(pages.is_empty());
                                assert_eq!(r.i64().unwrap(), token(epoch, key.id));
                                let tile = r.bytes(r.remaining()).unwrap();
                                assert_eq!(tile, data);
                                pages = Snapshot::split(epoch, key, tile).frames(None);
                            } else {
                                pages.push(r.bytes(n).unwrap().to_vec());
                            }
                        }
                        pages
                    } else {
                        replies += frames.len() as i64;
                        frames.into_iter().map(|p| wire.reply(p)).collect()
                    };
                    if i == 1 {
                        if epoch == 1 {
                            old = Some(frames.clone());
                        } else {
                            assert!(
                                Snapshot::assemble(epoch, key, None, old.as_deref().unwrap())
                                    .is_none()
                            );
                        }
                    }
                    if lost {
                        if policy == Policy::Hybrid {
                            frames.clear();
                        } else {
                            frames.pop();
                        }
                    }
                    let result = Snapshot::assemble(epoch, key, client_base.as_ref(), &frames);
                    result.map(|s| {
                        let bytes = s.join();
                        assert_eq!(bytes, data);
                        if matches!(policy, Policy::Delta | Policy::Hybrid) {
                            client_base = Some(s);
                        }
                        bytes
                    })
                };
                assert_eq!(got.is_none(), lost);
                if let Some(payload) = got {
                    assert_eq!(reply_id(&payload), Some(key.id));
                    let cols = decode_reply(&payload, &client, 2048).unwrap().unwrap();
                    expected.iter_mut().for_each(remap);
                    assert_eq!(cols, expected);
                    totals.columns += cols.len();
                } else {
                    totals.lost += 1;
                }
            }
            let bytes = wire.totals(i as i64 + 1, replies);
            eprintln!(
                "lod_step {policy:?} {detailed} {threshold:?} {epoch} {i} {} {} {}",
                bytes.0 - prev.0,
                bytes.1 - prev.1,
                start.elapsed().as_nanos()
            );
            prev = bytes;
        }
        totals.asks += prev.0;
        totals.replies += prev.1;
        wire.server.writer.shutdown();
        assert!(wire.client.recv().is_err());
        service.disconnect(7);
        assert_eq!(service.players(), 0);
        service.distance = 32;
    }
    assert_eq!(
        (totals.refused, totals.lost, totals.columns),
        (2, 1, 7 * SIDE * SIDE)
    );
    eprintln!(
        "lod_compare {policy:?} {detailed} {threshold:?} {} {} {}",
        totals.asks,
        totals.replies,
        started.elapsed().as_nanos()
    );
    totals
}

#[test]
fn compare_whole_tiles_row_pages_and_acknowledged_changes() {
    for detailed in [false, true] {
        for threshold in [None, Some(256)] {
            let whole = compare(Policy::Tile, detailed, threshold);
            let pages = compare(Policy::Pages, detailed, threshold);
            let delta = compare(Policy::Delta, detailed, threshold);
            let hybrid = compare(Policy::Hybrid, detailed, threshold);
            assert_eq!(delta.asks, hybrid.asks);
            assert!(hybrid.asks + hybrid.replies < whole.asks + whole.replies);
            assert_eq!(whole.asks, pages.asks);
            assert!(delta.asks > pages.asks);
            assert!(delta.replies < pages.replies);
        }
    }
}

#[test]
fn reject_duplicate_wrong_or_missing_pages_and_incompatible_bases() {
    let key = Request {
        id: 2,
        x: -16,
        z: 0,
        stride: 1,
        approximate: false,
    };
    let make = |key: Request, rev| {
        let data = crate::lod_net::encode_reply(
            key.id,
            Some(&fixture(rev, true)),
            &["a".into(), "b".into(), "c".into()],
        );
        Snapshot::split(1, key, &data)
    };
    let old = make(Request { id: 1, ..key }, 0);
    let new = make(key, 1);
    let full = new.frames(None);
    let delta = new.frames(Some(&old));
    assert_eq!(delta.len(), 2);
    let accept = |parts: &[Vec<u8>]| Snapshot::assemble(1, key, Some(&old), parts);
    assert_eq!(accept(&full).unwrap().join(), new.join());
    assert_eq!(accept(&delta).unwrap().join(), new.join());
    assert!(accept(&full[1..]).is_none());
    assert!(accept(&delta[..1]).is_none());
    assert!(Snapshot::assemble(1, key, None, &delta).is_none());
    assert!(Snapshot::assemble(1, key, Some(&new), &delta).is_none());
    assert!(Snapshot::assemble(2, key, Some(&old), &delta).is_none());
    for other in [
        Request { x: 0, ..key },
        Request { z: 16, ..key },
        Request { stride: 2, ..key },
        Request {
            approximate: true,
            ..key
        },
    ] {
        assert!(Snapshot::assemble(1, other, Some(&old), &delta).is_none());
    }
    let mut bad = full.clone();
    bad[2] = bad[1].clone();
    assert!(accept(&bad).is_none());
    for byte in [0, 7, 8] {
        let mut bad = delta.clone();
        bad[1][byte] ^= 0x80;
        assert!(accept(&bad).is_none());
    }
}
