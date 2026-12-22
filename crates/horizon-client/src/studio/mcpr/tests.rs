use super::*;

#[test]
fn mcpr_roundtrip_metadata_and_packets() {
    let temp_dir = std::env::temp_dir().join(format!("mcpr_test_{}", std::process::id()));
    let _ = fs::create_dir_all(&temp_dir);
    let mcpr_path = temp_dir.join("test_recording.mcpr");

    let meta = Metadata {
        server_name: "Studio Test Server".to_owned(),
        players: vec!["Player1".to_owned(), "Player2".to_owned()],
        ..Default::default()
    };

    let mut writer = McprWriter::new(mcpr_path.clone(), meta).unwrap();
    writer.write_packet(0, 0x01, &[10, 20, 30]).unwrap();
    writer.write_packet(50, 0x24, &[40, 50]).unwrap();
    writer
        .write_packet(100, 0x1A, &[99, 100, 101, 102])
        .unwrap();
    writer.write_packet(500, 0x05, &[]).unwrap();

    assert_eq!(writer.packet_count(), 4);
    let finished_path = writer.finish(550).unwrap();
    assert_eq!(finished_path, mcpr_path);

    let mut reader = McprReader::open(&mcpr_path).unwrap();
    assert_eq!(reader.metadata.server_name, "Studio Test Server");
    assert_eq!(reader.metadata.duration, 550);
    assert_eq!(reader.metadata.players, vec!["Player1", "Player2"]);
    assert_eq!(reader.total_packets(), 4);

    let p0 = reader.next_packet().unwrap().unwrap();
    assert_eq!(p0.timestamp_ms, 0);
    assert_eq!(p0.id, 0x01);
    assert_eq!(p0.payload, vec![10, 20, 30]);
    let p1 = reader.next_packet().unwrap().unwrap();
    assert_eq!(p1.timestamp_ms, 50);
    assert_eq!(p1.id, 0x24);
    assert_eq!(p1.payload, vec![40, 50]);
    let p2 = reader.next_packet().unwrap().unwrap();
    assert_eq!(p2.timestamp_ms, 100);
    assert_eq!(p2.id, 0x1A);
    assert_eq!(p2.payload, vec![99, 100, 101, 102]);
    let p3 = reader.next_packet().unwrap().unwrap();
    assert_eq!(p3.timestamp_ms, 500);
    assert_eq!(p3.id, 0x05);
    assert!(p3.payload.is_empty());
    assert!(reader.next_packet().unwrap().is_none());

    let found_ts = reader.seek_to_timestamp(75).unwrap().unwrap();
    assert_eq!(found_ts, 50);
    let seeked = reader.next_packet().unwrap().unwrap();
    assert_eq!(seeked.timestamp_ms, 50);
    assert_eq!(seeked.id, 0x24);

    let _ = fs::remove_file(mcpr_path);
    let _ = fs::remove_dir(temp_dir);
}

/// A scratch folder for one test, removed when it goes out of scope.
struct Scratch(PathBuf);
impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("mcpr_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn archive(path: &Path, meta: &[u8], tmcpr: &[u8]) {
    let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("metaData.json", options).unwrap();
    zip.write_all(meta).unwrap();
    zip.start_file("recording.tmcpr", options).unwrap();
    zip.write_all(tmcpr).unwrap();
    zip.finish().unwrap();
}

fn frame(out: &mut Vec<u8>, ts: u32, length: u32, body: &[u8]) {
    out.extend_from_slice(&ts.to_be_bytes());
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(body);
}

fn open_stream(scratch: &Scratch, tmcpr: &[u8]) -> McprReader {
    let path = scratch.0.join("r.mcpr");
    archive(
        &path,
        &serde_json::to_vec(&Metadata::default()).unwrap(),
        tmcpr,
    );
    McprReader::open(&path).unwrap()
}

