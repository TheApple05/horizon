//! Packet framing (Varint21FrameDecoder / Varint21LengthFieldPrepender) and
//! zlib compression above a threshold (CompressionEncoder / CompressionDecoder).
use crate::{
    Error, Result,
    buf::{Reader, varint_size, write_varint},
};
use flate2::{Compression, Decompress, FlushDecompress, Status, write::ZlibEncoder};
use std::{io::Write, mem, sync::Mutex};

/// Frames are at most three VarInt bytes long (21 bits).
pub const MAX_FRAME: usize = (1 << 21) - 1;
/// CompressionDecoder.MAXIMUM_UNCOMPRESSED_LENGTH.
pub const MAX_UNCOMPRESSED: usize = 8_388_608;

/// Build the frame for one packet body (`id` + payload already concatenated):
/// length prefix, and with compression enabled the uncompressed-length
/// field (0 when below the threshold).
pub fn encode(body: &[u8], threshold: Option<usize>) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    append_body(body, threshold, &mut out)?;
    Ok(out)
}

/// Frame a packet directly in the caller's batch. The zero marker below
/// the negotiated threshold counts towards the 21-bit limit too.
pub(crate) fn append_body(body: &[u8], threshold: Option<usize>, out: &mut Vec<u8>) -> Result<()> {
    if threshold.is_some_and(|t| body.len() >= t) {
        let start = out.len();
        let capacity = out.capacity();
        if let Err(error) = compress(body, out) {
            out.truncate(start);
            out.shrink_to(capacity);
            return Err(error);
        }
        // Only now is the width of the length field known. Move the
        // prefix to the front without touching earlier packets.
        let len = (out.len() - start) as i32;
        let width = varint_size(len);
        reserve_packet(out, width);
        write_varint(out, len);
        out[start..].rotate_right(width);
    } else {
        let marker = threshold.is_some();
        check_len(body.len() + usize::from(marker))?;
        append(body, marker, out);
    }
    Ok(())
}

fn check_len(len: usize) -> Result<()> {
    if len > MAX_FRAME {
        return Err(Error::new(format!("packet too large: {len} bytes")));
    }
    Ok(())
}

/// Append already validated contents, with the optional uncompressed marker.
#[inline]
pub(crate) fn append(contents: &[u8], marker: bool, out: &mut Vec<u8>) {
    let len = contents.len() + usize::from(marker);
    let needed = len + varint_size(len as i32);
    if out.capacity() - out.len() < needed {
        if out.len() < 64 * 1024 {
            out.reserve(needed);
        } else {
            reserve_packet(out, needed);
        }
    }
    write_varint(out, len as i32);
    if marker {
        out.push(0);
    }
    out.extend_from_slice(contents);
}

/// What [`encode`] puts after the length prefix: the same for every
/// connection with the same threshold.
pub fn contents(body: &[u8], threshold: Option<usize>) -> Result<Vec<u8>> {
    let inner = match threshold {
        None => body.to_vec(),
        Some(t) if body.len() < t => {
            let mut v = Vec::with_capacity(body.len() + 1);
            v.push(0);
            v.extend_from_slice(body);
            v
        }
        Some(_) => {
            let mut v = Vec::new();
            compress(body, &mut v)?;
            return Ok(v);
        }
    };
    check_len(inner.len())?;
    Ok(inner)
}

// Grow with small packet trains. Once the batch exceeds a full frame,
// increase headroom proportionally to avoid repeated large reallocations.
// Limit the extra capacity retained until the next flush.
fn reserve_packet(out: &mut Vec<u8>, additional: usize) {
    if out.capacity() - out.len() < additional {
        let batch = out.len().saturating_sub(MAX_FRAME + 1) / 4;
        let growth = out
            .len()
            .clamp(128, 64 * 1024)
            .max(batch.min(4 * 1024 * 1024));
        out.reserve_exact(additional.max(growth));
    }
}

