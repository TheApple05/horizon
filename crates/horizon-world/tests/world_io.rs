use horizon_core::position::{BlockPos, ChunkPos};
use horizon_world::{
    DATA_VERSION,
    chunk::{BlockState, ChunkData, PalettedContainer},
    compression::Compression,
    nbt::{JavaString, Limits, NamedTag, Tag},
    region::{ChunkRecord, RegionFile, RegionWriter},
};
use std::{
    fs,
    io::{Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

static NEXT: AtomicU32 = AtomicU32::new(0);
struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "horizon-world-test-{}-{stamp}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn region(&self) -> PathBuf {
        self.0.join("r.-1.0.mca")
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn record(len: usize) -> ChunkRecord {
    ChunkRecord {
        compression: Compression::None,
        compressed: vec![37; len],
        timestamp: 0x8000_0001,
    }
}

#[test]
fn inline_batch_uses_live_slots_in_caller_order_including_duplicates() {
    let dir = Directory::new();
    let path = dir.region();
    let a = ChunkPos::new(-32, 0);
    let b = ChunkPos::new(-1, 31);
    let c = ChunkPos::new(-18, 5);
    let mut writer = RegionFile::open_writable(&path, true).unwrap();
    let mut reader = RegionFile::open(&path).unwrap();
    let chunks = [b, a, b, c];
    assert!(reader.read_inline_batch(&[]).unwrap().is_empty());
    let compare = |reader: &mut RegionFile| {
        let batch = reader.read_inline_batch(&chunks).unwrap();
        assert_eq!(batch.len(), chunks.len());
        for (chunk, got) in chunks.into_iter().zip(batch) {
            let expected = reader.read(chunk).unwrap();
            let fields = |v: ChunkRecord| (v.timestamp, v.compression, v.compressed);
            assert_eq!(got.map(fields), expected.map(fields));
        }
    };
    compare(&mut reader);
    writer.write(a, &record(7)).unwrap();
    let mut different = record(23);
    different.compression = Compression::Lz4;
    different.timestamp = 17;
    writer.write(b, &different).unwrap();
    compare(&mut reader);
    writer.clear(a, 13).unwrap();
    different.compressed.fill(39);
    writer.write(b, &different).unwrap();
    compare(&mut reader);
    let marker = path.with_extension("mca.horizon-pending");
    fs::write(&marker, []).unwrap();
    assert!(reader.read_inline_batch(&chunks).is_err());
    fs::remove_file(marker).unwrap();
    compare(&mut reader);
    assert!(reader.read_inline_batch(&[a, ChunkPos::new(0, 0)]).is_err());
}

#[test]
fn inline_batch_caps_work_before_large_or_external_reads() {
    let dir = Directory::new();
    let path = dir.region();
    let a = ChunkPos::new(-32, 0);
    let b = ChunkPos::new(-1, 31);
    let mut region = RegionFile::open_writable(&path, true).unwrap();
    let rejected = |region: &mut RegionFile, chunks: &[ChunkPos]| {
        assert_eq!(
            region.read_inline_batch(chunks).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
    };
    assert_eq!(region.read_inline_batch(&[b; 64]).unwrap().len(), 64);
    rejected(&mut region, &[b; 65]);
    region.write(a, &record(128 * 1024)).unwrap();
    region.write(b, &record(1)).unwrap();
    assert_eq!(region.read_inline_batch(&[a, a]).unwrap().len(), 2);
    rejected(&mut region, &[a, b, a]);
    region.write(a, &record(256 * 1024 + 1)).unwrap();
    rejected(&mut region, &[a]);
    assert_eq!(
        region.read(a).unwrap().unwrap().compressed.len(),
        256 * 1024 + 1
    );
    region.write(a, &record(256 * 4096)).unwrap();
    assert_eq!(
        region.read(a).unwrap().unwrap().compressed.len(),
        256 * 4096
    );
    fs::remove_file(dir.0.join("c.-32.0.mcc")).unwrap();
    // A missing external body would return NotFound if this path opened it.
    rejected(&mut region, &[b, a]);
    assert_eq!(
        region.read(a).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
}

#[test]
fn external_threshold_negative_coordinates_and_timestamps_roundtrip() {
    let dir = Directory::new();
    let a = ChunkPos::new(-32, 0);
    let b = ChunkPos::new(-1, 31);
    let inline = record(255 * 4096 - 5);
    let external = record(255 * 4096 - 4);
    let mut writer = RegionWriter::create(dir.region()).unwrap();
    writer.write(a, &inline).unwrap();
    writer.write(b, &external).unwrap();
    writer.finish().unwrap();
    assert!(!dir.0.join("c.-32.0.mcc").exists());
    assert!(dir.0.join("c.-1.31.mcc").exists());
    let mut reader = RegionFile::open(dir.region()).unwrap();
    assert_eq!(
        reader.chunks().collect::<Vec<_>>(),
        [(a, inline.timestamp), (b, external.timestamp)]
    );
    for (pos, expected) in [(a, inline), (b, external)] {
        for actual in [
            reader.read(pos).unwrap().unwrap(),
            RegionFile::read_chunk(dir.region(), pos).unwrap().unwrap(),
        ] {
            assert_eq!(actual.compression, expected.compression);
            assert_eq!(actual.compressed, expected.compressed);
            assert_eq!(actual.timestamp, expected.timestamp);
        }
    }
    assert!(reader.read(ChunkPos::new(-31, 0)).unwrap().is_none());
    assert!(reader.read(ChunkPos::new(0, 0)).is_err());
    assert!(RegionFile::read_chunk(dir.region(), ChunkPos::new(0, 0)).is_err());
}

#[test]
fn one_chunk_read_distinguishes_absent_offsets_from_truncated_records() {
    use std::io::ErrorKind;
    let dir = Directory::new();
    let path = dir.region();
    // Last slot, so the timestamp ends exactly at the header boundary.
    let p = ChunkPos::new(-1, 31);
    let mut image = vec![0u8; 8192];
    image[4092..4096].copy_from_slice(&513u32.to_be_bytes());
    image[8188..8192].copy_from_slice(&123456u32.to_be_bytes());
    image.extend_from_slice(&[0, 0, 0, 4, 3, 6, 7, 8]);
    for n in [
        0, 4096, 4100, 8188, 8191, 8192, 8193, 8196, 8197, 8199, 8200,
    ] {
        fs::write(&path, &image[..n]).unwrap();
        let mut handle = RegionFile::open(&path).unwrap();
        for result in [handle.read(p), RegionFile::read_chunk(&path, p)] {
            match n {
                0..8192 => assert!(result.unwrap().is_none()),
                8192..8200 => assert_eq!(result.unwrap_err().kind(), ErrorKind::UnexpectedEof),
                _ => {
                    let record = result.unwrap().unwrap();
                    assert_eq!(record.timestamp, 123456);
                    assert_eq!(record.compression, Compression::None);
                    assert_eq!(record.compressed, [6, 7, 8]);
                }
            }
        }
    }
    for location in [0u32, 257, 512, 769, u32::MAX] {
        image[4092..4096].copy_from_slice(&location.to_be_bytes());
        fs::write(&path, &image).unwrap();
        assert!(RegionFile::read_chunk(&path, p).unwrap().is_none());
    }
}

#[test]
fn in_place_writes_reuse_freed_sectors_and_keep_other_chunks() {
    let dir = Directory::new();
    let (a, b, c) = (
        ChunkPos::new(-32, 0),
        ChunkPos::new(-31, 0),
        ChunkPos::new(-1, 31),
    );
    let mut region = RegionFile::open_writable(dir.region(), true).unwrap();
    // RegionBitmap: a at sectors 2..4, b at 4.
    region.write(a, &record(2 * 4096 - 5)).unwrap();
    region.write(b, &record(100)).unwrap();
    let sectors = |path: &Path| fs::metadata(path).unwrap().len() / 4096;
    assert_eq!(sectors(&dir.region()), 5);
    // a grows: it moves past b, and its two old sectors are free again.
    region.write(a, &record(3 * 4096 - 5)).unwrap();
    assert_eq!(sectors(&dir.region()), 8);
    // c fits in a's old sectors; then an oversized c goes to its .mcc file
    // (a one-sector stub, at the end: sector 8) and back inline (sector 2).
    region.write(c, &record(2 * 4096 - 5)).unwrap();
    assert_eq!(sectors(&dir.region()), 8);
    region.write(c, &record(256 * 4096)).unwrap();
    assert!(dir.0.join("c.-1.31.mcc").exists());
    region.write(c, &record(10)).unwrap();
    assert!(!dir.0.join("c.-1.31.mcc").exists());
    assert!(region.clear(b, 7).unwrap());
    assert!(!region.clear(b, 7).unwrap());
    region.sync().unwrap();
    drop(region);
    let mut reader = RegionFile::open(dir.region()).unwrap();
    assert_eq!(reader.chunks().map(|(p, _)| p).collect::<Vec<_>>(), [a, c]);
    assert_eq!(
        reader.read(a).unwrap().unwrap().compressed,
        record(3 * 4096 - 5).compressed
    );
    assert_eq!(
        reader.read(c).unwrap().unwrap().compressed,
        record(10).compressed
    );
    assert!(reader.read(b).unwrap().is_none());
    // Reopened, the bitmap holds the chunks' sectors: new chunks take the
    // first free runs (sectors 3 and 4), not theirs.
    let mut region = RegionFile::open_writable(dir.region(), false).unwrap();
    region.write(b, &record(4096 - 5)).unwrap();
    region
        .write(ChunkPos::new(-30, 0), &record(4096 - 5))
        .unwrap();
    drop(region);
    let mut reader = RegionFile::open(dir.region()).unwrap();
    assert_eq!(
        reader.read(a).unwrap().unwrap().compressed,
        record(3 * 4096 - 5).compressed
    );
    assert_eq!(
        reader.read(c).unwrap().unwrap().compressed,
        record(10).compressed
    );
    assert_eq!(
        reader.read(b).unwrap().unwrap().compressed,
        record(4096 - 5).compressed
    );
    assert_eq!(sectors(&dir.region()), 9);
}

#[test]
fn failed_writer_cannot_commit_and_removes_its_own_external_files() {
    let dir = Directory::new();
    let mut writer = RegionWriter::create(dir.region()).unwrap();
    writer
        .write(ChunkPos::new(-1, 0), &record(1_100_000))
        .unwrap();
    assert!(dir.0.join("c.-1.0.mcc").exists());
    assert!(writer.write(ChunkPos::new(0, 0), &record(4)).is_err());
    assert!(writer.finish().is_err());
    assert!(!dir.region().exists());
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
}

#[test]
fn existing_external_and_concurrent_destination_are_preserved() {
    let dir = Directory::new();
    let external = dir.0.join("c.-1.0.mcc");
    fs::write(&external, b"owned by someone else").unwrap();
    let mut writer = RegionWriter::create(dir.region()).unwrap();
    assert!(
        writer
            .write(ChunkPos::new(-1, 0), &record(1_100_000))
            .is_err()
    );
    drop(writer);
    assert_eq!(fs::read(&external).unwrap(), b"owned by someone else");
    let mut writer = RegionWriter::create(dir.region()).unwrap();
    writer.write(ChunkPos::new(-32, 0), &record(3)).unwrap();
    fs::write(dir.region(), b"another writer won").unwrap();
    assert!(writer.finish().is_err());
    assert_eq!(fs::read(dir.region()).unwrap(), b"another writer won");
    assert!(RegionWriter::create(dir.region()).is_err());
}

fn malformed_region(path: &Path, first: u32, second: u32, payload_len: u32, codec: u8) {
    let mut file = fs::File::create(path).unwrap();
    file.set_len(12288).unwrap();
    file.write_all(&first.to_be_bytes()).unwrap();
    file.write_all(&second.to_be_bytes()).unwrap();
    file.seek(SeekFrom::Start(8192)).unwrap();
    file.write_all(&payload_len.to_be_bytes()).unwrap();
    file.write_all(&[codec]).unwrap();
}

#[test]
fn corrupt_allocations_are_dropped_and_bad_payloads_fail() {
    let dir = Directory::new();
    // RegionFile's constructor drops (and logs) entries whose sector overlaps the
    // header, that have no sectors or that start past the end of the file; it
    // does not check overlaps between chunks.
    for (first, second, chunks) in [(257, 0, 0), (512, 0, 0), (1025, 0, 0), (513, 513, 2)] {
        malformed_region(&dir.region(), first, second, 1, 3);
        let reader = RegionFile::open(dir.region()).unwrap();
        assert_eq!(reader.chunks().count(), chunks);
    }
    // An empty or truncated file reads as a region without chunks.
    fs::write(dir.region(), b"").unwrap();
    assert_eq!(RegionFile::open(dir.region()).unwrap().chunks().count(), 0);
    fs::write(dir.region(), [0, 0, 2, 1]).unwrap();
    assert_eq!(RegionFile::open(dir.region()).unwrap().chunks().count(), 0);
    for (len, codec) in [
        (0, 3),
        (4093, 3),
        (u32::MAX, 3),
        (1, 127),
        (2, 131),
        (1, 131),
    ] {
        malformed_region(&dir.region(), 513, 0, len, codec);
        let mut reader = RegionFile::open(dir.region()).unwrap();
        assert!(reader.read(ChunkPos::new(-32, 0)).is_err());
        assert!(RegionFile::read_chunk(dir.region(), ChunkPos::new(-32, 0)).is_err());
    }
}

#[test]
fn chunk_storage_edit_preserves_unknown_fields_and_other_blocks() {
    let palette =
        PalettedContainer::uniform(Tag::String(JavaString::from("minecraft:air")), 4096, 4)
            .unwrap();
    let root = NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            ("xPos", Tag::Int(-1)),
            ("zPos", Tag::Int(-1)),
            ("extra", Tag::ByteArray(vec![1, 2, 3])),
            (
                "sections",
                Tag::List(vec![Tag::compound([
                    ("Y", Tag::Byte(-4)),
                    ("block_states", palette.to_nbt()),
                    ("unknown", Tag::Long(99)),
                ])]),
            ),
        ]),
    };
    let mut chunk = ChunkData::new(root).unwrap();
    let p = BlockPos::new(-1, -64, -1);
    let state = BlockState {
        name: "minecraft:oak_log".to_owned(),
        properties: [("axis".to_owned(), "x".to_owned())].into(),
    };
    assert_eq!(
        chunk.set_block_data(p, state.clone()).unwrap().name,
        "minecraft:air"
    );
    assert_eq!(chunk.block(p).unwrap(), Some(state));
    assert_eq!(
        chunk.block(p.offset(-1, 0, 0)).unwrap().unwrap().name,
        "minecraft:air"
    );
    assert!(
        chunk
            .set_block_data(
                p.offset(1, 0, 0),
                BlockState {
                    name: "minecraft:stone".into(),
                    properties: Default::default()
                }
            )
            .is_err()
    );
    let root = chunk.into_nbt();
    assert_eq!(root.tag.get("extra"), Some(&Tag::ByteArray(vec![1, 2, 3])));
    let Some(Tag::List(sections)) = root.tag.get("sections") else {
        panic!()
    };
    assert_eq!(sections[0].get("unknown"), Some(&Tag::Long(99)));
    let record = ChunkRecord::from_nbt(&root, Compression::Lz4, 17, Limits::default()).unwrap();
    assert_eq!(record.nbt(Limits::default()).unwrap(), root);
}

/// Saving one chunk into a full region: the whole file rewritten (every
/// chunk read and written again, then the new file published), against
/// vanilla's in-place write. Run with --ignored --nocapture.
#[test]
#[ignore = "microbenchmark; run with --ignored --nocapture"]
fn benchmark_saving_into_a_full_region() {
    let dir = Directory::new();
    let chunks: Vec<ChunkPos> = (0..1024)
        .map(|i| ChunkPos::new(-32 + i % 32, i / 32))
        .collect();
    // About what a compressed overworld chunk weighs: two sectors.
    let saved = record(6000);
    let mut region = RegionFile::open_writable(dir.region(), true).unwrap();
    for &c in &chunks {
        region.write(c, &saved).unwrap();
    }
    region.sync().unwrap();
    drop(region);
    let rounds = 100;
    let start = std::time::Instant::now();
    for round in 0..rounds {
        let changed = chunks[round * 7 % 1024];
        let mut existing = RegionFile::open(dir.region()).unwrap();
        let mut records = Vec::new();
        for (p, _) in existing.chunks().collect::<Vec<_>>() {
            let r = if p == changed {
                saved.clone()
            } else {
                existing.read(p).unwrap().unwrap()
            };
            records.push((p, r));
        }
        let staging = dir.0.join("staging");
        fs::create_dir_all(&staging).unwrap();
        let temporary = staging.join("r.-1.0.mca");
        let _ = fs::remove_file(&temporary);
        let mut writer = RegionWriter::create(&temporary).unwrap();
        for (p, r) in &records {
            writer.write(*p, r).unwrap();
        }
        writer.finish().unwrap();
        fs::rename(&temporary, dir.region()).unwrap();
    }
    let rewrite = start.elapsed() / rounds as u32;
    let mut region = RegionFile::open_writable(dir.region(), false).unwrap();
    let start = std::time::Instant::now();
    for round in 0..rounds {
        region.write(chunks[round * 7 % 1024], &saved).unwrap();
        region.sync().unwrap();
    }
    let in_place = start.elapsed() / rounds as u32;
    println!("one chunk into a full region: rewrite {rewrite:?}, in place {in_place:?}");
}

#[test]
fn chunk_field_points_to_the_last_direct_child_in_the_original_bytes() {
    // Root "s" occurs twice. A nested "s" and a copy after the root
    // must not replace the second one. The two direct payloads are equal
    // but carry different types (Int and Float).
    let first = [3, 0, 1, b's', 0, 0, 0, 7];
    let last = [5, 0, 1, b's', 0, 0, 0, 7];
    let mut data = vec![10, 0, 0];
    data.extend(first);
    let start = data.len();
    data.extend(last);
    data.extend([10, 0, 1, b't']);
    data.extend(first);
    data.extend([0, 0]);
    let used = data.len();
    data.extend(first);
    let mut bytes = vec![0xff; 4096];
    let limits = Limits::default();
    for compression in [
        Compression::None,
        Compression::Gzip,
        Compression::Zlib,
        Compression::Lz4,
    ] {
        let record = |raw: &[u8]| ChunkRecord {
            compression,
            compressed: compression.encode(raw).unwrap(),
            timestamp: 0,
        };
        let chunk = record(&data);
        let (root, range) = chunk.nbt_into(limits, &mut bytes, Some("s")).unwrap();
        assert_eq!(root.tag.get("s"), Some(&Tag::Float(7)));
        let range = range.unwrap();
        assert_eq!(range, start..start + last.len());
        assert_eq!(&bytes[range], &last);
        assert_eq!(root, chunk.nbt(limits).unwrap());
        assert!(
            chunk
                .nbt_into(limits, &mut bytes, Some("missing"))
                .unwrap()
                .1
                .is_none()
        );
        for end in [0, start + 1, used - 1] {
            assert!(
                record(&data[..end])
                    .nbt_into(limits, &mut bytes, Some("s"))
                    .is_err()
            );
        }
        for limits in [
            Limits {
                max_depth: 1,
                ..limits
            },
            Limits {
                max_nodes: 3,
                ..limits
            },
            Limits {
                max_bytes: used - 1,
                ..limits
            },
        ] {
            assert!(chunk.nbt_into(limits, &mut bytes, Some("s")).is_err());
        }
    }
}

/// `RegionFileStorage.read` reads the root straight off the decompressing
/// stream (#5064): bytes after it and a damaged stream past it are never read,
/// so the chunk loads. A root cut short still fails.
#[test]
fn a_chunk_loads_whatever_follows_its_root() {
    let root = NamedTag {
        name: JavaString::default(),
        tag: Tag::compound([("x", Tag::Int(7))]),
    };
    let bytes = horizon_world::nbt::write_named(&root, Limits::saved()).unwrap();
    let record = |compression: Compression, compressed: Vec<u8>| ChunkRecord {
        compression,
        compressed,
        timestamp: 0,
    };
    let with = |tail: &[u8]| [bytes.as_slice(), tail].concat();
    let filler: Vec<u8> = (0..70_000).map(|i| (i * 31) as u8).collect();
    let mut zlib_tail = Compression::Zlib.encode(&with(&filler)).unwrap();
    let end = zlib_tail.len();
    zlib_tail[end - 4..].copy_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
    let mut lz4_tail = Compression::Lz4.encode(&with(&filler)).unwrap();
    // The second block's checksum: the first block holds the root.
    let second = 21 + u32::from_le_bytes(lz4_tail[9..13].try_into().unwrap()) as usize;
    lz4_tail[second + 17] ^= 0xff;
    for (name, chunk) in [
        (
            "uncompressed, a byte after",
            record(Compression::None, with(&[0xff])),
        ),
        (
            "zlib, junk after",
            record(
                Compression::Zlib,
                Compression::Zlib.encode(&with(b"junk")).unwrap(),
            ),
        ),
        (
            "gzip, junk after",
            record(
                Compression::Gzip,
                Compression::Gzip.encode(&with(b"junk")).unwrap(),
            ),
        ),
        (
            "zlib, damaged checksum",
            record(Compression::Zlib, zlib_tail),
        ),
        (
            "lz4, damaged second block",
            record(Compression::Lz4, lz4_tail),
        ),
    ] {
        assert_eq!(chunk.nbt(Limits::saved()).unwrap(), root, "{name}");
        let mut scratch = Vec::new();
        let (parsed, range) = chunk
            .nbt_into(Limits::saved(), &mut scratch, Some("x"))
            .unwrap();
        assert_eq!(parsed, root, "{name}");
        assert_eq!(&scratch[range.unwrap()], &bytes[3..bytes.len() - 1]);
    }
    let cut = Compression::Zlib.encode(&bytes[..bytes.len() - 2]).unwrap();
    assert!(record(Compression::Zlib, cut).nbt(Limits::saved()).is_err());
}

/// `RegionFile.write` rewrites both header sectors from memory
/// (`writeHeader`), so entries the constructor dropped as invalid (#5064:
/// overlapping the header, empty, past the end) are zero on disk afterwards;
/// their timestamps stay. Vanilla 26.3 leaves this file with these bytes.
#[test]
fn a_chunk_write_rewrites_the_whole_region_header() {
    let dir = Directory::new();
    let mut header = vec![0u8; 8192];
    header[20..24].copy_from_slice(&[0, 0, 1, 1]); // slot 5: sector 1
    header[200..204].copy_from_slice(&[0, 0, 5, 0]); // slot 50: no sectors
    header[400..404].copy_from_slice(&[0, 0, 0x64, 1]); // slot 100: past the end
    header[4096 + 20..4096 + 24].copy_from_slice(&12345u32.to_be_bytes());
    fs::write(dir.region(), &header).unwrap();
    let root = NamedTag {
        name: JavaString::default(),
        tag: Tag::compound([("x", Tag::Int(7))]),
    };
    let record = ChunkRecord::from_nbt(&root, Compression::Zlib, 1, Limits::saved()).unwrap();
    let mut region = RegionFile::open_writable(dir.region(), false).unwrap();
    region.write(ChunkPos::new(-32, 0), &record).unwrap();
    drop(region);
    let bytes = fs::read(dir.region()).unwrap();
    assert_eq!(bytes[0..4], [0, 0, 2, 1]);
    for slot in [5, 50, 100] {
        assert_eq!(bytes[slot * 4..slot * 4 + 4], [0; 4], "slot {slot}");
    }
    assert_eq!(bytes[4096 + 20..4096 + 24], 12345u32.to_be_bytes());
}

#[test]
fn location_sector_matches_every_slot_without_requiring_a_payload() {
    let dir = Directory::new();
    let path = dir.region();
    assert_eq!(
        RegionFile::chunk_mask(&path).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    for len in [0, 3, 4095, 4096, 8191, 8192, 8193, 3 * 4096, 4 * 4096 - 1] {
        let mut bytes = vec![0u8; 4 * 4096];
        for (i, word) in bytes[..4096].chunks_exact_mut(4).enumerate() {
            let location: u32 = [0, 1, 257, 512, 513, 767, 769, 1025, u32::MAX][i % 9];
            word.copy_from_slice(&location.to_be_bytes());
        }
        bytes[4096..8192].fill(255);
        fs::write(&path, &bytes[..len]).unwrap();
        let bits = RegionFile::chunk_mask(&path).unwrap();
        let mut seen = [false; 1024];
        for (chunk, _) in RegionFile::open(&path).unwrap().chunks() {
            seen[(chunk.x + 32 + chunk.z * 32) as usize] = true;
        }
        for (i, observed) in seen.into_iter().enumerate() {
            let expected = match i % 9 {
                4 | 5 => len >= 8192,
                6 => len >= 12288,
                _ => false,
            };
            assert_eq!(observed, expected, "full open at {len} slot {i}");
            assert_eq!(
                bits[i / 64] & (1 << (i % 64)) != 0,
                expected,
                "mask at {len} slot {i}"
            );
        }
    }
}

#[test]
fn clearing_first_after_reopen_preserves_the_other_allocations() {
    let dir = Directory::new();
    let a = ChunkPos::new(-32, 0);
    let b = ChunkPos::new(-31, 0);
    let c = ChunkPos::new(-1, 31);
    {
        let mut file = RegionFile::open_writable(dir.region(), true).unwrap();
        file.write(a, &record(7)).unwrap();
        file.write(b, &record(4500)).unwrap();
    }
    let mut file = RegionFile::open_writable(dir.region(), false).unwrap();
    assert!(file.clear(a, 2).unwrap());
    file.write(c, &record(8000)).unwrap();
    drop(file);
    let mut reader = RegionFile::open(dir.region()).unwrap();
    assert!(reader.read(a).unwrap().is_none());
    assert_eq!(
        reader.read(b).unwrap().unwrap().compressed,
        record(4500).compressed
    );
    assert_eq!(
        reader.read(c).unwrap().unwrap().compressed,
        record(8000).compressed
    );
}

#[test]
fn a_shared_sector_is_free_only_after_its_last_owner_leaves() {
    let dir = Directory::new();
    let path = dir.region();
    let pos = |i| ChunkPos::new(-32 + i, 0);
    for owners in [2, 3] {
        let mut bytes = vec![0; 3 * 4096];
        for i in 0..owners {
            bytes[4 * i..4 * i + 4].copy_from_slice(&[0, 0, 2, 1]);
        }
        bytes[4096..4100].copy_from_slice(&8u32.to_be_bytes());
        bytes[8192..8198].copy_from_slice(&[0, 0, 0, 2, 3, 11]);
        fs::write(&path, bytes).unwrap();
        let mut file = RegionFile::open_writable(&path, false).unwrap();
        for i in 1..owners as i32 {
            assert!(file.clear(pos(i), 99).unwrap());
            file.write(pos(4 + i), &record(1)).unwrap();
            let mut fresh = RegionFile::open(&path).unwrap();
            let survivor = fresh.read(pos(0)).unwrap().unwrap();
            assert_eq!(survivor.compressed, [11]);
            assert_eq!(survivor.timestamp, 8);
        }
        assert!(file.clear(pos(0), 100).unwrap());
        file.write(pos(7), &record(1)).unwrap();
        assert_eq!(fs::read(&path).unwrap()[28..32], [0, 0, 2, 1]);
    }
}

#[test]
fn rewriting_a_partly_shared_run_releases_only_its_unshared_prefix() {
    let dir = Directory::new();
    // The first chunk claims 2..5 and the second claims 3..6.
    let mut bytes = vec![0; 6 * 4096];
    bytes[..8].copy_from_slice(&[0, 0, 2, 3, 0, 0, 3, 3]);
    bytes[8192..8198].copy_from_slice(&[0, 0, 0, 2, 3, 42]);
    bytes[12288..12294].copy_from_slice(&[0, 0, 0, 2, 3, 11]);
    fs::write(dir.region(), bytes).unwrap();
    let mut file = RegionFile::open_writable(dir.region(), false).unwrap();
    file.write(ChunkPos::new(-32, 0), &record(1)).unwrap();
    file.write(ChunkPos::new(-30, 0), &record(1)).unwrap();
    file.write(ChunkPos::new(-29, 0), &record(4096)).unwrap();
    let mut fresh = RegionFile::open(dir.region()).unwrap();
    assert_eq!(
        fresh
            .read(ChunkPos::new(-31, 0))
            .unwrap()
            .unwrap()
            .compressed,
        [11]
    );
    let bytes = fs::read(dir.region()).unwrap();
    assert_eq!(
        &bytes[..16],
        &[0, 0, 6, 1, 0, 0, 3, 3, 0, 0, 2, 1, 0, 0, 7, 2]
    );
}

#[test]
fn rejected_read_only_writes_leave_external_data_unchanged() {
    let dir = Directory::new();
    let pos = ChunkPos::new(-32, 0);
    let mut original = record(256 * 4096);
    original.compressed.fill(11);
    let mut writer = RegionFile::open_writable(dir.region(), true).unwrap();
    writer.write(pos, &original).unwrap();
    drop(writer);
    let before = fs::read(dir.region()).unwrap();
    let mut reader = RegionFile::open(dir.region()).unwrap();
    assert!(reader.write(pos, &record(256 * 4096)).is_err());
    let bytes = fs::read(dir.0.join("c.-32.0.mcc")).unwrap();
    assert_eq!(bytes[0], 11, "a rejected write published the new body");
    assert!(bytes == original.compressed);
    assert!(fs::read(dir.region()).unwrap() == before);
    let mut fresh = RegionFile::open(dir.region()).unwrap();
    assert!(fresh.read(pos).unwrap().unwrap().compressed == original.compressed);
}

#[test]
fn rejected_clear_preserves_the_live_index() {
    let dir = Directory::new();
    let pos = ChunkPos::new(-32, 0);
    let mut writer = RegionFile::open_writable(dir.region(), true).unwrap();
    writer.write(pos, &record(31)).unwrap();
    let mut reader = RegionFile::open(dir.region()).unwrap();
    let before = reader.chunks().collect::<Vec<_>>();
    assert!(reader.clear(pos, 8).is_err());
    assert_eq!(reader.chunks().collect::<Vec<_>>(), before);
    assert_eq!(reader.read(pos).unwrap().unwrap().compressed, [37; 31]);
}

#[test]
fn replacing_external_data_leaves_unowned_staging_files_alone() {
    let dir = Directory::new();
    let pos = ChunkPos::new(-32, 0);
    let stale = dir.0.join(".c.-32.0.mcc.tmp");
    fs::write(&stale, b"unfinished").unwrap();
    let mut writer = RegionFile::open_writable(dir.region(), true).unwrap();
    writer.write(pos, &record(256 * 4096)).unwrap();
    assert_eq!(fs::read(&stale).unwrap(), b"unfinished");
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 3);
    assert_eq!(
        writer.read(pos).unwrap().unwrap().compressed.len(),
        256 * 4096
    );
}

#[test]
fn interrupted_external_publication_blocks_use_without_replacing_the_evidence() {
    let dir = Directory::new();
    let path = dir.region();
    let pending = dir.0.join("r.-1.0.mca.horizon-pending");
    let busy = std::io::ErrorKind::WouldBlock;
    fs::write(&pending, b"preserve").unwrap();
    assert_eq!(
        RegionFile::open_writable(&path, true).err().unwrap().kind(),
        busy
    );
    assert!(RegionWriter::create(&path).is_err());
    assert!(!path.exists());
    fs::remove_file(&pending).unwrap();

    let p = ChunkPos::new(-32, 0);
    let mut writer = RegionFile::open_writable(&path, true).unwrap();
    writer.write(p, &record(41)).unwrap();
    let image = fs::read(&path).unwrap();
    let mut reader = RegionFile::open(&path).unwrap();
    for bytes in [b"".as_slice(), b"preserve"] {
        fs::write(&pending, bytes).unwrap();
        assert_eq!(reader.read(p).unwrap_err().kind(), busy);
        assert_eq!(RegionFile::read_chunk(&path, p).unwrap_err().kind(), busy);
        assert_eq!(RegionFile::open(&path).err().unwrap().kind(), busy);
        assert_eq!(RegionFile::chunk_mask(&path).unwrap_err().kind(), busy);
        assert_eq!(writer.clear(p, 20).unwrap_err().kind(), busy);
        assert_eq!(writer.write(p, &record(9)).unwrap_err().kind(), busy);
        assert!(writer.write(p, &record(256 * 4096)).is_err());
        assert_eq!(fs::read(&path).unwrap(), image);
        assert_eq!(fs::read(&pending).unwrap(), bytes);
        fs::remove_file(&pending).unwrap();
        assert_eq!(
            reader.read(p).unwrap().unwrap().compressed,
            record(41).compressed
        );
    }
}

#[test]
fn mixed_batches_match_sequential_updates_across_inline_and_external_records() {
    let seq = Directory::new();
    let batch = Directory::new();
    let mut a = RegionFile::open_writable(seq.region(), true).unwrap();
    let mut b = RegionFile::open_writable(batch.region(), true).unwrap();
    let pos = |i: i32| ChunkPos::new(-32 + i % 32, i / 32);
    assert!(!b.update_batch(&[(pos(0), None)], 8).unwrap());
    let mut updates = Vec::new();
    for i in 0..36 {
        let mut next = record(if matches!(i, 2 | 16 | 35) {
            256 * 4096
        } else {
            31
        });
        next.timestamp = i as u32 + 1;
        next.compressed.fill(i as u8);
        updates.push((pos(i), Some(next)));
    }
    updates.extend([
        (pos(2), None),
        (pos(38), None),
        (pos(16), Some(record(17))),
        (pos(17), None),
        (pos(0), Some(record(7))),
    ]);
    for (p, r) in &updates {
        if let Some(r) = r {
            a.write(*p, r).unwrap();
        } else {
            a.clear(*p, 90).unwrap();
        }
    }
    assert!(b.update_batch(&updates, 90).unwrap());
    assert!(fs::read(seq.region()).unwrap() == fs::read(batch.region()).unwrap());
    assert_eq!(
        a.chunks().collect::<Vec<_>>(),
        b.chunks().collect::<Vec<_>>()
    );
    let mut reopened = RegionFile::open(batch.region()).unwrap();
    for i in 0..39 {
        let snapshot = |r: ChunkRecord| (r.timestamp, r.compression, r.compressed);
        assert!(
            a.read(pos(i)).unwrap().map(snapshot) == reopened.read(pos(i)).unwrap().map(snapshot)
        );
    }
    assert_eq!(fs::read_dir(&batch.0).unwrap().count(), 2);
}

#[test]
fn batch_error_keeps_earlier_commits_and_does_not_touch_later_entries() {
    let dir = Directory::new();
    let mut writer = RegionFile::open_writable(dir.region(), true).unwrap();
    let first = ChunkPos::new(-32, 0);
    let second = ChunkPos::new(-31, 0);
    let last = ChunkPos::new(-30, 0);
    writer.write(second, &record(13)).unwrap();
    // A file operation that fails even when the process has elevated privileges.
    let blocked = dir.0.join("c.-31.0.mcc");
    fs::create_dir(&blocked).unwrap();
    let updates = [
        (first, Some(record(9))),
        (second, None),
        (last, Some(record(11))),
    ];
    assert!(writer.update_batch(&updates, 89).is_err());
    let mut reader = RegionFile::open(dir.region()).unwrap();
    assert_eq!(reader.read(first).unwrap().unwrap().compressed, [37; 9]);
    assert_eq!(reader.read(second).unwrap().unwrap().compressed, [37; 13]);
    assert!(reader.read(last).unwrap().is_none());
    assert!(blocked.is_dir());
    fs::remove_dir(blocked).unwrap();
    assert!(writer.update_batch(&updates[1..], 90).unwrap());
    assert!(reader.read(second).unwrap().is_none());
    assert_eq!(reader.read(last).unwrap().unwrap().compressed, [37; 11]);
}

#[test]
fn failed_external_publication_releases_the_reservation_for_retry() {
    let dir = Directory::new();
    let pos = ChunkPos::new(-32, 0);
    let external = dir.0.join("c.-32.0.mcc");
    let mut writer = RegionFile::open_writable(dir.region(), true).unwrap();
    writer.write(pos, &record(39)).unwrap();
    // An existing directory cannot be replaced with a regular file.
    fs::create_dir(&external).unwrap();
    let mut next = record(256 * 4096);
    next.timestamp = 5;
    for _ in 0..3 {
        assert!(writer.write(pos, &next).is_err());
        assert!(external.is_dir());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
        let mut fresh = RegionFile::open(dir.region()).unwrap();
        assert_eq!(fresh.read(pos).unwrap().unwrap().compressed, [37; 39]);
        assert_eq!(writer.read(pos).unwrap().unwrap().compressed, [37; 39]);
    }
    fs::remove_dir(&external).unwrap();
    writer.write(pos, &next).unwrap();
    assert_eq!(&fs::read(dir.region()).unwrap()[..4], &[0, 0, 3, 1]);
    next.compressed.fill(91);
    next.timestamp += 1;
    writer.write(pos, &next).unwrap();
    let mut fresh = RegionFile::open(dir.region()).unwrap();
    let saved = fresh.read(pos).unwrap().unwrap();
    assert_eq!(saved.timestamp, 6);
    assert!(saved.compressed == next.compressed);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
}

#[test]
fn rejected_external_cleanup_keeps_the_old_chunk_until_retry() {
    for clear in [false, true] {
        let dir = Directory::new();
        let chunk = ChunkPos::new(-32, 0);
        let sibling = ChunkPos::new(-31, 0);
        let sidecar = dir.0.join("c.-32.0.mcc");
        let mut region = RegionFile::open_writable(dir.region(), true).unwrap();
        let mut original = record(256 * 4096);
        original.timestamp = 10;
        region.write(chunk, &original).unwrap();
        let before = fs::read(dir.region()).unwrap();
        let change = |region: &mut RegionFile| {
            if clear {
                region.clear(chunk, 20)
            } else {
                let mut inline = record(25);
                inline.timestamp = 20;
                region.write(chunk, &inline).map(|_| true)
            }
        };
        // Deny deletion using the real Windows sharing mode. On other
        // platforms a directory at the same path also rejects remove_file.
        #[cfg(windows)]
        let blocked = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .read(true)
                .share_mode(1 | 2)
                .open(&sidecar)
                .unwrap()
        };
        #[cfg(not(windows))]
        {
            fs::rename(&sidecar, dir.0.join("held")).unwrap();
            fs::create_dir(&sidecar).unwrap();
        }
        assert!(change(&mut region).is_err());
        #[cfg(windows)]
        drop(blocked);
        #[cfg(not(windows))]
        {
            fs::remove_dir(&sidecar).unwrap();
            fs::rename(dir.0.join("held"), &sidecar).unwrap();
        }
        assert!(fs::read(dir.region()).unwrap()[..8192] == before[..8192]);
        let check = |file: &mut RegionFile| {
            let saved = file.read(chunk).unwrap().unwrap();
            assert_eq!(saved.timestamp, 10);
            assert!(saved.compressed == original.compressed);
        };
        check(&mut region);
        check(&mut RegionFile::open(dir.region()).unwrap());
        region.write(sibling, &record(7)).unwrap();
        // The sibling gets sector 3 even if the rejected write reserved it.
        assert_eq!(&fs::read(dir.region()).unwrap()[4..8], &[0, 0, 3, 1]);
        check(&mut RegionFile::open(dir.region()).unwrap());
        assert!(change(&mut region).unwrap());
        assert!(!sidecar.exists());
        let mut fresh = RegionFile::open(dir.region()).unwrap();
        assert_eq!(fresh.read(sibling).unwrap().unwrap().compressed, [37; 7]);
        let final_chunk = fresh.read(chunk).unwrap();
        if clear {
            assert!(final_chunk.is_none());
        } else {
            let saved = final_chunk.unwrap();
            assert_eq!(saved.timestamp, 20);
            assert_eq!(saved.compressed, [37; 25]);
        }
    }
}