/// A recording whose last packet was cut short indexes and plays only the
/// whole ones, and playback ends cleanly where they end.
#[test]
fn a_truncated_last_packet_is_not_indexed() {
    let scratch = Scratch::new("cut");
    let mut tmcpr = Vec::new();
    frame(&mut tmcpr, 7, 3, &[0x01, 10, 20]);
    frame(&mut tmcpr, 9, 100, &[0x02, 1, 2]);
    let mut reader = open_stream(&scratch, &tmcpr);
    assert_eq!(reader.total_packets(), 1);
    assert_eq!(reader.seek_to_timestamp(50).unwrap(), Some(7));
    let first = reader.next_packet().unwrap().unwrap();
    assert_eq!((first.id, first.payload), (0x01, vec![10, 20]));
    assert_eq!(reader.next_packet().unwrap(), None);
}

/// A length field far past the end allocates nothing and ends the stream.
#[test]
fn a_huge_length_field_ends_the_stream() {
    let scratch = Scratch::new("huge");
    let mut tmcpr = Vec::new();
    frame(&mut tmcpr, 0, u32::MAX, &[0x01, 2, 3, 4]);
    let mut reader = open_stream(&scratch, &tmcpr);
    assert_eq!(reader.total_packets(), 0);
    assert_eq!(reader.next_packet().unwrap(), None);
    assert_eq!(reader.seek_to_timestamp(0).unwrap(), None);
}

/// A zero-length frame has no packet id: it is neither counted nor played,
/// and the stream ends before it.
#[test]
fn a_zero_length_frame_ends_the_stream() {
    let scratch = Scratch::new("zero");
    let mut tmcpr = Vec::new();
    frame(&mut tmcpr, 1, 1, &[0x03]);
    frame(&mut tmcpr, 2, 0, &[]);
    frame(&mut tmcpr, 3, 1, &[0x04]);
    let mut reader = open_stream(&scratch, &tmcpr);
    assert_eq!(reader.total_packets(), 1);
    assert_eq!(reader.next_packet().unwrap().unwrap().id, 0x03);
    assert_eq!(reader.next_packet().unwrap(), None);
}

