//! Self-describing, schema-versioned manifest and record codecs.
//!
//! Every file written by the v2 store starts with a magic string, a checked
//! schema version, a checked body length and a checksum. The version is read
//! before the body, so a future schema is reported as [`DecodeError::UnknownSchema`]
//! instead of being mistaken for corruption. Record bytes do not refer to the
//! manifest: a newly published record under an older valid manifest decodes on
//! its own.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::filesystem::{Encoding, Eol};

use super::{BufferId, Manifest, Record, SessionId, SCHEMA_VERSION};

pub(crate) const MANIFEST_MAGIC: &[u8] = b"vibe-recovery-manifest";
pub(crate) const RECORD_MAGIC: &[u8] = b"vibe-recovery-record";

/// Why a manifest or record could not be decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DecodeError {
    Truncated(&'static str),
    Corrupt(&'static str),
    UnknownSchema { found: u32, expected: u32 },
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncated(what) => write!(f, "truncated recovery data: {what}"),
            Self::Corrupt(what) => write!(f, "corrupt recovery data: {what}"),
            Self::UnknownSchema { found, expected } => write!(
                f,
                "unknown recovery schema version {found} (this build understands {expected})"
            ),
        }
    }
}

impl std::error::Error for DecodeError {}

pub(crate) fn encode_manifest(manifest: &Manifest) -> io::Result<Vec<u8>> {
    let id = manifest.session.as_str().as_bytes();
    if id.is_empty() || id.len() > 128 {
        return Err(invalid_input("session id length is out of range"));
    }
    let mut body = Vec::with_capacity(64);
    push_len_bytes(&mut body, id)?;
    body.extend_from_slice(&time_to_nanos(manifest.created)?.to_le_bytes());
    body.extend_from_slice(&manifest.process_id.to_le_bytes());
    body.extend_from_slice(&time_to_nanos(manifest.heartbeat)?.to_le_bytes());
    Ok(envelope(MANIFEST_MAGIC, &body))
}

pub(crate) fn decode_manifest(bytes: &[u8]) -> Result<Manifest, DecodeError> {
    let body = envelope_body(bytes, MANIFEST_MAGIC)?;
    let mut r = Reader::new(body);
    let id_bytes = r.length_bytes("session id")?;
    let id = std::str::from_utf8(id_bytes)
        .ok()
        .and_then(SessionId::parse)
        .ok_or(DecodeError::Corrupt("invalid session id"))?;
    let created = nanos_to_time(r.u64("created time")?);
    let process_id = r.u32("process id")?;
    let heartbeat = nanos_to_time(r.u64("heartbeat time")?);
    r.expect_end("manifest body")?;
    Ok(Manifest {
        session: id,
        created,
        process_id,
        heartbeat,
    })
}

pub(crate) fn encode_record(record: &Record) -> io::Result<Vec<u8>> {
    let (path_bytes, path_flag) = match &record.path {
        Some(path) if path.as_os_str().is_empty() => {
            return Err(invalid_input("a recovery record path cannot be empty"));
        }
        Some(path) => (path_to_bytes(path), true),
        None => (Vec::new(), false),
    };
    let (mtime_nanos, mtime_flag) = match record.disk_mtime {
        Some(time) => (time_to_nanos(time)?, true),
        None => (0, false),
    };

    let mut flags = 0u8;
    if path_flag {
        flags |= FLAG_PATH;
    }
    if record.dirty {
        flags |= FLAG_DIRTY;
    }
    if record.bom {
        flags |= FLAG_BOM;
    }
    if mtime_flag {
        flags |= FLAG_MTIME;
    }

    let mut body = Vec::with_capacity(128 + path_bytes.len() + record.text.len());
    body.extend_from_slice(&record.buffer.get().to_le_bytes());
    body.extend_from_slice(&record.generation.to_le_bytes());
    body.push(flags);
    body.push(encoding_wire(record.encoding));
    body.push(eol_wire(record.eol));
    body.extend_from_slice(&usize_to_u64(record.line, "cursor line")?.to_le_bytes());
    body.extend_from_slice(&usize_to_u64(record.col, "cursor column")?.to_le_bytes());
    body.extend_from_slice(&mtime_nanos.to_le_bytes());
    body.extend_from_slice(&record.disk_len.to_le_bytes());
    push_len_bytes(&mut body, &path_bytes)?;
    push_len_bytes(&mut body, record.text.as_bytes())?;
    Ok(envelope(RECORD_MAGIC, &body))
}