// Track the full size for the error message but stop growing the batch as
// soon as a frame cannot fit. Only the new frame counts against MAX_FRAME.
#[derive(Default)]
struct Compressed {
    bytes: Vec<u8>,
    len: usize,
}
impl Write for Compressed {
    fn write(&mut self, src: &[u8]) -> std::io::Result<usize> {
        let len = self.len + src.len();
        if len <= MAX_FRAME {
            if self.bytes.capacity() - self.bytes.len() < src.len() {
                // Grow with this packet and allow a three-byte length prefix.
                let extra = (src.len() + 3).max(self.len).min(MAX_FRAME + 3 - self.len);
                reserve_packet(&mut self.bytes, extra);
            }
            self.bytes.extend_from_slice(src);
        }
        self.len = len;
        Ok(src.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// Reuse only reset encoders, with no connection or output attached.
// ZlibEncoder keeps the same stream boundaries regardless of batch capacity.
type Encoder = ZlibEncoder<Compressed>;
static ENCODERS: [Mutex<Option<Encoder>>; 4] = [const { Mutex::new(None) }; 4];

fn compress(body: &[u8], out: &mut Vec<u8>) -> Result<()> {
    // A writer that finds every slot busy can still encode independently.
    let mut slot = ENCODERS.iter().find_map(|s| s.try_lock().ok());
    let mut z = slot
        .as_deref_mut()
        .and_then(Option::take)
        .unwrap_or_else(|| Encoder::new(Compressed::default(), Compression::default()));
    let start = out.len();
    reserve_packet(out, varint_size(body.len() as i32));
    write_varint(out, body.len() as i32);
    *z.get_mut() = Compressed {
        len: out.len() - start,
        bytes: mem::take(out),
    };
    let packet = z.write_all(body).and_then(|()| {
        if slot.is_some() {
            z.reset(Compressed::default())
        } else {
            // No worker will reuse this fallback encoder.
            z.try_finish()?;
            Ok(mem::take(z.get_mut()))
        }
    });
    match packet {
        Ok(packet) => {
            if let Some(mut slot) = slot {
                *slot = Some(z);
            }
            *out = packet.bytes;
            check_len(packet.len)
        }
        Err(e) => {
            *out = mem::take(&mut z.get_mut().bytes);
            Err(e.into())
        }
    }
}

/// A frame: the length prefix, then the [`contents`].
pub fn prefixed(contents: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    append(contents, false, &mut out);
    out
}

/// The length prefix at the front of `bytes`, once it is complete: its own
/// size and the frame's length.
pub fn header(bytes: &[u8]) -> Result<Option<(usize, usize)>> {
    let mut len = 0usize;
    for i in 0..3 {
        let Some(&b) = bytes.get(i) else {
            return Ok(None);
        };
        len |= usize::from(b & 0x7F) << (7 * i);
        if b & 0x80 == 0 {
            if len == 0 {
                // Varint21FrameDecoder: a frame with no bytes is a
                // corrupted frame, not an empty packet.
                return Err(Error::new("Frame length cannot be zero"));
            }
            return Ok(Some((i + 1, len)));
        }
    }
    Err(Error::new("length wider than 21 bits"))
}

/// Inflates compressed frames, keeping its state from one to the next
/// (`CompressionDecoder`'s one `Inflater`).
pub struct Inflater(Decompress);
impl Default for Inflater {
    fn default() -> Self {
        Self(Decompress::new(true))
    }
}
impl Inflater {
    /// The zlib stream at the front of `input`, which must hold exactly `size` bytes.
    fn inflate(&mut self, input: &[u8], size: usize) -> Result<Vec<u8>> {
        self.0.reset(true);
        // One byte more than declared: a longer stream fills it.
        let mut out = Vec::with_capacity(size + 1);
        let status = self
            .0
            .decompress_vec(input, &mut out, FlushDecompress::Finish)
            .map_err(|e| Error::new(format!("Badly compressed packet - {e}")))?;
        if out.len() != size || !matches!(status, Status::StreamEnd) {
            return Err(Error::new(format!(
                "Badly compressed packet - actual length {} does not match declared size {size}",
                out.len()
            )));
        }
        Ok(out)
    }
}

/// A frame's packet body: where it starts in the frame, or inflated.
pub enum Body {
    Plain(usize),
    Inflated(Vec<u8>),
}

/// `CompressionDecoder`: the body of a frame, inflated when its data length says so.
pub fn body(frame: &[u8], threshold: Option<usize>, inflater: &mut Inflater) -> Result<Body> {
    let Some(threshold) = threshold else {
        return Ok(Body::Plain(0));
    };
    let mut r = Reader::new(frame);
    let size = r.varint()?;
    if size == 0 {
        return Ok(Body::Plain(r.position()));
    }
    let size = usize::try_from(size).map_err(|_| Error::new("negative uncompressed length"))?;
    if size < threshold {
        return Err(Error::new(format!(
            "Badly compressed packet - size of {size} is below server threshold of {threshold}"
        )));
    }
    if size > MAX_UNCOMPRESSED {
        return Err(Error::new(format!(
            "Badly compressed packet - size of {size} is larger than protocol maximum"
        )));
    }
    inflater
        .inflate(&frame[r.position()..], size)
        .map(Body::Inflated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compressed_writes_finish_while_all_slots_are_held() {
        let body = vec![0x99; 4369];
        let expected = encode(&body, Some(256)).unwrap();
        let held = ENCODERS.each_ref().map(|s| s.lock().unwrap());
        let clear = held.iter().all(|slot| {
            slot.as_ref()
                .is_none_or(|z| z.get_ref().len == 0 && z.get_ref().bytes.capacity() == 0)
        });
        let (send, receive) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            send.send(encode(&body, Some(256))).unwrap();
        });
        let result = receive.recv_timeout(std::time::Duration::from_secs(10));
        drop(held);
        worker.join().unwrap();
        assert!(clear);
        assert_eq!(result.unwrap().unwrap(), expected);
    }

    /// Split one complete frame off the front of `buffer`, if available.
    fn split(buffer: &mut Vec<u8>) -> Result<Option<Vec<u8>>> {
        let Some((start, len)) = header(buffer)? else {
            return Ok(None);
        };
        if buffer.len() < start + len {
            return Ok(None);
        }
        let frame = buffer[start..start + len].to_vec();
        buffer.drain(..start + len);
        Ok(Some(frame))
    }

    /// The packet body (id + payload) of a frame.
    fn decompress(frame: Vec<u8>, threshold: Option<usize>) -> Result<Vec<u8>> {
        Ok(match body(&frame, threshold, &mut Inflater::default())? {
            Body::Plain(at) => frame[at..].to_vec(),
            Body::Inflated(body) => body,
        })
    }

    #[test]
    fn uncompressed_frames_round_trip() {
        let body = vec![0x00, 1, 2, 3];
        let framed = encode(&body, None).unwrap();
        assert_eq!(framed, [4, 0, 1, 2, 3]);
        let mut buffer = framed.clone();
        buffer.extend_from_slice(&framed[..2]);
        assert_eq!(split(&mut buffer).unwrap(), Some(body));
        assert_eq!(split(&mut buffer).unwrap(), None);
        assert_eq!(buffer, [4, 0]);
    }

    #[test]
    fn compression_threshold_like_vanilla() {
        // Below the threshold: a zero data length, then the raw body.
        let small = vec![7u8; 10];
        let framed = encode(&small, Some(256)).unwrap();
        assert_eq!(&framed[..2], &[11, 0]);
        let mut buffer = framed;
        let frame = split(&mut buffer).unwrap().unwrap();
        assert_eq!(decompress(frame, Some(256)).unwrap(), small);
        // At or above: the uncompressed size and a zlib stream.
        let big: Vec<u8> = (0..5000u32).map(|i| (i % 7) as u8).collect();
        let framed = encode(&big, Some(256)).unwrap();
        assert!(framed.len() < big.len());
        let mut buffer = framed;
        let frame = split(&mut buffer).unwrap().unwrap();
        assert_eq!(Reader::new(&frame).varint().unwrap(), 5000);
        assert_eq!(decompress(frame, Some(256)).unwrap(), big);
    }

    #[test]
    fn rejects_bad_compressed_lengths() {
        // Declared size below the threshold is a protocol error.
        let mut frame = vec![10];
        let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
        z.write_all(&[1; 10]).unwrap();
        frame.extend(z.finish().unwrap());
        assert!(decompress(frame, Some(256)).is_err());
        // Declared size that does not match the stream.
        let mut frame = Vec::new();
        write_varint(&mut frame, 300);
        let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
        z.write_all(&[1; 299]).unwrap();
        frame.extend(z.finish().unwrap());
        assert!(decompress(frame, Some(256)).is_err());
    }

    /// One inflater serves every frame, also after a bad one.
    #[test]
    fn the_inflater_is_reused() {
        let mut inflater = Inflater::default();
        let frame = |body: &[u8], declared: usize| {
            let mut frame = Vec::new();
            write_varint(&mut frame, declared as i32);
            let mut z = ZlibEncoder::new(frame, Compression::default());
            z.write_all(body).unwrap();
            z.finish().unwrap()
        };
        for n in [300usize, 70_000, 256, 5000] {
            let body: Vec<u8> = (0..n).map(|i| (i * 7 % 13) as u8).collect();
            match body_of(&frame(&body, n), &mut inflater) {
                Ok(Body::Inflated(out)) => assert_eq!(out, body),
                _ => panic!("{n} bytes did not inflate"),
            }
            // A stream longer than declared, then one shorter.
            assert!(body_of(&frame(&body, n - 1), &mut inflater).is_err());
            assert!(body_of(&frame(&body, n + 1), &mut inflater).is_err());
        }
    }

    fn body_of(frame: &[u8], inflater: &mut Inflater) -> Result<Body> {
        body(frame, Some(256), inflater)
    }

    #[test]
    fn a_noncanonical_length_prefix_still_reads() {
        // The data-length VarInt is read, not measured: zero as `0x80 0x00`.
        assert_eq!(
            decompress(vec![0x80, 0x00, 7, 1, 2], Some(256)).unwrap(),
            [7, 1, 2]
        );
        // And a compressed packet whose size was written wide: 300.
        let body = vec![9; 300];
        let mut frame = vec![0xAC, 0x82, 0x00];
        let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
        z.write_all(&body).unwrap();
        frame.extend(z.finish().unwrap());
        assert_eq!(decompress(frame, Some(256)).unwrap(), body);
    }
}