#[test]
fn oversized_mod_data_is_refused_without_touching_the_archive() {
    let scratch = Scratch::new("owned_data_cap");
    let path = scratch.0.join("replay.mcpr");
    let mut writer = McprWriter::new(path.clone(), Metadata::default()).unwrap();
    writer.write_packet(0, 1, &[10, 20, 30]).unwrap();
    writer.finish(0).unwrap();

    let oversize = vec![0; REPLAY_EDIT_MAX_BYTES + 1];
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let mut zip = zip::ZipWriter::new_append(file).unwrap();
    zip.start_file(
        "horizon/mod-data/editor.bin",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(&oversize).unwrap();
    zip.finish().unwrap();

    // An oversized optional entry doesn't keep the replay from opening.
    let original = fs::read(&path).unwrap();
    let mut reader = McprReader::open(&path).unwrap();
    assert_eq!(
        reader.read_mod_data("editor").unwrap_err().kind(),
        io::ErrorKind::FileTooLarge
    );
    assert_eq!(
        reader
            .write_mod_data(&path, "editor", Some(&oversize))
            .unwrap_err()
            .kind(),
        io::ErrorKind::FileTooLarge
    );
    assert_eq!(fs::read(&path).unwrap(), original);

    let packet = reader.next_packet().unwrap().unwrap();
    assert_eq!(
        (packet.timestamp_ms, packet.id, packet.payload),
        (0, 1, vec![10, 20, 30])
    );
}

#[test]
fn markers_round_trip_and_replace_without_changing_packets() {
    let scratch = Scratch::new("markers");
    let path = scratch.0.join("markers.mcpr");
    let mut writer = McprWriter::new(path.clone(), Metadata::default()).unwrap();
    writer.write_packet(0, 1, &[10, 20, 30]).unwrap();
    writer.add_marker(250, "Bookmark".into());
    writer.finish(250).unwrap();

    let mut first = McprReader::open(&path).unwrap();
    assert_eq!(
        first.markers,
        vec![Marker {
            time_ms: 250,
            label: "Bookmark".into()
        }]
    );
    let replacement = vec![Marker {
        time_ms: 400,
        label: "Cut".into(),
    }];
    first.replace_markers(&path, replacement.clone()).unwrap();
    let mut reopened = McprReader::open(&path).unwrap();
    assert_eq!(reopened.markers, replacement);
    assert_eq!(
        reopened.next_packet().unwrap().unwrap().payload,
        [10, 20, 30]
    );
}

/// Seeking lands on the first packet of a millisecond, never in the middle
/// of packets that share it.
#[test]
fn seeking_starts_at_the_first_packet_of_a_millisecond() {
    let scratch = Scratch::new("seek");
    let mut tmcpr = Vec::new();
    frame(&mut tmcpr, 50, 1, &[0x00]);
    for id in 1..=5 {
        frame(&mut tmcpr, 100, 1, &[id]);
    }
    frame(&mut tmcpr, 200, 1, &[0x06]);
    let mut reader = open_stream(&scratch, &tmcpr);
    for (target, ts, id) in [(100, 100, 1), (150, 100, 1), (10, 50, 0), (999, 200, 6)] {
        assert_eq!(
            reader.seek_to_timestamp(target).unwrap(),
            Some(ts),
            "{target}"
        );
        assert_eq!(reader.next_packet().unwrap().unwrap().id, id, "{target}");
    }
}

/// Large timestamp groups remain seekable even when sparse anchors land
/// inside them, while index memory grows with stream size rather than every
/// packet.
#[test]
fn sparse_index_seeks_to_timestamp_group_starts() {
    let scratch = Scratch::new("sparse-index");
    let mut tmcpr = Vec::new();
    for packet in 0..3072u32 {
        let timestamp = u32::from(packet >= 1500) * 10;
        frame(&mut tmcpr, timestamp, 2, &[0x01, packet as u8]);
    }
    let mut reader = open_stream(&scratch, &tmcpr);
    let temp_path = reader.stream.path.clone();
    assert_eq!(reader.total_packets(), 3072);
    assert_eq!(reader.packet_index.len(), 3);

    assert_eq!(reader.seek_to_timestamp(0).unwrap(), Some(0));
    assert_eq!(reader.next_packet().unwrap().unwrap().payload, vec![0x00]);
    assert_eq!(reader.seek_to_timestamp(10).unwrap(), Some(10));
    assert_eq!(reader.next_packet().unwrap().unwrap().payload, vec![220]);

    drop(reader);
    assert!(!temp_path.exists(), "temporary stream is removed on close");
}

/// The inflated stream lives only as long as its handle, which the system closes even for
/// a process that never unwinds; a reader whose cancel flag is set gives up before reading.
#[test]
fn the_temporary_stream_goes_with_its_handle_and_a_cancelled_read_stops() {
    let stream = TemporaryStream::create().unwrap();
    let path = stream.path.clone();
    // Elsewhere than Windows the name is gone at once; on Windows, once the handle closes.
    #[cfg(not(windows))]
    assert!(!path.exists());
    let TemporaryStream { reader, .. } = stream;
    drop(reader);
    assert!(!path.exists(), "nothing of the stream is left by name");

    let scratch = Scratch::new("cancel");
    let mut tmcpr = Vec::new();
    frame(&mut tmcpr, 0, 2, &[0x01, 1]);
    let path = scratch.0.join("r.mcpr");
    archive(
        &path,
        &serde_json::to_vec(&Metadata::default()).unwrap(),
        &tmcpr,
    );
    let cancel = AtomicBool::new(true);
    let Err(error) = McprReader::from_file_cancellable(File::open(&path).unwrap(), &cancel) else {
        panic!("a cancelled read gives up");
    };
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);

    // Cancelled before it started: not even a broken archive is parsed.
    let broken = scratch.0.join("broken.mcpr");
    fs::write(&broken, b"PK not a zip").unwrap();
    let Err(error) = McprReader::from_file_cancellable(File::open(&broken).unwrap(), &cancel)
    else {
        panic!("a cancelled read gives up");
    };
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    let Err(error) =
        McprReader::from_file_cancellable(File::open(&broken).unwrap(), &AtomicBool::new(false))
    else {
        panic!("a broken archive is refused");
    };
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
}