#[test]
fn rejected_growth_does_not_revive_a_location_past_eof() {
    for len in [8192, 19, 0] {
        let dir = Directory::new();
        let path = dir.region();
        let mut original = vec![0; len];
        if len > 0 {
            // Sector 3 is ignored on open, but a new sector at 2 would put
            // this location exactly at EOF, which is accepted on reopen.
            original[4..8].copy_from_slice(&[0, 0, 3, 1]);
        }
        fs::write(&path, &original).unwrap();
        let occupied = dir.0.join("c.-32.0.mcc");
        fs::create_dir(&occupied).unwrap();
        let chunk = ChunkPos::new(-32, 0);
        let mut region = RegionFile::open_writable(&path, false).unwrap();
        assert_eq!(region.chunks().count(), 0);
        assert!(region.write(chunk, &record(256 * 4096)).is_err());
        assert!(occupied.is_dir());
        assert_eq!(RegionFile::open(&path).unwrap().chunks().count(), 0);
        assert!(fs::read(&path).unwrap() == original);
        fs::remove_dir(occupied).unwrap();
        region.write(chunk, &record(23)).unwrap();
        let mut fresh = RegionFile::open(&path).unwrap();
        assert_eq!(fresh.chunks().count(), 1);
        assert_eq!(fresh.read(chunk).unwrap().unwrap().compressed, [37; 23]);
    }
}

