//! Count successful allocation requests on this test's thread only.
use horizon_protocol::{
    connection::{Connection, Pipe},
    frame,
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

thread_local! {
    static COUNT: Cell<Option<usize>> = const { Cell::new(None) };
}

fn record(ptr: *mut u8) -> *mut u8 {
    if !ptr.is_null() {
        let _ = COUNT.try_with(|count| {
            if let Some(n) = count.get() {
                count.set(Some(n.saturating_add(1)));
            }
        });
    }
    ptr
}

#[global_allocator]
static METER: Meter = Meter;
struct Meter;

// SAFETY: Forward all parameters unchanged to System. Only count successful
// requests. The thread-local counter cannot allocate, including at teardown.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(unsafe { System.alloc(layout) })
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(unsafe { System.alloc_zeroed(layout) })
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record(unsafe { System.realloc(ptr, layout, size) })
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn measure<T>(f: impl FnOnce() -> T) -> (T, usize) {
    COUNT.set(Some(0));
    let value = f();
    (value, COUNT.take().unwrap())
}

#[test]
fn uncompressed_packets_only_allocate_the_output() {
    for threshold in [None, Some(frame::MAX_FRAME + 1)] {
        let marker = usize::from(threshold.is_some());
        for size in [
            1,
            11,
            25,
            126,
            127,
            128,
            4369,
            16382,
            16383,
            16384,
            frame::MAX_FRAME - marker,
        ] {
            let body = vec![0x5a; size];
            let (bytes, allocations) = measure(|| frame::encode(&body, threshold).unwrap());
            let (prefix, length) = frame::header(&bytes).unwrap().unwrap();
            assert_eq!(length, size + marker);
            if marker == 1 {
                assert_eq!(bytes[prefix], 0);
            }
            assert_eq!(&bytes[prefix + marker..], body);
            assert_eq!(allocations, 1, "size {size}, threshold {threshold:?}");
            let (a, _b) = Pipe::pair();
            let mut c = Connection::local(a);
            c.writer.threshold = threshold;
            let mut exact = Vec::with_capacity(bytes.len());
            let ((), extra) = measure(|| c.writer.frame_body_into(&body, &mut exact).unwrap());
            assert_eq!(exact, bytes);
            assert_eq!(extra, 0, "size {size}, threshold {threshold:?}");
        }
    }
}

#[test]
fn reserved_batches_add_no_allocations_below_the_threshold() {
    let _guard = COMPRESSED.lock().unwrap();
    use std::sync::atomic::Ordering::Relaxed;
    let (a, _b) = Pipe::pair();
    let mut c = Connection::local(a);
    let mut batch = Vec::with_capacity(192 << 10);
    let mut expected = vec![17, 0, 45];
    batch.extend_from_slice(&expected);
    let mut sent = 0;
    for mode in [None, Some(256), Some(frame::MAX_FRAME + 1)] {
        c.writer.threshold = mode;
        for n in [
            1, 2, 11, 25, 126, 127, 128, 255, 256, 257, 4369, 16382, 16383, 16384,
        ] {
            let body: Vec<u8> = (0..n).map(|i| (i ^ (i >> 8)) as u8).collect();
            let contents = frame::contents(&body, mode).unwrap();
            horizon_protocol::buf::write_varint(&mut expected, contents.len() as i32);
            expected.extend_from_slice(&contents);
            let ((), allocations) =
                measure(|| c.writer.frame_body_into(&body, &mut batch).unwrap());
            if mode.is_none_or(|t| n < t) {
                assert_eq!(allocations, 0, "size {n}, threshold {mode:?}");
            }
            sent += 1;
            assert_eq!(batch, expected);
            assert_eq!(c.reader.counters.sent.load(Relaxed), sent);
            assert_eq!(
                c.reader.counters.bytes_out.load(Relaxed),
                batch.len() as i64 - 3
            );
        }
    }
    for mode in [None, Some(frame::MAX_FRAME + 1)] {
        c.writer.threshold = mode;
        let n = frame::MAX_FRAME + 1 - usize::from(mode.is_some());
        let body = vec![0; n];
        assert!(c.writer.frame_body_into(&body, &mut batch).is_err());
        assert_eq!(batch, expected);
        assert_eq!(c.reader.counters.sent.load(Relaxed), sent);
        assert_eq!(
            c.reader.counters.bytes_out.load(Relaxed),
            batch.len() as i64 - 3
        );
    }
}

static COMPRESSED: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn compressed_batches_reuse_warm_state_and_rollback_failed_frames() {
    use flate2::{Compression, write::ZlibEncoder};
    use std::{io::Write, sync::atomic::Ordering::Relaxed};

    let _guard = COMPRESSED.lock().unwrap();
    let (a, _b) = Pipe::pair();
    let mut c = Connection::local(a);
    c.writer.threshold = Some(256);
    let mut batch = Vec::with_capacity(frame::MAX_FRAME + 32);
    let prefix = [0x41; 13];
    let mut seed = 0x9130bc72u32;
    let mut count = 0;
    let mut bytes = 0;
    for (n, repeat) in [
        (256, false),
        (4369, true),
        (32768, false),
        (frame::MAX_FRAME, false),
        (65536, true),
        (frame::MAX_UNCOMPRESSED, true),
        (4369, false),
    ] {
        let body: Vec<_> = (0..n)
            .map(|i| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                if repeat { (i % 7) as u8 } else { seed as u8 }
            })
            .collect();
        let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
        z.write_all(&body).unwrap();
        let mut contents = Vec::new();
        horizon_protocol::buf::write_varint(&mut contents, n as i32);
        contents.extend_from_slice(&z.finish().unwrap());
        batch.clear();
        batch.extend_from_slice(&prefix);
        let (result, requests) = measure(|| c.writer.frame_body_into(&body, &mut batch));
        if contents.len() > frame::MAX_FRAME {
            assert!(result.is_err());
            assert_eq!(batch, prefix);
        } else {
            result.unwrap();
            if count > 0 {
                assert_eq!(requests, 0, "warm packet with {n} bytes");
            }
            let mut expected = prefix.to_vec();
            horizon_protocol::buf::write_varint(&mut expected, contents.len() as i32);
            expected.extend_from_slice(&contents);
            assert_eq!(batch, expected);
            count += 1;
            bytes += (expected.len() - prefix.len()) as i64;
        }
        assert_eq!(c.reader.counters.sent.load(Relaxed), count);
        assert_eq!(c.reader.counters.bytes_out.load(Relaxed), bytes);
    }
}