#[test]
fn streaming_reader_checks_the_mcpr_stream_crc() {
    let scratch = Scratch::new("crc");
    let path = scratch.0.join("bad-crc.mcpr");
    let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("metaData.json", options).unwrap();
    zip.write_all(&serde_json::to_vec(&Metadata::default()).unwrap())
        .unwrap();
    zip.start_file("recording.tmcpr", options).unwrap();
    zip.write_all(&[1, 2, 3]).unwrap();
    zip.start_file("recording.tmcpr.crc32", options).unwrap();
    zip.write_all(b"00000000").unwrap();
    zip.finish().unwrap();

    let error = McprReader::open(&path).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("CRC32 mismatch"));
}

/// A timestamp that goes backwards is played as stored but indexed at the
/// time before it, so seeking still finds the right place.
#[test]
fn a_backwards_timestamp_does_not_break_seeking() {
    let scratch = Scratch::new("backwards");
    let mut tmcpr = Vec::new();
    frame(&mut tmcpr, 100, 1, &[0x01]);
    frame(&mut tmcpr, 20, 1, &[0x02]);
    frame(&mut tmcpr, 300, 1, &[0x03]);
    let mut reader = open_stream(&scratch, &tmcpr);
    assert_eq!(reader.seek_to_timestamp(250).unwrap(), Some(100));
    let first = reader.next_packet().unwrap().unwrap();
    assert_eq!((first.timestamp_ms, first.id), (100, 0x01));
    assert_eq!(reader.next_packet().unwrap().unwrap().timestamp_ms, 20);
}

/// Metadata written by other tools may leave out the fields a recording
/// can do without; a file that isn't MCPR or has oversized metadata is refused.
#[test]
fn metadata_reads_minimal_files_and_refuses_bad_ones() {
    let scratch = Scratch::new("meta");
    let path = scratch.0.join("m.mcpr");
    let minimal = br#"{"mcversion":"1.21.4","fileFormat":"MCPR","fileFormatVersion":14,"customServerName":"My World"}"#;
    archive(&path, minimal, &[]);
    let reader = McprReader::open(&path).unwrap();
    assert_eq!(reader.metadata.protocol, None);
    assert_eq!(reader.metadata.server_name, "");
    assert_eq!(
        reader.metadata.custom_server_name.as_deref(),
        Some("My World")
    );

    archive(
        &path,
        br#"{"mcversion":"1.21.4","fileFormat":"OTHER","fileFormatVersion":1}"#,
        &[],
    );
    assert_eq!(
        McprReader::open(&path).err().unwrap().kind(),
        io::ErrorKind::InvalidData
    );

    let mut big =
        br#"{"mcversion":"1.21.4","fileFormat":"MCPR","fileFormatVersion":14,"generator":""#
            .to_vec();
    big.resize(big.len() + MAX_METADATA_BYTES as usize, b'a');
    big.extend_from_slice(br#""}"#);
    archive(&path, &big, &[]);
    assert_eq!(
        McprReader::open(&path).err().unwrap().kind(),
        io::ErrorKind::InvalidData
    );
}

/// A finish that can't put the archive in place keeps the packets and says
/// where they are; a writer dropped without finishing keeps them too.
#[test]
fn a_failed_finish_keeps_the_recording() {
    let scratch = Scratch::new("finish");
    // A non-empty folder at the destination: the final rename fails.
    let dest = scratch.0.join("blocked.mcpr");
    fs::create_dir_all(dest.join("inside")).unwrap();
    let mut writer = McprWriter::new(dest.clone(), Metadata::default()).unwrap();
    writer.write_packet(5, 0x07, &[1, 2, 3]).unwrap();
    let stream = writer.stream_path().to_owned();
    let err = writer.finish(10).unwrap_err();
    assert!(
        err.to_string().contains(&stream.display().to_string()),
        "{err}"
    );
    assert!(stream.exists());
    let leftovers: Vec<_> = fs::read_dir(&scratch.0)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".part"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");

    let mut kept = McprWriter::new(scratch.0.join("kept.mcpr"), Metadata::default()).unwrap();
    kept.write_packet(0, 0x01, &[]).unwrap();
    let kept_stream = kept.stream_path().to_owned();
    drop(kept);
    assert!(kept_stream.exists(), "a dropped writer keeps its packets");

    let dropped = McprWriter::new(scratch.0.join("dropped.mcpr"), Metadata::default()).unwrap();
    let empty_stream = dropped.stream_path().to_owned();
    drop(dropped);
    assert!(!empty_stream.exists(), "an empty stream is not kept");
}

/// Finishing over an existing recording replaces it only with a complete one.
#[test]
fn finishing_replaces_an_existing_recording() {
    let scratch = Scratch::new("replace");
    let dest = scratch.0.join("same.mcpr");
    for id in [0x01, 0x02] {
        let mut writer = McprWriter::new(dest.clone(), Metadata::default()).unwrap();
        writer.write_packet(0, id, &[]).unwrap();
        writer.finish(1).unwrap();
    }
    let mut reader = McprReader::open(&dest).unwrap();
    assert_eq!(reader.next_packet().unwrap().unwrap().id, 0x02);
    assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 1);
}

