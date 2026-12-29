//! Real framing and compression over loopback with no external server.
use super::transport_tests::{Terrain, requests};
use super::*;
use crate::lod_net::{CHANNEL, Delivery, Job, Service, Verdict};
use horizon_protocol::{
    connection::Connection,
    packets::{configuration as cfg, play},
};
use horizon_world::registry::BlockStateId;
use std::net::{TcpListener, TcpStream};
use std::thread;

const LIMIT: Duration = Duration::from_secs(10);

fn payload(data: Vec<u8>) -> cfg::CustomPayload {
    cfg::CustomPayload {
        channel: CHANNEL.into(),
        data,
    }
}

struct Link {
    client: Connection,
    server: Connection,
}

impl Link {
    fn open(threshold: Option<i32>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let client = TcpStream::connect_timeout(&listener.local_addr().unwrap(), LIMIT).unwrap();
        let server = listener.accept().unwrap().0;
        let connect = |tcp: TcpStream| {
            tcp.set_read_timeout(Some(LIMIT)).unwrap();
            tcp.set_write_timeout(Some(LIMIT)).unwrap();
            let mut c = Connection::from_stream(tcp).unwrap();
            if let Some(n) = threshold {
                c.set_compression(n);
            }
            c
        };
        Self {
            client: connect(client),
            server: connect(server),
        }
    }

    fn configure(&mut self, offer: Offer) -> Offer {
        self.server
            .send(&cfg::Clientbound::CustomPayload(payload(offer.encode())).encode())
            .unwrap();
        let (id, body) = self.client.recv().unwrap();
        let cfg::Clientbound::CustomPayload(p) = cfg::Clientbound::decode(id, &body).unwrap()
        else {
            panic!("expected configuration payload");
        };
        assert_eq!(p.channel, CHANNEL);
        let got = Offer::decode(&p.data).unwrap();
        assert_eq!(got, offer);
        got
    }

    fn request(&mut self, data: Vec<u8>) -> Vec<u8> {
        self.client
            .send(&play::Serverbound::CustomPayload(payload(data)).encode())
            .unwrap();
        let (id, body) = self.server.recv().unwrap();
        let play::Serverbound::CustomPayload(p) = play::Serverbound::decode(id, &body).unwrap()
        else {
            panic!("expected tile request");
        };
        assert_eq!(p.channel, CHANNEL);
        p.data
    }

    fn reply(&mut self, data: Vec<u8>) -> Vec<u8> {
        self.server
            .send(&play::Clientbound::CustomPayload(payload(data)).encode())
            .unwrap();
        let (id, body) = self.client.recv().unwrap();
        let play::Clientbound::CustomPayload(p) = play::Clientbound::decode(id, &body).unwrap()
        else {
            panic!("expected tile answer");
        };
        assert_eq!(p.channel, CHANNEL);
        p.data
    }

    /// Count bytes after framing and compression, before TCP/IP headers.
    fn totals(&self, asks: i64, replies: i64) -> (i64, i64) {
        let counts = |a: &Connection, b: &Connection, n| {
            let tx = &a.reader.counters;
            let rx = &b.reader.counters;
            assert_eq!(tx.sent.load(Ordering::Relaxed), n);
            assert_eq!(rx.received.load(Ordering::Relaxed), n);
            let bytes = tx.bytes_out.load(Ordering::Relaxed);
            assert_eq!(bytes, rx.bytes_in.load(Ordering::Relaxed));
            assert!(bytes > 0);
            bytes
        };
        (
            counts(&self.client, &self.server, asks),
            counts(&self.server, &self.client, replies),
        )
    }
}

fn sample(service: &mut Service, source: &Arc<dyn LodSource>, packet: &[u8]) {
    let Verdict::Serve(request) = service.request(7, packet, [0.; 3], true, Instant::now()) else {
        panic!("offered tile")
    };
    service.push(Job {
        conn: 7,
        level: "fixture".into(),
        source: source.clone(),
        request,
    });
}

fn collect(service: &mut Service, count: usize) -> Vec<Vec<u8>> {
    let start = Instant::now();
    let mut replies = Vec::new();
    let mut busy = true;
    while replies.len() < count {
        service.deliver(|conn, data| {
            assert_eq!(conn, 7);
            if std::mem::take(&mut busy) {
                return Delivery::Busy;
            }
            replies.push(std::mem::take(data));
            Delivery::Sent
        });
        assert!(start.elapsed() < LIMIT, "missing tile");
        thread::yield_now();
    }
    assert_eq!(replies.len(), count);
    replies
}

