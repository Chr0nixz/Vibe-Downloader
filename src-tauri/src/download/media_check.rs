//! FUN-42 / FUN-47: content checks shared by the segmented media engines.
//!
//! ffmpeg's exit status is not a success signal for HLS/DASH remuxes. The
//! concat demuxer treats an unreadable input as end-of-stream, the HLS demuxer
//! skips it, and both still exit 0 with a truncated (often empty) MP4. These
//! helpers reject segment bodies that cannot be media at download time, and
//! check the remux output before an engine publishes it and deletes the
//! staging copy.

use std::{io, path::Path};

use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};

use crate::download::owned_fs as fs;

/// Leading bytes inspected when sniffing a segment body.
pub(crate) const SNIFF_LEN: usize = 512;

/// Boxes walked before a structure check stops. Real segments hold a handful
/// of top-level boxes (low-latency CMAF chunks a few hundred); the cap only
/// bounds the work an adversarial file can cause.
const MAX_BOXES_WALKED: usize = 65_536;

/// Output may not be smaller than this share of the media bytes handed to
/// ffmpeg. Stream copy keeps every payload byte, so a large shortfall means a
/// demuxer stopped early. The slack absorbs container overhead and streams the
/// engine drops on purpose (muxed audio, timed metadata).
const MIN_OUTPUT_BYTES_RATIO: f64 = 0.5;

/// An output track (or, without per-track figures, the whole output) may not
/// last less than this share of the duration the manifest declares. Loose on
/// purpose: declared durations are rounded, and the check has to catch a
/// demuxer that skipped or gave up on part of the input, not a missing frame.
const MIN_OUTPUT_DURATION_RATIO: f64 = 0.75;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaContainer {
    IsoBmff,
    MpegTs,
    Matroska,
}

/// MP4 handler types of the tracks the engines map.
pub(crate) const HANDLER_VIDEO: [u8; 4] = *b"vide";
pub(crate) const HANDLER_AUDIO: [u8; 4] = *b"soun";

/// What the engine knows about the media it handed to ffmpeg.
#[derive(Debug, Default, Clone)]
pub(crate) struct OutputExpectation {
    /// Bytes of audio/video input (subtitles excluded). `None` skips the size
    /// comparison, for inputs whose container overhead varies too much.
    pub input_media_bytes: Option<u64>,
    /// Duration the manifest declares for the whole presentation. `None`
    /// skips the comparison.
    pub expected_seconds: Option<f64>,
    /// Duration the manifest declares per mapped track, keyed by handler type.
    /// Checked per track because a damaged video track hides behind an intact
    /// audio track in the movie duration and in the total size.
    pub track_seconds: Vec<([u8; 4], f64)>,
}

/// Duration of one output track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TrackDuration {
    pub handler: [u8; 4],
    pub seconds: f64,
}

/// Reads up to [`SNIFF_LEN`] leading bytes of a file.
pub(crate) async fn read_head(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = fs::File::open(path).await?;
    let mut head = vec![0_u8; SNIFF_LEN];
    let mut filled = 0;
    while filled < head.len() {
        let read = file.read(&mut head[filled..]).await?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    head.truncate(filled);
    Ok(head)
}

/// True when a body is an HTML/XML document: the shape of CDN error pages,
/// captive portals and soft-404s that arrive with a 2xx status. Signatures are
/// at least four bytes so a byte range that starts mid-file cannot match by
/// accident in practice.
pub(crate) fn looks_like_markup(head: &[u8]) -> bool {
    const SIGNATURES: [&[u8]; 8] = [
        b"<!doctype",
        b"<html",
        b"<?xml",
        b"<head",
        b"<body",
        b"<title",
        b"<error",
        b"<!--",
    ];
    let body = head.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(head);
    let leading_space = body
        .iter()
        .take(64)
        .take_while(|byte| byte.is_ascii_whitespace())
        .count();
    let body = &body[leading_space..];
    SIGNATURES.iter().any(|signature| {
        body.len() >= signature.len() && body[..signature.len()].eq_ignore_ascii_case(signature)
    })
}

/// Identifies the container a whole-resource segment starts with.
pub(crate) fn sniff_container(head: &[u8]) -> Option<MediaContainer> {
    // MPEG-TS first: its sync pattern is the strictest signature, and a TS
    // packet's payload bytes could otherwise pass the box-type test below.
    let sync_every = |start: usize, stride: usize| {
        head.len() > start && (start..head.len()).step_by(stride).all(|i| head[i] == 0x47)
    };
    if (head.len() >= 188 && sync_every(0, 188)) || (head.len() >= 192 && sync_every(4, 192)) {
        return Some(MediaContainer::MpegTs);
    }
    // EBML header (init) or Cluster (media segment) of WebM.
    if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) || head.starts_with(&[0x1F, 0x43, 0xB6, 0x75]) {
        return Some(MediaContainer::Matroska);
    }
    if head.len() >= 8 {
        let size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
        if (size == 0 || size == 1 || size >= 8) && is_box_type(&head[4..8]) {
            return Some(MediaContainer::IsoBmff);
        }
    }
    None
}