/// A stream and the metadata a crash leaves: `u32::MAX` is not a pid any
/// process can have, so recovery takes it for a dead writer.
fn leftover(scratch: &Scratch, name: &str, meta: Option<&Metadata>, tmcpr: &[u8]) -> PathBuf {
    let stream = scratch
        .0
        .join(format!("{name}.mcpr.{}-77.tmcpr.tmp", u32::MAX));
    fs::write(&stream, tmcpr).unwrap();
    if let Some(meta) = meta {
        fs::write(
            metadata_beside(&stream),
            serde_json::to_vec_pretty(meta).unwrap(),
        )
        .unwrap();
    }
    stream
}

/// The recording a crash cut mid-frame comes back up to its last whole
/// frame, with the metadata written beside it, and the leftover is cleaned up.
#[test]
fn a_crashed_recording_recovers_to_its_last_whole_frame() {
    let scratch = Scratch::new("recover");
    let mut tmcpr = Vec::new();
    frame(&mut tmcpr, 10, 3, &[0x01, 10, 20]);
    frame(&mut tmcpr, 20, 2, &[0x02, 30]);
    // The crash cut the third frame after its header and its packet id.
    frame(&mut tmcpr, 30, 40, &[0x03, 1, 2]);
    let meta = Metadata {
        server_name: "Crashed World".to_owned(),
        players: vec!["Steve".to_owned()],
        ..Default::default()
    };
    let stream = leftover(&scratch, "session", Some(&meta), &tmcpr);

    let report = recover_crashed_recordings(&scratch.0).unwrap();
    let archive = scratch.0.join("session.mcpr");
    assert_eq!(report.recovered, vec![archive.clone()]);
    assert!(report.skipped.is_empty(), "{report:?}");
    assert!(report.kept.is_empty(), "{report:?}");
    assert!(!stream.exists(), "a recovered leftover is cleaned up");

    let mut reader = McprReader::open(&archive).unwrap();
    assert_eq!(reader.metadata.server_name, "Crashed World");
    assert_eq!(reader.metadata.players, vec!["Steve".to_owned()]);
    assert_eq!(reader.metadata.duration, 20);
    assert_eq!(reader.total_packets(), 2);
    let first = reader.next_packet().unwrap().unwrap();
    assert_eq!((first.timestamp_ms, first.id), (10, 0x01));
    assert_eq!(first.payload, vec![10, 20]);
    assert_eq!(reader.next_packet().unwrap().unwrap().id, 0x02);
    assert_eq!(reader.next_packet().unwrap(), None);
}