fn run(threshold: Option<i32>) -> (i64, i64) {
    let start = Instant::now();
    let inbox = Arc::new(Inbox::default());
    let source: Arc<dyn LodSource> = Arc::new(Terrain(false));
    let mut service = Service::new(64, vec!["test:valley".into()]);
    let mut old = Link::open(threshold);
    let offer = old.configure(service.offer());
    let mut first = RemoteSource::new(
        inbox.clone(),
        offer,
        HashMap::from([("test:valley".into(), 2)]),
        3,
    )
    .sampler();

    // Reject one request before admitting its retry. Withhold the complete
    // response from the sampler until the connection has gone away.
    let pending = thread::spawn(move || {
        assert!(first.grid(-16, 0, 1, SIDE).is_empty());
        assert!(first.grid(-16, 0, 1, SIDE).is_empty());
        first
    });
    let rejected = old.request(requests(&inbox, 1).pop().unwrap());
    let Verdict::Refuse(no) = service.request(7, &rejected, [0.; 3], false, Instant::now()) else {
        panic!("closed level")
    };
    inbox.deliver(old.reply(no));
    let retry = old.request(requests(&inbox, 1).pop().unwrap());
    assert_ne!(
        Request::decode(&retry).unwrap().id,
        Request::decode(&rejected).unwrap().id
    );
    sample(&mut service, &source, &retry);
    let late = old.reply(collect(&mut service, 1).pop().unwrap());
    let discarded = old.totals(2, 3);
    old.server.writer.shutdown();
    assert!(old.client.recv().is_err());
    service.disconnect(7);
    inbox.reset();
    let mut first = pending.join().unwrap();
    assert!(first.grid(-16, 0, 1, SIDE).is_empty());
    assert!(inbox.requests().is_empty());

    // A fresh configuration on another TCP connection, lower range, new
    // biome index and a new request id even for the same tile.
    let mut link = Link::open(threshold);
    service.distance = 32;
    let offer = link.configure(service.offer());
    let mut left = RemoteSource::new(
        inbox.clone(),
        offer,
        HashMap::from([("test:valley".into(), 9)]),
        3,
    )
    .sampler();
    let mut right = left.fork().unwrap();
    right.set_approximate(true);
    let a = thread::spawn(move || left.grid(-16, 0, 1, SIDE));
    let b = thread::spawn(move || right.grid(32, 0, 2, SIDE));
    for data in requests(&inbox, 2) {
        let packet = link.request(data);
        assert_ne!(Some(Request::decode(&packet).unwrap().id), reply_id(&late));
        sample(&mut service, &source, &packet);
    }
    let mut replies = collect(&mut service, 2);
    replies.sort_by_key(|data| std::cmp::Reverse(reply_id(data).unwrap()));
    inbox.deliver(late);
    for data in replies {
        inbox.deliver(link.reply(data));
    }
    let fresh = link.totals(2, 3);
    for (grid, x, stride, extra) in [
        (a.join().unwrap(), -16, 1, 0),
        (b.join().unwrap(), 32, 2, 32),
    ] {
        assert_eq!(grid.len(), SIDE * SIDE);
        for (i, value) in grid.into_iter().enumerate() {
            let height = 100 + x + (i % SIDE + i / SIDE) as i32 * stride + extra;
            let surface = Surface {
                height,
                state: BlockStateId(1),
                biome: 9,
                water: None,
            };
            assert_eq!(value, Column::from_surface(Some(surface)));
        }
    }
    assert!(inbox.state.lock().unwrap().waiting.is_empty());
    let totals = (discarded.0 + fresh.0, discarded.1 + fresh.1);
    eprintln!(
        "lod_tcp threshold={threshold:?} columns=512 rejected=1 lost=1 request_bytes={} reply_bytes={} elapsed_ns={}",
        totals.0,
        totals.1,
        start.elapsed().as_nanos()
    );
    totals
}

#[test]
fn framed_tiles_recover_from_a_disconnect_in_both_compression_modes() {
    let plain = run(None);
    let compressed = run(Some(256));
    assert_eq!(compressed.0, plain.0 + 4);
    assert!(compressed.1 < plain.1);
}

mod updates;