/// True when a segment starts a complete presentation (an MP4 `ftyp` or a
/// WebM EBML header), so it can be demuxed without a separate init segment.
pub(crate) fn starts_self_contained(head: &[u8]) -> bool {
    match sniff_container(head) {
        Some(MediaContainer::IsoBmff) => head.get(4..8) == Some(b"ftyp".as_slice()),
        Some(MediaContainer::Matroska) => head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]),
        _ => false,
    }
}

/// Walks the top-level ISO BMFF boxes and reports whether they cover the file
/// exactly. Text that merely starts like a box header, a truncated body or an
/// appended error page fails because a box overruns the file or a header is
/// not a box.
pub(crate) async fn iso_bmff_tiles_exactly(path: &Path) -> io::Result<bool> {
    let len = fs::metadata(path).await?.len();
    let mut file = fs::File::open(path).await?;
    let mut offset = 0_u64;
    for _ in 0..MAX_BOXES_WALKED {
        if offset == len {
            return Ok(true);
        }
        match read_box_header(&mut file, offset, len).await? {
            Some(header) if is_box_type(&header.kind) => offset = header.end,
            _ => return Ok(false),
        }
    }
    Ok(true)
}

/// Movie duration of an MP4 in seconds, from `moov/mvhd`; `None` when the file
/// has no readable movie header.
pub(crate) async fn mp4_movie_duration(path: &Path) -> io::Result<Option<f64>> {
    let len = fs::metadata(path).await?.len();
    let mut file = fs::File::open(path).await?;
    let Some(moov) = find_box(&mut file, 0, len, b"moov").await? else {
        return Ok(None);
    };
    let Some(mvhd) = find_box(&mut file, moov.payload_start, moov.end, b"mvhd").await? else {
        return Ok(None);
    };
    read_header_seconds(&mut file, &mvhd).await
}

/// Per-track durations of an MP4, from each `trak/mdia/mdhd` and its `hdlr`.
pub(crate) async fn mp4_track_durations(path: &Path) -> io::Result<Vec<TrackDuration>> {
    let len = fs::metadata(path).await?.len();
    let mut file = fs::File::open(path).await?;
    let Some(moov) = find_box(&mut file, 0, len, b"moov").await? else {
        return Ok(Vec::new());
    };
    let mut tracks = Vec::new();
    let mut offset = moov.payload_start;
    for _ in 0..MAX_BOXES_WALKED {
        let Some(child) = read_box_header(&mut file, offset, moov.end).await? else {
            break;
        };
        offset = child.end;
        if &child.kind != b"trak" {
            continue;
        }
        let Some(mdia) = find_box(&mut file, child.payload_start, child.end, b"mdia").await? else {
            continue;
        };
        let Some(hdlr) = find_box(&mut file, mdia.payload_start, mdia.end, b"hdlr").await? else {
            continue;
        };
        // version/flags(4) pre_defined(4) handler_type(4)
        if hdlr.end - hdlr.payload_start < 12 {
            continue;
        }
        file.seek(SeekFrom::Start(hdlr.payload_start + 8)).await?;
        let mut handler = [0_u8; 4];
        file.read_exact(&mut handler).await?;
        let Some(mdhd) = find_box(&mut file, mdia.payload_start, mdia.end, b"mdhd").await? else {
            continue;
        };
        if let Some(seconds) = read_header_seconds(&mut file, &mdhd).await? {
            tracks.push(TrackDuration { handler, seconds });
        }
    }
    Ok(tracks)
}