pub(crate) fn decode_record(bytes: &[u8]) -> Result<Record, DecodeError> {
    let body = envelope_body(bytes, RECORD_MAGIC)?;
    let mut r = Reader::new(body);
    let buffer = BufferId::new(r.u64("buffer id")?);
    let generation = r.u64("generation")?;
    let flags = r.u8("flags")?;
    if flags & !FLAG_ALL != 0 {
        return Err(DecodeError::Corrupt("unknown record flags"));
    }
    let encoding = encoding_from_wire(r.u8("encoding")?)?;
    let eol = eol_from_wire(r.u8("eol")?)?;
    let line = r.usize("cursor line")?;
    let col = r.usize("cursor column")?;
    let mtime_nanos = r.u64("disk mtime")?;
    let disk_len = r.u64("disk length")?;
    let path_bytes = r.length_bytes("path")?;
    let text_bytes = r.length_bytes("text")?;
    r.expect_end("record body")?;

    let path = match (flags & FLAG_PATH != 0, path_bytes.is_empty()) {
        (true, false) => Some(path_from_bytes(path_bytes)?),
        (false, true) => None,
        _ => {
            return Err(DecodeError::Corrupt(
                "record path flag and path length disagree",
            ));
        }
    };
    let mtime_flagged = flags & FLAG_MTIME != 0;
    if !mtime_flagged && mtime_nanos != 0 {
        return Err(DecodeError::Corrupt("record mtime flag and mtime disagree"));
    }
    let text = String::from_utf8(text_bytes.to_vec())
        .map_err(|_| DecodeError::Corrupt("record text is not valid UTF-8"))?;

    Ok(Record {
        buffer,
        generation,
        path,
        dirty: flags & FLAG_DIRTY != 0,
        line,
        col,
        disk_mtime: mtime_flagged.then(|| nanos_to_time(mtime_nanos)),
        disk_len,
        encoding,
        eol,
        bom: flags & FLAG_BOM != 0,
        text,
    })
}

const FLAG_PATH: u8 = 1 << 0;
const FLAG_DIRTY: u8 = 1 << 1;
const FLAG_BOM: u8 = 1 << 2;
const FLAG_MTIME: u8 = 1 << 3;
const FLAG_ALL: u8 = FLAG_PATH | FLAG_DIRTY | FLAG_BOM | FLAG_MTIME;

fn envelope(magic: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(magic.len() + 4 + 8 + body.len() + 8);
    out.extend_from_slice(magic);
    out.extend_from_slice(&SCHEMA_VERSION.to_le_bytes());
    out.extend_from_slice(&(body.len() as u64).to_le_bytes());
    out.extend_from_slice(body);
    out.extend_from_slice(&checksum(body).to_le_bytes());
    out
}

fn envelope_body<'a>(bytes: &'a [u8], magic: &[u8]) -> Result<&'a [u8], DecodeError> {
    let mut r = Reader::new(bytes);
    let found_magic = r.take(magic.len(), "magic")?;
    if found_magic != magic {
        return Err(DecodeError::Corrupt("wrong magic"));
    }
    let version = r.u32("schema version")?;
    if version != SCHEMA_VERSION {
        return Err(DecodeError::UnknownSchema {
            found: version,
            expected: SCHEMA_VERSION,
        });
    }
    let body = r.length_bytes("body")?;
    let expected = r.u64("checksum")?;
    r.expect_end("recovery file")?;
    if checksum(body) != expected {
        return Err(DecodeError::Corrupt("checksum mismatch"));
    }
    Ok(body)
}