/// The configuration packets written when recording began survive a crash: the recovered
/// archive plays on the registries it was recorded with.
#[test]
fn a_crashed_recording_recovers_its_configuration() {
    let scratch = Scratch::new("recover_configuration");
    let mut tmcpr = Vec::new();
    frame(&mut tmcpr, 10, 3, &[0x01, 10, 20]);
    let stream = leftover(&scratch, "session", Some(&Metadata::default()), &tmcpr);
    let configuration = [
        TimestampedPacket::new(0, 0x07, vec![1, 2, 3]),
        TimestampedPacket::new(0, 0x0D, vec![9]),
    ];
    fs::write(
        configuration_beside(&stream),
        encode_packets(&configuration).unwrap(),
    )
    .unwrap();

    let report = recover_crashed_recordings(&scratch.0).unwrap();
    assert_eq!(report.recovered.len(), 1, "{report:?}");
    assert!(!configuration_beside(&stream).exists());

    let reader = McprReader::open(&scratch.0.join("session.mcpr")).unwrap();
    assert_eq!(reader.configuration, configuration);
}

/// The reader refuses a configuration past `MAX_CONFIGURATION_BYTES`, so the writer refuses
/// to keep one, leaving nothing behind.
#[test]
fn a_configuration_the_reader_would_refuse_is_not_written() {
    let scratch = Scratch::new("oversize_configuration");
    let mut writer = McprWriter::new(scratch.0.join("session.mcpr"), Metadata::default()).unwrap();
    let packet = TimestampedPacket::new(0, 0x07, vec![0; MAX_CONFIGURATION_BYTES as usize]);
    let error = writer.set_configuration(&[packet]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert!(writer.temp_configuration_path.is_none());
    let kept = TimestampedPacket::new(0, 0x07, vec![1, 2, 3]);
    writer
        .set_configuration(std::slice::from_ref(&kept))
        .unwrap();
    writer.write_packet(10, 3, &[1]).unwrap();
    writer.finish(10).unwrap();
    let reader = McprReader::open(&scratch.0.join("session.mcpr")).unwrap();
    assert_eq!(reader.configuration, [kept]);
}

/// Starting a recording packages the crash's leftovers on a thread of its own: the new
/// writer's stream is left alone, and the old one becomes a recording without the caller
/// waiting for it.
#[test]
fn leftovers_are_recovered_in_the_background_beside_a_new_recording() {
    let scratch = Scratch::new("background");
    let mut tmcpr = Vec::new();
    frame(&mut tmcpr, 5, 1, &[0x01]);
    let stream = leftover(&scratch, "old", None, &tmcpr);
    let mut writer = McprWriter::new(scratch.0.join("new.mcpr"), Metadata::default()).unwrap();
    writer.write_packet(0, 0x01, &[]).unwrap();
    assert!(
        stream.exists(),
        "making a writer does not wait for recovery"
    );

    recover_crashed_recordings_in_background(scratch.0.clone());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while stream.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!stream.exists(), "the leftover was recovered");
    assert!(scratch.0.join("old.mcpr").exists());
    assert!(
        writer.stream_path().exists(),
        "the live recording's stream was left alone"
    );
    writer.finish(1).unwrap();
    assert!(scratch.0.join("new.mcpr").exists());
}