#[test]
fn retained_reader_follows_the_slot_through_moves_reuse_and_clear() {
    let dir = Directory::new();
    let path = dir.region();
    let a = ChunkPos::new(-32, 0);
    let b = ChunkPos::new(-1, 31);
    let mut writer = RegionFile::open_writable(&path, true).unwrap();
    let mut early = RegionFile::open(&path).unwrap();
    writer.write(a, &record(9)).unwrap();
    let mut late = RegionFile::open(&path).unwrap();
    let mut external = record(256 * 4096);
    external.timestamp = 20;
    external.compression = Compression::Lz4;
    writer.write(a, &external).unwrap();
    writer.write(b, &record(11)).unwrap();
    for reader in [&mut late, &mut early] {
        let got = reader.read(a).unwrap().unwrap();
        assert_eq!(got.timestamp, external.timestamp);
        assert_eq!(got.compression, external.compression);
        assert_eq!(got.compressed, external.compressed);
        assert_eq!(
            reader.read(b).unwrap().unwrap().compressed,
            record(11).compressed
        );
    }
    assert!(writer.clear(a, 21).unwrap());
    writer.write(b, &record(31)).unwrap();
    assert!(late.read(a).unwrap().is_none());
    assert!(early.read(a).unwrap().is_none());
}

#[test]
fn stale_allocations_cannot_overwrite_or_clear_a_neighbors_commit() {
    let dir = Directory::new();
    let path = dir.region();
    let a = ChunkPos::new(-32, 0);
    let b = ChunkPos::new(-31, 0);
    let mut writer = RegionFile::open_writable(&path, true).unwrap();
    let mut stale = RegionFile::open_writable(&path, false).unwrap();
    writer.write(a, &record(43)).unwrap();
    let before = fs::read(&path).unwrap();
    assert!(stale.write(b, &record(11)).is_err());
    assert!(stale.clear(a, 22).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    let mut fresh = RegionFile::open_writable(&path, false).unwrap();
    fresh.write(b, &record(11)).unwrap();
    assert_eq!(
        fresh.read(a).unwrap().unwrap().compressed,
        record(43).compressed
    );
}

#[test]
fn byte_identical_locations_need_the_original_extent_and_timestamps() {
    // A live location may start exactly at EOF. A one-byte shrink makes
    // the same word invalid even though the entire header still matches.
    let first = ChunkPos::new(-32, 0);
    let last = ChunkPos::new(-1, 31);
    for changed_time in [false, true] {
        let dir = Directory::new();
        let path = dir.region();
        let mut bytes = vec![0; 4 * 4096];
        bytes[4092..4096].copy_from_slice(&0x401u32.to_be_bytes());
        fs::write(&path, &bytes).unwrap();
        let mut retained = RegionFile::open_writable(&path, false).unwrap();
        assert!(retained.chunks().any(|(chunk, _)| chunk == last));
        if changed_time {
            bytes[8191] = 17;
        } else {
            bytes.pop();
        }
        fs::write(&path, &bytes).unwrap();
        assert!(retained.write(first, &record(9)).is_err());
        assert!(retained.clear(last, 20).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        let mut reopened = RegionFile::open_writable(&path, false).unwrap();
        // The fresh writer normalizes the invalid location, or keeps the
        // live one and the new timestamp when only the timestamp changed.
        assert_eq!(reopened.chunks().any(|(p, _)| p == last), changed_time);
        reopened.write(first, &record(12)).unwrap();
        assert_eq!(fs::read(&path).unwrap()[8191], bytes[8191]);
        assert_eq!(reopened.clear(last, 21).unwrap(), changed_time);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }
}

#[test]
fn region_aliases_cannot_bypass_an_unresolved_external_update() {
    let original = Directory::new();
    let alternate = Directory::new();
    let path = original.region();
    let other = alternate.region();
    let p = ChunkPos::new(-32, 0);
    let mut writer = RegionFile::open_writable(&path, true).unwrap();
    let mut old = record(256 * 4096);
    old.timestamp = 10;
    writer.write(p, &old).unwrap();
    let mut reader = RegionFile::open(&path).unwrap();
    // Model an interrupted update: the new stub timestamp is present,
    // the old companion is still in place and only its owner has a marker.
    let mut bytes = fs::read(&path).unwrap();
    bytes[4096..4100].copy_from_slice(&20u32.to_be_bytes());
    fs::write(&path, &bytes).unwrap();
    let marker = path.with_extension("mca.horizon-pending");
    fs::write(&marker, b"pending").unwrap();
    let body = original.0.join("c.-32.0.mcc");
    fs::hard_link(&body, alternate.0.join("c.-32.0.mcc")).unwrap();
    fs::hard_link(&path, &other).unwrap();
    assert!(RegionFile::read_chunk(&other, p).is_err());
    assert!(RegionFile::chunk_mask(&other).is_err());
    assert!(RegionFile::open(&other).is_err());
    assert!(RegionFile::open_writable(&other, false).is_err());
    // The writer and reader predate the second link. Even with the marker
    // at the other name, neither may rely on an obsolete ownership check.
    fs::rename(&marker, other.with_extension("mca.horizon-pending")).unwrap();
    assert!(reader.read(p).is_err());
    assert!(writer.clear(p, 30).is_err());
    assert!(writer.write(p, &record(12)).is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(fs::read(&body).unwrap(), old.compressed);
    fs::remove_file(other).unwrap();
    bytes[4096..4100].copy_from_slice(&10u32.to_be_bytes());
    fs::write(&path, bytes).unwrap();
    assert_eq!(reader.read(p).unwrap().unwrap().timestamp, 10);
}

#[test]
fn noncanonical_region_names_cannot_create_separate_markers() {
    let dir = Directory::new();
    for name in ["r.-01.0.mca", "r.-1.-0.mca", "r.-1.00.mca", "r.+1.0.mca"] {
        let path = dir.0.join(name);
        assert!(RegionFile::open_writable(&path, true).is_err());
        assert!(!path.exists());
        assert!(RegionWriter::create(&path).is_err());
    }
}

#[test]
#[cfg(unix)]
fn a_region_symlink_cannot_lose_its_marker_or_create_a_missing_target() {
    let owner = Directory::new();
    let linked = Directory::new();
    std::os::unix::fs::symlink(owner.region(), linked.region()).unwrap();
    assert!(RegionFile::open_writable(linked.region(), true).is_err());
    assert!(!owner.region().exists());
    let p = ChunkPos::new(-32, 0);
    let mut writer = RegionFile::open_writable(owner.region(), true).unwrap();
    writer.write(p, &record(12)).unwrap();
    fs::write(owner.region().with_extension("mca.horizon-pending"), []).unwrap();
    assert!(RegionFile::read_chunk(linked.region(), p).is_err());
    assert!(RegionFile::chunk_mask(linked.region()).is_err());
    assert!(RegionFile::open_writable(linked.region(), false).is_err());
    assert!(RegionFile::open(linked.region()).is_err());
}

#[test]
fn retained_handles_cannot_mix_a_replaced_region_with_its_previous_body() {
    let dir = Directory::new();
    let path = dir.region();
    let p = ChunkPos::new(-32, 0);
    let mut writer = RegionFile::open_writable(&path, true).unwrap();
    writer.write(p, &record(256 * 4096)).unwrap();
    let mut reader = RegionFile::open(&path).unwrap();
    let moved = dir.0.join("moved");
    fs::rename(&path, &moved).unwrap();
    let before = fs::read(&moved).unwrap();
    let mut next = RegionFile::open_writable(&path, true).unwrap();
    next.write(p, &record(257 * 4096)).unwrap();
    assert!(reader.read(p).is_err());
    assert!(writer.write(p, &record(12)).is_err());
    assert_eq!(fs::read(moved).unwrap(), before);
    assert_eq!(next.read(p).unwrap().unwrap().compressed.len(), 257 * 4096);
}

#[test]
fn publication_excludes_masks_open_and_payload_reads_until_retry() {
    let dir = Directory::new();
    let path = dir.region();
    let a = ChunkPos::new(-1, 31);
    let mut writer = RegionFile::open_writable(&path, true).unwrap();
    writer.write(a, &record(17)).unwrap();
    let mut reader = RegionFile::open(&path).unwrap();
    let publishing = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    fs4::FileExt::try_lock(&publishing).unwrap();
    let busy = std::io::ErrorKind::WouldBlock;
    assert_eq!(RegionFile::open(&path).err().unwrap().kind(), busy);
    assert_eq!(
        RegionFile::open_writable(&path, false)
            .err()
            .unwrap()
            .kind(),
        busy
    );
    assert_eq!(RegionFile::chunk_mask(&path).unwrap_err().kind(), busy);
    assert_eq!(reader.read(a).unwrap_err().kind(), busy);
    assert_eq!(RegionFile::read_chunk(&path, a).unwrap_err().kind(), busy);
    fs4::FileExt::unlock(&publishing).unwrap();
    assert_eq!(
        reader.read(a).unwrap().unwrap().compressed,
        record(17).compressed
    );
    assert_eq!(RegionFile::chunk_mask(&path).unwrap()[15], 1 << 63);
    writer.write(a, &record(18)).unwrap();
    assert_eq!(
        RegionFile::read_chunk(&path, a)
            .unwrap()
            .unwrap()
            .compressed,
        record(18).compressed
    );
    assert_eq!(
        reader.read(a).unwrap().unwrap().compressed,
        record(18).compressed
    );
}

#[test]
fn missing_header_cannot_hide_a_pending_publication() {
    let dir = Directory::new();
    let path = dir.region();
    let marker = path.with_extension("mca.horizon-pending");
    let pos = ChunkPos::new(-32, 0);
    for active in [false, true] {
        let kind = if active {
            fs::write(&marker, b"unresolved").unwrap();
            std::io::ErrorKind::WouldBlock
        } else {
            std::io::ErrorKind::NotFound
        };
        let errors = [
            RegionFile::open(&path).err().unwrap().kind(),
            RegionFile::open_writable(&path, false)
                .err()
                .unwrap()
                .kind(),
            RegionFile::read_chunk(&path, pos).unwrap_err().kind(),
            RegionFile::chunk_mask(&path).unwrap_err().kind(),
        ];
        assert_eq!(errors, [kind; 4]);
        assert!(!path.exists());
    }
    assert_eq!(fs::read(marker).unwrap(), b"unresolved");
}

#[cfg(unix)]
#[test]
fn dangling_region_link_is_not_a_missing_header() {
    let dir = Directory::new();
    let path = dir.region();
    std::os::unix::fs::symlink(dir.0.join("backup"), &path).unwrap();
    let pos = ChunkPos::new(-32, 0);
    let errors = [
        RegionFile::open(&path).err().unwrap().kind(),
        RegionFile::open_writable(&path, false)
            .err()
            .unwrap()
            .kind(),
        RegionFile::read_chunk(&path, pos).unwrap_err().kind(),
        RegionFile::chunk_mask(&path).unwrap_err().kind(),
    ];
    assert_eq!(errors, [std::io::ErrorKind::InvalidData; 4]);
}

#[test]
fn conditional_writes_recheck_the_body_even_if_the_header_repeats() {
    for (stored, next) in [(73, 42), (91, 1 << 20), (1 << 20, 92), (1 << 20, 1 << 20)] {
        let dir = Directory::new();
        let path = dir.0.join("r.-1.0.mca");
        let pos = ChunkPos::new(-2, 5);
        let mut writer = RegionFile::open_writable(&path, true).unwrap();
        let original = record(stored);
        writer.write(pos, &original).unwrap();
        let mut cached = RegionFile::open_writable(&path, false).unwrap();
        let initial = fs::read(&path).unwrap();
        let observed = cached.read(pos).unwrap().unwrap();
        // Two replacements reuse the original sector and timestamp. The
        // last one differs at the last byte of the compressed record.
        writer.write(pos, &original).unwrap();
        let mut changed = original.clone();
        *changed.compressed.last_mut().unwrap() ^= 1;
        writer.write(pos, &changed).unwrap();
        let before = fs::read(&path).unwrap();
        assert_eq!(initial[..8192], before[..8192]);
        let update = record(next);
        let mut wrong_time = changed.clone();
        wrong_time.timestamp += 1;
        let mut wrong_codec = changed.clone();
        wrong_codec.compression = Compression::Zlib;
        for expected in [Some(&observed), None, Some(&wrong_time), Some(&wrong_codec)] {
            let result = cached.write_if_unchanged(pos, expected, &update);
            assert!(
                result.is_err(),
                "a stale observation replaced {stored} bytes with {next}"
            );
            assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
            assert!(fs::read(&path).unwrap() == before);
            assert!(cached.read(pos).unwrap().unwrap().compressed == changed.compressed);
        }
        cached
            .write_if_unchanged(pos, Some(&changed), &update)
            .unwrap();
        assert!(writer.read(pos).unwrap().unwrap().compressed == update.compressed);
        let empty = ChunkPos::new(-1, 5);
        cached.write_if_unchanged(empty, None, &original).unwrap();
        assert!(writer.read(empty).unwrap().unwrap().compressed == original.compressed);
    }
}

#[test]
fn conditional_across_processes() {
    use std::{
        io::ErrorKind::WouldBlock,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    const STEP: &str = "HORIZON_TEST_REGION_STEP";
    let inline = ChunkPos::new(-32, 0);
    let external = ChunkPos::new(-1, 31);
    let neighbor = ChunkPos::new(-3, 7);
    let targets = [(inline, 73), (external, 1 << 20)];
    let changed = |len| {
        let mut v = record(len);
        *v.compressed.last_mut().unwrap() ^= 1;
        v
    };

    if let Some(step) = std::env::var_os(STEP) {
        let dir = std::env::current_dir().unwrap();
        assert!(
            dir.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("horizon-world-test-")
        );
        let path = dir.join("r.-1.0.mca");
        if step == "exclusive" {
            assert_eq!(
                RegionFile::chunk_mask(&path).unwrap_err().kind(),
                WouldBlock
            );
            assert_eq!(RegionFile::open(&path).err().unwrap().kind(), WouldBlock);
            assert_eq!(
                RegionFile::read_chunk(&path, external).unwrap_err().kind(),
                WouldBlock
            );
        } else {
            let mut peer = RegionFile::open_writable(&path, false).unwrap();
            assert_eq!(peer.read(neighbor).unwrap(), Some(record(41)));
            for (pos, len) in targets {
                let old = record(len);
                assert!(peer.read(pos).unwrap().as_ref() == Some(&old));
                if step == "shared" {
                    let err = peer
                        .write_if_unchanged(pos, Some(&old), &changed(len))
                        .unwrap_err();
                    assert_eq!(err.kind(), WouldBlock);
                } else {
                    assert_eq!(step, "replace");
                    // Reuse the old location and timestamp with a different body.
                    peer.write(pos, &old).unwrap();
                    peer.write(pos, &changed(len)).unwrap();
                }
            }
        }
        println!("region peer finished");
        return;
    }

    let dir = Directory::new();
    let path = dir.region();
    let sidecar = dir.0.join("c.-1.31.mcc");
    let mut retained = RegionFile::open_writable(&path, true).unwrap();
    for (pos, len) in targets {
        retained.write(pos, &record(len)).unwrap();
    }
    retained.write(neighbor, &record(41)).unwrap();
    let run = |step| {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "conditional_across_processes", "--nocapture"])
            .current_dir(&dir.0)
            .env(STEP, step)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // The parent holds the conflicting lock. A blocking implementation
        // would otherwise wait forever for this same child to finish.
        let deadline = Instant::now() + Duration::from_secs(30);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                let _ = child.kill();
                child.wait().unwrap();
                panic!("region peer blocked in {step}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success(), "{step}: {result:?}");
        assert!(String::from_utf8_lossy(&result.stdout).contains("region peer finished"));
    };
    let snapshot = || {
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
        (fs::read(&path).unwrap(), fs::read(&sidecar).unwrap())
    };
    let before = snapshot();
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    fs4::FileExt::try_lock(&lock).unwrap();
    run("exclusive");
    fs4::FileExt::unlock(&lock).unwrap();
    assert!(snapshot() == before);
    fs4::FileExt::try_lock_shared(&lock).unwrap();
    run("shared");
    fs4::FileExt::unlock(&lock).unwrap();
    assert!(snapshot() == before);

    run("replace");
    let after = snapshot();
    assert_eq!(before.0[..8192], after.0[..8192]);
    assert!(before.0 != after.0 && before.1 != after.1);
    assert_eq!(
        retained
            .read_inline_batch(&[neighbor, inline, inline])
            .unwrap(),
        [Some(record(41)), Some(changed(73)), Some(changed(73))]
    );
    for (pos, len) in targets {
        let current = changed(len);
        assert!(retained.read(pos).unwrap().as_ref() == Some(&current));
        assert!(RegionFile::read_chunk(&path, pos).unwrap().as_ref() == Some(&current));
        let stale = retained.write_if_unchanged(pos, Some(&record(len)), &record(17));
        assert_eq!(stale.unwrap_err().kind(), WouldBlock);
        assert!(snapshot() == after);
    }
    for (pos, len) in targets {
        retained
            .write_if_unchanged(pos, Some(&changed(len)), &record(17))
            .unwrap();
        assert_eq!(
            RegionFile::read_chunk(&path, pos).unwrap(),
            Some(record(17))
        );
    }
    assert_eq!(retained.read(neighbor).unwrap(), Some(record(41)));
    assert!(!sidecar.exists());
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
}