fn checksum(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn push_len_bytes(out: &mut Vec<u8>, bytes: &[u8]) -> io::Result<()> {
    out.extend_from_slice(&usize_to_u64(bytes.len(), "length")?.to_le_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

fn usize_to_u64(value: usize, what: &str) -> io::Result<u64> {
    u64::try_from(value).map_err(|_| invalid_input(format!("{what} does not fit in u64")))
}

fn time_to_nanos(time: SystemTime) -> io::Result<u64> {
    let nanos = time
        .duration_since(UNIX_EPOCH)
        .map_err(|_| invalid_input("recovery timestamps before the Unix epoch are unsupported"))?
        .as_nanos();
    u64::try_from(nanos).map_err(|_| invalid_input("recovery timestamp is out of range"))
}

fn nanos_to_time(nanos: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_nanos(nanos)
}

fn encoding_wire(encoding: Encoding) -> u8 {
    match encoding {
        Encoding::Utf8 => 0,
        Encoding::Utf16Le => 1,
        Encoding::Utf16Be => 2,
    }
}

fn encoding_from_wire(value: u8) -> Result<Encoding, DecodeError> {
    match value {
        0 => Ok(Encoding::Utf8),
        1 => Ok(Encoding::Utf16Le),
        2 => Ok(Encoding::Utf16Be),
        _ => Err(DecodeError::Corrupt("unknown encoding value")),
    }
}

fn eol_wire(eol: Eol) -> u8 {
    match eol {
        Eol::Lf => 0,
        Eol::CrLf => 1,
        Eol::Cr => 2,
    }
}

fn eol_from_wire(value: u8) -> Result<Eol, DecodeError> {
    match value {
        0 => Ok(Eol::Lf),
        1 => Ok(Eol::CrLf),
        2 => Ok(Eol::Cr),
        _ => Err(DecodeError::Corrupt("unknown EOL value")),
    }
}

#[cfg(unix)]
fn path_to_bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(windows)]
fn path_to_bytes(path: &Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    let mut out = Vec::new();
    for unit in path.as_os_str().encode_wide() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

#[cfg(not(any(unix, windows)))]
fn path_to_bytes(path: &Path) -> Vec<u8> {
    path.to_string_lossy().into_owned().into_bytes()
}

#[cfg(unix)]
fn path_from_bytes(bytes: &[u8]) -> Result<PathBuf, DecodeError> {
    use std::os::unix::ffi::OsStringExt;
    Ok(PathBuf::from(std::ffi::OsString::from_vec(bytes.to_vec())))
}

#[cfg(windows)]
fn path_from_bytes(bytes: &[u8]) -> Result<PathBuf, DecodeError> {
    use std::os::windows::ffi::OsStringExt;
    if bytes.len() % 2 != 0 {
        return Err(DecodeError::Corrupt("odd-length Windows path"));
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    Ok(PathBuf::from(std::ffi::OsString::from_wide(&units)))
}

#[cfg(not(any(unix, windows)))]
fn path_from_bytes(bytes: &[u8]) -> Result<PathBuf, DecodeError> {
    std::str::from_utf8(bytes)
        .map(PathBuf::from)
        .map_err(|_| DecodeError::Corrupt("path is not valid UTF-8"))
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }

    fn take(&mut self, len: usize, what: &'static str) -> Result<&'a [u8], DecodeError> {
        if len > self.remaining() {
            return Err(DecodeError::Truncated(what));
        }
        let start = self.pos;
        self.pos += len;
        Ok(&self.bytes[start..self.pos])
    }

    fn u8(&mut self, what: &'static str) -> Result<u8, DecodeError> {
        Ok(self.take(1, what)?[0])
    }

    fn u32(&mut self, what: &'static str) -> Result<u32, DecodeError> {
        let bytes = self.take(4, what)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn u64(&mut self, what: &'static str) -> Result<u64, DecodeError> {
        let bytes = self.take(8, what)?;
        let mut array = [0u8; 8];
        array.copy_from_slice(bytes);
        Ok(u64::from_le_bytes(array))
    }

    fn usize(&mut self, what: &'static str) -> Result<usize, DecodeError> {
        usize::try_from(self.u64(what)?)
            .map_err(|_| DecodeError::Corrupt("length does not fit in usize"))
    }

    fn length_bytes(&mut self, what: &'static str) -> Result<&'a [u8], DecodeError> {
        let len = self.u64(what)?;
        let len = usize::try_from(len).map_err(|_| DecodeError::Corrupt("length exceeds usize"))?;
        self.take(len, what)
    }

    fn expect_end(&self, what: &'static str) -> Result<(), DecodeError> {
        if self.remaining() == 0 {
            Ok(())
        } else {
            Err(DecodeError::Corrupt(what))
        }
    }
}

fn invalid_input(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_record() -> Record {
        Record {
            buffer: BufferId::new(7),
            generation: 11,
            path: Some(PathBuf::from("/tmp/notes.txt")),
            dirty: true,
            line: 4,
            col: 9,
            disk_mtime: Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
            disk_len: 1234,
            encoding: Encoding::Utf16Le,
            eol: Eol::CrLf,
            bom: true,
            text: "hello\r\nworld".to_string(),
        }
    }

    /// Split an encoded file into the fixed prefix and the body, so a test can
    /// corrupt one field and recompute the envelope.
    fn body_and_prefix(bytes: &[u8], magic: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut r = Reader::new(bytes);
        let prefix = r.take(magic.len() + 4, "prefix").unwrap().to_vec();
        let body = r.length_bytes("body").unwrap().to_vec();
        (prefix, body)
    }

    fn rebuild(prefix: &[u8], body: &[u8]) -> Vec<u8> {
        let mut out = prefix.to_vec();
        out.extend_from_slice(&(body.len() as u64).to_le_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(&checksum(body).to_le_bytes());
        out
    }

    #[test]
    fn a_record_round_trips() {
        let record = sample_record();
        assert_eq!(
            decode_record(&encode_record(&record).unwrap()).unwrap(),
            record
        );
    }

    #[test]
    fn unknown_schema_is_reported_separately() {
        let mut bytes = encode_record(&sample_record()).unwrap();
        let version_at = RECORD_MAGIC.len();
        bytes[version_at..version_at + 4].copy_from_slice(&99u32.to_le_bytes());
        assert_eq!(
            decode_record(&bytes),
            Err(DecodeError::UnknownSchema {
                found: 99,
                expected: SCHEMA_VERSION
            })
        );
    }

    #[test]
    fn a_huge_text_length_is_rejected_before_reading() {
        let (prefix, mut body) =
            body_and_prefix(&encode_record(&sample_record()).unwrap(), RECORD_MAGIC);
        // buffer 8 + generation 8 + flags/encoding/eol 3 + line/col 16 +
        // mtime/disk_len 16 = 51, then path_len + path, then text_len.
        let path_len_at = 51;
        let path_len =
            u64::from_le_bytes(body[path_len_at..path_len_at + 8].try_into().unwrap()) as usize;
        let text_len_at = path_len_at + 8 + path_len;
        body[text_len_at..text_len_at + 8].copy_from_slice(&u64::MAX.to_le_bytes());
        let error = decode_record(&rebuild(&prefix, &body)).unwrap_err();
        assert!(matches!(error, DecodeError::Truncated("text")), "{error:?}");
    }

    #[test]
    fn a_huge_path_length_is_rejected_before_reading() {
        let (prefix, mut body) =
            body_and_prefix(&encode_record(&sample_record()).unwrap(), RECORD_MAGIC);
        let path_len_at = 51;
        body[path_len_at..path_len_at + 8].copy_from_slice(&u64::MAX.to_le_bytes());
        let error = decode_record(&rebuild(&prefix, &body)).unwrap_err();
        assert!(matches!(error, DecodeError::Truncated("path")), "{error:?}");
    }

    #[test]
    fn a_huge_body_length_is_rejected_without_allocating() {
        let mut bytes = encode_record(&sample_record()).unwrap();
        let body_len_at = RECORD_MAGIC.len() + 4;
        bytes[body_len_at..body_len_at + 8].copy_from_slice(&u64::MAX.to_le_bytes());
        let error = decode_record(&bytes).unwrap_err();
        assert!(matches!(error, DecodeError::Truncated("body")), "{error:?}");
    }

    #[test]
    fn unknown_flags_enums_and_trailing_bytes_are_rejected() {
        let (prefix, mut body) =
            body_and_prefix(&encode_record(&sample_record()).unwrap(), RECORD_MAGIC);
        let flags_at = 16;
        body[flags_at] |= 0x80;
        let error = decode_record(&rebuild(&prefix, &body)).unwrap_err();
        assert!(
            matches!(error, DecodeError::Corrupt("unknown record flags")),
            "{error:?}"
        );

        let (prefix, mut body) =
            body_and_prefix(&encode_record(&sample_record()).unwrap(), RECORD_MAGIC);
        let encoding_at = 17;
        body[encoding_at] = 9;
        let error = decode_record(&rebuild(&prefix, &body)).unwrap_err();
        assert!(
            matches!(error, DecodeError::Corrupt("unknown encoding value")),
            "{error:?}"
        );

        let mut bytes = encode_record(&sample_record()).unwrap();
        bytes.push(0);
        let error = decode_record(&bytes).unwrap_err();
        assert!(
            matches!(error, DecodeError::Corrupt("recovery file")),
            "{error:?}"
        );
    }

    #[test]
    fn a_truncated_record_is_not_misread() {
        let bytes = encode_record(&sample_record()).unwrap();
        assert!(matches!(
            decode_record(&bytes[..bytes.len() - 1]),
            Err(DecodeError::Truncated(_))
        ));
    }

    #[test]
    fn a_checksum_mismatch_is_corruption() {
        let (prefix, mut body) =
            body_and_prefix(&encode_record(&sample_record()).unwrap(), RECORD_MAGIC);
        body[0] ^= 0xff;
        let mut bytes = rebuild(&prefix, &body);
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        let error = decode_record(&bytes).unwrap_err();
        assert!(
            matches!(error, DecodeError::Corrupt("checksum mismatch")),
            "{error:?}"
        );
    }

    #[test]
    fn the_manifest_round_trips() {
        let manifest = Manifest {
            session: SessionId::parse("s-abc-123").unwrap(),
            created: UNIX_EPOCH + Duration::from_secs(10),
            process_id: 42,
            heartbeat: UNIX_EPOCH + Duration::from_secs(20),
        };
        assert_eq!(
            decode_manifest(&encode_manifest(&manifest).unwrap()).unwrap(),
            manifest
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_path_round_trips_on_unix() {
        use std::os::unix::ffi::OsStringExt;
        let mut record = sample_record();
        record.path = Some(PathBuf::from(std::ffi::OsString::from_vec(
            b"/tmp/not-\xff-utf8".to_vec(),
        )));
        assert_eq!(
            decode_record(&encode_record(&record).unwrap()).unwrap(),
            record
        );
    }
}