/// A leftover from before the sidecar existed is still packaged, with the
/// format's defaults standing in for the session it can no longer name.
#[test]
fn a_leftover_without_metadata_recovers_with_defaults() {
    let scratch = Scratch::new("nometa");
    let mut tmcpr = Vec::new();
    frame(&mut tmcpr, 5, 1, &[0x09]);
    let stream = leftover(&scratch, "bare", None, &tmcpr);

    let report = recover_crashed_recordings(&scratch.0).unwrap();
    let archive = scratch.0.join("bare.mcpr");
    assert_eq!(report.recovered, vec![archive.clone()]);
    assert!(!stream.exists());

    let reader = McprReader::open(&archive).unwrap();
    assert_eq!(reader.metadata.server_name, Metadata::default().server_name);
    assert_eq!(
        reader.metadata.protocol,
        Some(horizon_protocol::PROTOCOL_VERSION)
    );
    assert!(
        reader.metadata.date > 0,
        "the leftover's age dates the file"
    );
    assert_eq!(reader.total_packets(), 1);
}

/// A writer that is still running is left alone: its stream stays, and the
/// metadata written at recording start is there for when it can be recovered.
#[test]
fn recovery_leaves_a_live_writers_stream_alone() {
    let scratch = Scratch::new("live");
    let dest = scratch.0.join("live.mcpr");
    let mut writer = McprWriter::new(dest.clone(), Metadata::default()).unwrap();
    writer.write_packet(0, 0x04, &[1]).unwrap();
    let stream = writer.stream_path().to_owned();
    assert!(
        writer.metadata_path().exists(),
        "metadata is written when recording starts"
    );

    let report = recover_crashed_recordings(&scratch.0).unwrap();
    assert_eq!(report.skipped, vec![stream.clone()]);
    assert!(report.recovered.is_empty(), "{report:?}");
    assert!(report.kept.is_empty(), "{report:?}");
    assert!(stream.exists(), "a live stream is not touched");
    assert!(!dest.exists(), "a live recording is not packaged");

    writer.finish(1).unwrap();
    assert!(!stream.exists(), "finish still cleans up");
}

/// A stream with no whole frame cannot become a recording, so it and its
/// metadata are kept rather than deleted.
#[test]
fn a_leftover_with_no_whole_frame_is_kept() {
    let scratch = Scratch::new("kept");
    let stream = leftover(&scratch, "broken", Some(&Metadata::default()), &[0, 0, 0]);
    let report = recover_crashed_recordings(&scratch.0).unwrap();
    assert_eq!(report.kept, vec![stream.clone()]);
    assert!(report.recovered.is_empty(), "{report:?}");
    assert!(stream.exists(), "an unrecoverable leftover is kept");
    assert!(metadata_beside(&stream).exists());
}

/// Recovery never overwrites a recording that is already there.
#[test]
fn recovery_does_not_replace_an_existing_recording() {
    let scratch = Scratch::new("existing");
    let existing = scratch.0.join("taken.mcpr");
    archive(&existing, b"{}", &[]);
    let mut tmcpr = Vec::new();
    frame(&mut tmcpr, 1, 1, &[0x02]);
    let stream = leftover(&scratch, "taken", None, &tmcpr);

    let report = recover_crashed_recordings(&scratch.0).unwrap();
    assert_eq!(
        report.recovered,
        vec![scratch.0.join("taken.recovered.mcpr")]
    );
    assert!(!stream.exists());
    assert!(existing.exists());
}

/// The metadata beside a stream follows it while recording, so a crash can
/// never leave a sidecar describing packets the stream does not hold.
#[test]
fn the_metadata_follows_the_stream_it_belongs_to() {
    let scratch = Scratch::new("cadence");
    let mut writer = McprWriter::new(scratch.0.join("c.mcpr"), Metadata::default()).unwrap();
    writer.write_packet(0, 0x01, &[]).unwrap();
    writer
        .write_packet(2 * FLUSH_INTERVAL_MS, 0x02, &[])
        .unwrap();
    let sidecar: Metadata =
        serde_json::from_slice(&fs::read(writer.metadata_path()).unwrap()).unwrap();
    assert_eq!(sidecar.duration, 2 * FLUSH_INTERVAL_MS);
    assert_eq!(sidecar.generator, "Horizon Studio");
}