/// Reads `timescale`/`duration` from an `mvhd` or `mdhd` box, which share
/// their leading layout.
async fn read_header_seconds(file: &mut fs::File, header: &BoxHeader) -> io::Result<Option<f64>> {
    let payload_len = header.end - header.payload_start;
    if payload_len < 4 {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(header.payload_start)).await?;
    let mut version_flags = [0_u8; 4];
    file.read_exact(&mut version_flags).await?;
    let (timescale, duration) = if version_flags[0] == 1 {
        // creation(8) modification(8) timescale(4) duration(8)
        let mut fields = [0_u8; 28];
        if payload_len < 4 + 28 {
            return Ok(None);
        }
        file.read_exact(&mut fields).await?;
        (
            u32::from_be_bytes(fields[16..20].try_into().expect("4 bytes")),
            u64::from_be_bytes(fields[20..28].try_into().expect("8 bytes")),
        )
    } else {
        // creation(4) modification(4) timescale(4) duration(4)
        let mut fields = [0_u8; 16];
        if payload_len < 4 + 16 {
            return Ok(None);
        }
        file.read_exact(&mut fields).await?;
        (
            u32::from_be_bytes(fields[8..12].try_into().expect("4 bytes")),
            u64::from(u32::from_be_bytes(
                fields[12..16].try_into().expect("4 bytes"),
            )),
        )
    };
    if timescale == 0 {
        return Ok(None);
    }
    Ok(Some(duration as f64 / f64::from(timescale)))
}

/// Checks a remuxed MP4 before publication. `Err` carries an English
/// diagnostic; the engine wraps it in its own stable error code.
pub(crate) async fn check_remux_output(
    path: &Path,
    expectation: OutputExpectation,
) -> Result<(), String> {
    let output_bytes = fs::metadata(path)
        .await
        .map_err(|error| format!("output is unreadable: {error}"))?
        .len();
    let duration = mp4_movie_duration(path)
        .await
        .map_err(|error| format!("output is unreadable: {error}"))?;
    let Some(duration) = duration.filter(|seconds| *seconds > 0.0) else {
        return Err(format!(
            "output has no playable media ({output_bytes} bytes, no movie duration)"
        ));
    };
    if let Some(input_bytes) = expectation.input_media_bytes.filter(|bytes| *bytes > 0) {
        if (output_bytes as f64) < input_bytes as f64 * MIN_OUTPUT_BYTES_RATIO {
            return Err(format!(
                "output holds {output_bytes} bytes for {input_bytes} bytes of downloaded media"
            ));
        }
    }
    if let Some(expected) = expectation
        .expected_seconds
        .filter(|seconds| *seconds > 0.0)
    {
        if duration < expected * MIN_OUTPUT_DURATION_RATIO {
            return Err(format!(
                "output lasts {duration:.1}s of the {expected:.1}s the manifest declares"
            ));
        }
    }
    if expectation.track_seconds.is_empty() {
        return Ok(());
    }
    let tracks = mp4_track_durations(path)
        .await
        .map_err(|error| format!("output is unreadable: {error}"))?;
    for (handler, expected) in &expectation.track_seconds {
        if !expected.is_finite() || *expected <= 0.0 {
            continue;
        }
        let label = String::from_utf8_lossy(handler);
        let Some(track) = tracks.iter().find(|track| track.handler == *handler) else {
            return Err(format!("output has no {label} track"));
        };
        if track.seconds < expected * MIN_OUTPUT_DURATION_RATIO {
            return Err(format!(
                "output {label} track lasts {:.1}s of the {expected:.1}s the manifest declares",
                track.seconds
            ));
        }
    }
    Ok(())
}

struct BoxHeader {
    kind: [u8; 4],
    payload_start: u64,
    end: u64,
}

fn is_box_type(kind: &[u8]) -> bool {
    kind.iter()
        .all(|byte| byte.is_ascii_alphanumeric() || *byte == b' ')
}

