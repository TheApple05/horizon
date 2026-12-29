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
