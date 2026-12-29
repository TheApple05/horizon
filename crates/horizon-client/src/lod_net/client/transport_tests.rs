//! In-process protocol tests. No socket, game assets or external server.
use super::*;
use crate::lod_net::{Delivery, Job, Service, Verdict, refusal};
use horizon_world::registry::BlockStateId;
use std::thread;

fn request(x: i32) -> Request {
    Request {
        id: 0,
        x,
        z: 0,
        stride: 1,
        approximate: false,
    }
}

#[test]
fn a_stalled_sender_cannot_resurrect_expired_requests() {
    for retry in [false, true] {
        let inbox = Inbox::default();
        let offer = Offer {
            in_flight: 1,
            ..Offer::new(64)
        };
        let rx = inbox.send(inbox.epoch(), offer, request(0)).unwrap();
        // Advance the request's age without a thirty-second sleep.
        inbox.state.lock().unwrap().waiting.get_mut(&0).unwrap().0 = Instant::now() - TIMEOUT;
        let _retry = retry.then(|| inbox.send(inbox.epoch(), offer, request(16)).unwrap());
        let sent = inbox.requests();
        assert_eq!(sent.len(), usize::from(retry));
        if retry {
            assert_eq!(Request::decode(&sent[0]).unwrap().x, 16);
        }
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        assert_eq!(
            inbox.state.lock().unwrap().waiting.len(),
            usize::from(retry)
        );
    }
}

#[test]
fn reset_rejects_old_replies_and_releases_old_slots() {
    let inbox = Inbox::default();
    let offer = Offer {
        in_flight: 1,
        per_second: 1,
        distance: 16,
    };
    let epoch = inbox.epoch();
    let old = inbox.send(epoch, offer, request(0)).unwrap();
    let old_id = Request::decode(&inbox.requests()[0]).unwrap().id;
    inbox.reset();
    assert_eq!(old.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    assert!(inbox.send(epoch, offer, request(0)).is_none());
    let new = inbox.send(inbox.epoch(), offer, request(0)).unwrap();
    let fresh = Request::decode(&inbox.requests()[0]).unwrap();
    assert_ne!(old_id, fresh.id);
    inbox.deliver(refusal(old_id));
    assert_eq!(new.try_recv(), Err(mpsc::TryRecvError::Empty));
    inbox.deliver(refusal(fresh.id));
    assert_eq!(new.try_recv().unwrap(), refusal(fresh.id));
}

#[test]
fn unsupported_grid_sizes_never_masquerade_as_terrain() {
    let inbox = Arc::new(Inbox::default());
    let mut sampler = RemoteSource::new(inbox.clone(), Offer::new(64), HashMap::new(), 3).sampler();
    assert!(sampler.grid(0, 0, 1, 8).is_empty());
    assert!(inbox.requests().is_empty());
}

pub(super) struct Terrain(pub(super) bool);
impl LodSource for Terrain {
    fn sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
        Box::new(Terrain(false))
    }
}
impl LodSampler for Terrain {
    fn set_approximate(&mut self, reduced: bool) {
        self.0 = reduced;
    }
    fn sample(&mut self, x: i32, z: i32) -> Option<Surface> {
        Some(Surface {
            height: 100 + x + z + if self.0 { 32 } else { 0 },
            state: BlockStateId(1),
            biome: 0,
            water: None,
        })
    }
}

pub(super) fn requests(inbox: &Inbox, count: usize) -> Vec<Vec<u8>> {
    let mut data = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while data.len() < count {
        data.extend(inbox.requests());
        assert!(Instant::now() < deadline, "no request from sampler");
        thread::yield_now();
    }
    assert_eq!(data.len(), count);
    data
}

#[test]
fn refused_retry_and_two_reordered_replies_use_the_actual_worker_and_codec() {
    let inbox = Arc::new(Inbox::default());
    let mut service = Service::new(64, vec!["test:valley".into()]);
    let offer = Offer::decode(&service.offer().encode()).unwrap();
    let remote = RemoteSource::new(
        inbox.clone(),
        offer,
        HashMap::from([("test:valley".into(), 9)]),
        3,
    );
    let mut left = remote.sampler();
    let mut right = left.fork().unwrap();
    right.set_approximate(true);
    let rejected = thread::spawn(move || {
        assert!(left.grid(-16, 0, 1, SIDE).is_empty());
        left
    });
    let packet = requests(&inbox, 1).pop().unwrap();
    let Verdict::Refuse(data) = service.request(7, &packet, [0.; 3], false, Instant::now()) else {
        panic!("closed level must refuse");
    };
    inbox.deliver(data.clone());
    let mut left = rejected.join().unwrap();
    let source: Arc<dyn LodSource> = Arc::new(Terrain(false));
    let start = Instant::now();
    let a = thread::spawn(move || left.grid(-16, 0, 1, SIDE));
    let b = thread::spawn(move || right.grid(32, 0, 2, SIDE));
    let packets = requests(&inbox, 2);
    let request_bytes: usize = packets.iter().map(Vec::len).sum();
    for packet in packets {
        let Verdict::Serve(request) = service.request(7, &packet, [0.; 3], true, Instant::now())
        else {
            panic!("admitted retry");
        };
        service.push(Job {
            conn: 7,
            level: "fixture".into(),
            source: source.clone(),
            request,
        });
    }
    let mut replies = Vec::new();
    let mut busy = true;
    while replies.len() < 2 {
        service.deliver(|conn, data| {
            assert_eq!(conn, 7);
            if std::mem::take(&mut busy) {
                return Delivery::Busy;
            }
            replies.push(std::mem::take(data));
            Delivery::Sent
        });
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no server response"
        );
        thread::yield_now();
    }
    inbox.deliver(data); // Duplicate refusal must not poison the retry.
    let reply_bytes: usize = replies.iter().map(Vec::len).sum();
    replies.sort_by_key(|data| std::cmp::Reverse(reply_id(data).unwrap()));
    for reply in replies {
        inbox.deliver(reply);
    }
    let (a, b) = (a.join().unwrap(), b.join().unwrap());
    let elapsed = start.elapsed();
    for (grid, x, stride, extra) in [(a, -16, 1, 0), (b, 32, 2, 32)] {
        assert_eq!(grid.len(), SIDE * SIDE);
        for (i, column) in grid.into_iter().enumerate() {
            let height = 100 + x + (i % SIDE + i / SIDE) as i32 * stride + extra;
            let surface = Surface {
                height,
                state: BlockStateId(1),
                biome: 9,
                water: None,
            };
            assert_eq!(column, Column::from_surface(Some(surface)));
        }
    }
    assert!(inbox.state.lock().unwrap().waiting.is_empty());
    eprintln!(
        "lod_loopback tiles=2 request_bytes={request_bytes} reply_bytes={reply_bytes} elapsed_ns={}",
        elapsed.as_nanos()
    );
}