async fn read_box_header(
    file: &mut fs::File,
    offset: u64,
    limit: u64,
) -> io::Result<Option<BoxHeader>> {
    let available = limit.saturating_sub(offset);
    if available < 8 {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(offset)).await?;
    let mut header = [0_u8; 8];
    file.read_exact(&mut header).await?;
    let kind = [header[4], header[5], header[6], header[7]];
    let (size, header_len) = match u32::from_be_bytes([header[0], header[1], header[2], header[3]])
    {
        // A zero size means the box runs to the end of its container.
        0 => (available, 8),
        1 => {
            if available < 16 {
                return Ok(None);
            }
            let mut large = [0_u8; 8];
            file.read_exact(&mut large).await?;
            (u64::from_be_bytes(large), 16)
        }
        size => (u64::from(size), 8),
    };
    if size < header_len || size > available {
        return Ok(None);
    }
    Ok(Some(BoxHeader {
        kind,
        payload_start: offset + header_len,
        end: offset + size,
    }))
}

async fn find_box(
    file: &mut fs::File,
    start: u64,
    end: u64,
    kind: &[u8; 4],
) -> io::Result<Option<BoxHeader>> {
    let mut offset = start;
    for _ in 0..MAX_BOXES_WALKED {
        if offset >= end {
            break;
        }
        let Some(header) = read_box_header(file, offset, end).await? else {
            break;
        };
        if &header.kind == kind {
            return Ok(Some(header));
        }
        offset = header.end;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn mp4_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut bytes = u32::try_from(8 + payload.len())
            .expect("small box")
            .to_be_bytes()
            .to_vec();
        bytes.extend_from_slice(kind);
        bytes.extend_from_slice(payload);
        bytes
    }

    fn mvhd_v0(timescale: u32, duration: u32) -> Vec<u8> {
        let mut payload = vec![0_u8; 4 + 8];
        payload.extend_from_slice(&timescale.to_be_bytes());
        payload.extend_from_slice(&duration.to_be_bytes());
        payload.extend_from_slice(&[0_u8; 80]);
        mp4_box(b"mvhd", &payload)
    }

    fn mvhd_v1(timescale: u32, duration: u64) -> Vec<u8> {
        let mut payload = vec![1_u8, 0, 0, 0];
        payload.extend_from_slice(&[0_u8; 16]);
        payload.extend_from_slice(&timescale.to_be_bytes());
        payload.extend_from_slice(&duration.to_be_bytes());
        payload.extend_from_slice(&[0_u8; 80]);
        mp4_box(b"mvhd", &payload)
    }

    struct TempFile(PathBuf);

    impl TempFile {
        fn new(name: &str, bytes: &[u8]) -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let unique = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!(
                "vibe-media-check-{}-{unique}-{name}",
                std::process::id()
            ));
            std::fs::write(&path, bytes).expect("write fixture");
            Self(path)
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn fragment() -> Vec<u8> {
        let mut bytes = mp4_box(b"styp", b"msdhmsix");
        bytes.extend(mp4_box(b"moof", &[0_u8; 24]));
        bytes.extend(mp4_box(b"mdat", &[7_u8; 300]));
        bytes
    }

    #[test]
    fn fun47_markup_bodies_are_recognised() {
        assert!(looks_like_markup(
            b"<!DOCTYPE html><html><body>403</body></html>"
        ));
        assert!(looks_like_markup(b"\r\n  <html lang=\"en\">"));
        assert!(looks_like_markup(
            b"\xEF\xBB\xBF<?xml version=\"1.0\"?><Error/>"
        ));
        assert!(looks_like_markup(
            b"<Error><Code>AccessDenied</Code></Error>"
        ));
        assert!(!looks_like_markup(&fragment()));
        assert!(!looks_like_markup(&[0x47, 0x40, 0x00, 0x10, 0x00]));
        assert!(!looks_like_markup(
            b"WEBVTT\n\n00:00.000 --> 00:01.000\nhi\n"
        ));
    }

    #[test]
    fn fun47_containers_are_sniffed() {
        let mut ts = vec![0_u8; 188 * 3];
        for packet in ts.chunks_mut(188) {
            packet[0] = 0x47;
        }
        assert_eq!(sniff_container(&ts), Some(MediaContainer::MpegTs));
        assert_eq!(sniff_container(&fragment()), Some(MediaContainer::IsoBmff));
        assert_eq!(
            sniff_container(&[0x1A, 0x45, 0xDF, 0xA3, 0x9F, 0x42, 0x86, 0x81]),
            Some(MediaContainer::Matroska)
        );
        // A short body starting with 'G' (0x47) is not a TS packet.
        assert_ne!(sniff_container(b"G"), Some(MediaContainer::MpegTs));
        assert_eq!(sniff_container(&[0_u8; 64]), None);
        assert_eq!(sniff_container(b""), None);
    }

    #[test]
    fn fun42_self_contained_segments_are_told_apart_from_fragments() {
        let mut file = mp4_box(b"ftyp", b"isom\0\0\0\x01");
        file.extend(mp4_box(b"moov", &mvhd_v0(1000, 1000)));
        assert!(starts_self_contained(&file));
        assert!(!starts_self_contained(&fragment()));
        assert!(starts_self_contained(&[0x1A, 0x45, 0xDF, 0xA3, 0, 0, 0, 0]));
        assert!(!starts_self_contained(&[
            0x1F, 0x43, 0xB6, 0x75, 0, 0, 0, 0
        ]));
    }

    #[tokio::test]
    async fn fun47_box_tiling_rejects_text_truncation_and_trailing_pages() {
        let good = TempFile::new("good.m4s", &fragment());
        assert!(iso_bmff_tiles_exactly(&good.0).await.expect("walk"));

        let mut open_ended = fragment();
        open_ended.extend_from_slice(&[0, 0, 0, 0]);
        open_ended.extend_from_slice(b"mdat");
        open_ended.extend_from_slice(&[1_u8; 40]);
        let open_ended = TempFile::new("open-ended.m4s", &open_ended);
        assert!(iso_bmff_tiles_exactly(&open_ended.0).await.expect("walk"));

        let mut trailing = fragment();
        trailing.extend_from_slice(b"<html>oops</html>");
        let trailing = TempFile::new("trailing.m4s", &trailing);
        assert!(!iso_bmff_tiles_exactly(&trailing.0).await.expect("walk"));

        let truncated = fragment();
        let truncated = TempFile::new("truncated.m4s", &truncated[..truncated.len() - 10]);
        assert!(!iso_bmff_tiles_exactly(&truncated.0).await.expect("walk"));

        // Plain text whose first eight bytes happen to read as a box header.
        let text = TempFile::new("text.m4s", b"Not Found: the requested segment is gone");
        assert!(!iso_bmff_tiles_exactly(&text.0).await.expect("walk"));
    }

    #[tokio::test]
    async fn fun42_movie_duration_reads_both_mvhd_versions() {
        let mut v0 = mp4_box(b"ftyp", b"isom\0\0\0\x01");
        v0.extend(mp4_box(b"free", &[0_u8; 8]));
        v0.extend(mp4_box(b"moov", &mvhd_v0(1000, 6000)));
        let v0 = TempFile::new("v0.mp4", &v0);
        assert_eq!(mp4_movie_duration(&v0.0).await.expect("read"), Some(6.0));

        let mut v1 = mp4_box(b"ftyp", b"isom\0\0\0\x01");
        v1.extend(mp4_box(b"moov", &mvhd_v1(90_000, 90_000 * 3)));
        let v1 = TempFile::new("v1.mp4", &v1);
        assert_eq!(mp4_movie_duration(&v1.0).await.expect("read"), Some(3.0));

        let bare = TempFile::new("bare.mp4", &mp4_box(b"ftyp", b"isom\0\0\0\x01"));
        assert_eq!(mp4_movie_duration(&bare.0).await.expect("read"), None);
    }

    #[tokio::test]
    async fn fun42_remux_output_check_rejects_empty_short_and_small_outputs() {
        let mut header_only = mp4_box(b"ftyp", b"isom\0\0\0\x01");
        header_only.extend(mp4_box(b"moov", &mvhd_v0(1000, 0)));
        let header_only = TempFile::new("empty.mp4", &header_only);
        let error = check_remux_output(&header_only.0, OutputExpectation::default())
            .await
            .expect_err("a zero-duration output is not media");
        assert!(error.contains("no playable media"), "{error}");

        let mut ten_seconds = mp4_box(b"ftyp", b"isom\0\0\0\x01");
        ten_seconds.extend(mp4_box(b"moov", &mvhd_v0(1000, 10_000)));
        ten_seconds.extend(mp4_box(b"mdat", &[0_u8; 1000]));
        let output_len = ten_seconds.len() as u64;
        let ten_seconds = TempFile::new("ten.mp4", &ten_seconds);

        check_remux_output(
            &ten_seconds.0,
            OutputExpectation {
                input_media_bytes: Some(output_len + 100),
                expected_seconds: Some(12.0),
                track_seconds: Vec::new(),
            },
        )
        .await
        .expect("an output close to its inputs passes");

        let error = check_remux_output(
            &ten_seconds.0,
            OutputExpectation {
                input_media_bytes: Some(output_len * 3),
                expected_seconds: None,
                track_seconds: Vec::new(),
            },
        )
        .await
        .expect_err("an output a third of its input is truncated");
        assert!(error.contains("bytes of downloaded media"), "{error}");

        let error = check_remux_output(
            &ten_seconds.0,
            OutputExpectation {
                input_media_bytes: None,
                expected_seconds: Some(30.0),
                track_seconds: Vec::new(),
            },
        )
        .await
        .expect_err("an output a third of the playlist duration is truncated");
        assert!(error.contains("the manifest declares"), "{error}");
    }

    fn trak(handler: &[u8; 4], timescale: u32, duration: u32) -> Vec<u8> {
        let mut mdhd = vec![0_u8; 4 + 8];
        mdhd.extend_from_slice(&timescale.to_be_bytes());
        mdhd.extend_from_slice(&duration.to_be_bytes());
        mdhd.extend_from_slice(&[0_u8; 4]);
        let mut hdlr = vec![0_u8; 8];
        hdlr.extend_from_slice(handler);
        hdlr.extend_from_slice(&[0_u8; 13]);
        let mut mdia = mp4_box(b"mdhd", &mdhd);
        mdia.extend(mp4_box(b"hdlr", &hdlr));
        let mut trak = mp4_box(b"tkhd", &[0_u8; 84]);
        trak.extend(mp4_box(b"mdia", &mdia));
        mp4_box(b"trak", &trak)
    }

    #[tokio::test]
    async fn fun42_per_track_check_catches_a_short_video_behind_full_audio() {
        // Video lost a third of its fragments; audio is intact, so the movie
        // duration and the total size both look healthy.
        let mut moov = mvhd_v0(1000, 3000);
        moov.extend(trak(b"vide", 12_800, 25_600));
        moov.extend(trak(b"soun", 48_000, 144_000));
        let mut file = mp4_box(b"ftyp", b"isom\0\0\0\x01");
        file.extend(mp4_box(b"moov", &moov));
        let file = TempFile::new("tracks.mp4", &file);

        let tracks = mp4_track_durations(&file.0).await.expect("read tracks");
        assert_eq!(
            tracks,
            vec![
                TrackDuration {
                    handler: HANDLER_VIDEO,
                    seconds: 2.0
                },
                TrackDuration {
                    handler: HANDLER_AUDIO,
                    seconds: 3.0
                },
            ]
        );
        let expectation = |video: f64| OutputExpectation {
            input_media_bytes: None,
            expected_seconds: Some(3.0),
            track_seconds: vec![(HANDLER_VIDEO, video), (HANDLER_AUDIO, 3.0)],
        };
        let error = check_remux_output(&file.0, expectation(3.0))
            .await
            .expect_err("a two-thirds video track is incomplete");
        assert!(error.contains("vide track lasts 2.0s"), "{error}");
        check_remux_output(&file.0, expectation(2.4))
            .await
            .expect("a track within the tolerance passes");

        let audio_only = OutputExpectation {
            track_seconds: vec![(HANDLER_VIDEO, 3.0)],
            ..OutputExpectation::default()
        };
        let mut no_video = mp4_box(b"ftyp", b"isom\0\0\0\x01");
        let mut moov = mvhd_v0(1000, 3000);
        moov.extend(trak(b"soun", 48_000, 144_000));
        no_video.extend(mp4_box(b"moov", &moov));
        let no_video = TempFile::new("no-video.mp4", &no_video);
        let error = check_remux_output(&no_video.0, audio_only)
            .await
            .expect_err("a mapped track missing from the output fails");
        assert!(error.contains("no vide track"), "{error}");
    }
}