#[test]
fn compressible_packets_grow_with_the_wire_bytes_and_oversize_does_not_pin_scratch() {
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write;
    let _guard = COMPRESSED.lock().unwrap();
    let mut body = vec![0x3d; frame::MAX_UNCOMPRESSED];
    let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
    z.write_all(&body).unwrap();
    let reference = z.finish().unwrap();
    let (a, _b) = Pipe::pair();
    let mut c = Connection::local(a);
    c.writer.threshold = Some(256);
    for room in [16, 128, 256, 4096, 32768] {
        let mut batch = Vec::with_capacity(room);
        batch.extend_from_slice(&[9; 15]);
        c.writer.frame_body_into(&body, &mut batch).unwrap();
        let (offset, len) = frame::header(&batch[15..]).unwrap().unwrap();
        let payload = 15 + offset + horizon_protocol::buf::varint_size(body.len() as i32);
        assert_eq!(len + 15 + offset, batch.len());
        assert_eq!(batch.len() - payload, reference.len());
        assert_eq!(&batch[payload..], reference);
        assert!(batch.capacity() <= room.max(2 * batch.len()));
    }
    let mut x = 1213103u32;
    for b in &mut body {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        *b = x as u8;
    }
    let mut batch = Vec::with_capacity(256);
    batch.extend_from_slice(&[9; 15]);
    let old = batch.capacity();
    assert!(c.writer.frame_body_into(&body, &mut batch).is_err());
    assert_eq!(batch, [9; 15]);
    assert_eq!(batch.capacity(), old);
}

#[test]
fn compressed_batches_grow_amortized_without_doubling_large_prefixes() {
    let _guard = COMPRESSED.lock().unwrap();
    let (a, _b) = Pipe::pair();
    let mut c = Connection::local(a);
    c.writer.threshold = Some(256);
    let mut x = 71u32;
    for noisy in [false, true] {
        let mut body = [0xf3; 256];
        if noisy {
            for b in &mut body {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                *b = x as u8;
            }
        }
        let wire = frame::encode(&body, Some(256)).unwrap();
        let mut batch = Vec::new();
        let ((), requests) = measure(|| {
            for _ in 0..1024 {
                c.writer.frame_body_into(&body, &mut batch).unwrap();
            }
        });
        assert_eq!(batch.len(), 1024 * wire.len());
        assert!(batch.chunks_exact(wire.len()).all(|w| w == wire));
        assert!(requests <= 18, "{requests} allocations for 1024 frames");
        let prefix = 2 * 1024 * 1024;
        for spare in [0, 1, wire.len() - 1, wire.len()] {
            let mut batch = Vec::with_capacity(prefix + spare);
            batch.resize(prefix, 0x53);
            let ((), requests) = measure(|| c.writer.frame_body_into(&body, &mut batch).unwrap());
            assert!(batch[..prefix].iter().all(|&b| b == 0x53));
            assert_eq!(&batch[prefix..], wire);
            if spare == wire.len() {
                assert_eq!(requests, 0);
            }
            assert!(batch.capacity() <= prefix + 128 * 1024, "spare {spare}");
        }
    }
}

#[test]
fn large_batches_bound_growth_for_plain_and_compressed_packets() {
    let _guard = COMPRESSED.lock().unwrap();
    let (a, _b) = Pipe::pair();
    let mut c = Connection::local(a);
    let prefix = 2 << 20;
    let mut x = 281579u32;
    let body: Vec<_> = (0..8191)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect();
    for threshold in [None, Some(256)] {
        c.writer.threshold = threshold;
        let small = frame::encode(&[7; 25], threshold).unwrap();
        let wire = frame::encode(&body, threshold).unwrap();
        let mut batch = Vec::with_capacity(prefix);
        batch.resize(prefix, 0x17);
        c.writer.frame_body_into(&[7; 25], &mut batch).unwrap();
        assert!(batch.capacity() <= prefix + (128 << 10));
        assert_eq!(&batch[prefix..], small);
        let ((), calls) = measure(|| {
            for _ in 0..512 {
                c.writer.frame_body_into(&body, &mut batch).unwrap();
            }
        });
        assert!(calls <= 32, "{calls} growth requests");
        assert!(batch[..prefix].iter().all(|&x| x == 0x17));
        let tail = &batch[prefix + small.len()..];
        assert_eq!(tail.len(), 512 * wire.len());
        assert!(tail.chunks_exact(wire.len()).all(|w| w == wire));
        assert!(batch.capacity() - batch.len() <= 1 << 20);
    }
}
