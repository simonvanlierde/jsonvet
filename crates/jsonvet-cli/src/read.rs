//! Bounded reads of the files jsonvet checks and of its config, schema and ignore files.

use std::io::{self, Read};
use std::path::Path;

use crate::messages;

/// `path` opened for reading, with its size, if it is a regular file or a symlink to one. The
/// type is checked on the open file, not the path, so a path swapped for a FIFO or a device after
/// a check is still refused, and on Unix opening a FIFO does not wait for a writer.
fn open_regular(path: &Path) -> io::Result<Option<(std::fs::File, u64)>> {
    // NOTE: elsewhere the path is checked before the open, which a swap can race; Windows
    // has no FIFO to swap in at a file path.
    #[cfg(not(unix))]
    if !std::fs::metadata(path)?.is_file() {
        return Ok(None);
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    // A regular file reads the same without blocking.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = options.open(path)?;
    let meta = file.metadata()?;
    Ok(meta.is_file().then_some((file, meta.len())))
}

/// A file's text, or why it has none. Only regular files are read, so a FIFO cannot hang the
/// run and a device such as `/dev/zero` cannot fill memory. A symlink to a regular file is
/// followed, as `cat` would.
pub(crate) fn read(path: &Path) -> Result<String, String> {
    let read = open_regular(path).and_then(|opened| {
        if let Some((file, len)) = opened {
            // The size is known already: `fs::read`, and `File`'s own `read_to_end`, would ask
            // the system for it again. `take` reads to the end without asking. A file too big for
            // memory fails alone, as an error, rather than aborting the run, but only where an
            // oversized reservation fails: Linux's default heuristic overcommit
            // (`vm.overcommit_memory=0`). Under mode 1 or on macOS it succeeds and the read can
            // fill memory. NOTE: no cap against available memory, as std has no portable query.
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(usize::try_from(len).unwrap_or(usize::MAX))?;
            file.take(u64::MAX)
                .read_to_end(&mut bytes)
                .map(|_| Some(bytes))
        } else {
            Ok(None)
        }
    });
    match read {
        Ok(Some(bytes)) => decode(bytes),
        Ok(None) => Err(messages::text("read.not-regular").to_owned()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            Err(messages::text("read.missing").to_owned())
        }
        Err(e) => Err(messages::fill("read.error", &[("error", &e)])),
    }
}

/// Standard input's text, or why it has none. Empty input is an empty file.
pub(crate) fn read_stdin() -> Result<String, String> {
    let mut bytes = Vec::new();
    match io::stdin().lock().read_to_end(&mut bytes) {
        Ok(_) => decode(bytes),
        Err(e) => Err(messages::fill("read.error", &[("error", &e)])),
    }
}

/// A file's bytes as UTF-8 text. A UTF-16 or UTF-32 file says so, rather than that its first
/// byte is not UTF-8: by its byte order mark, or without one by where the zero bytes of its first
/// two characters fall, as RFC 4627 section 3 tells the encodings apart.
fn decode(bytes: Vec<u8>) -> Result<String, String> {
    // Without a mark, a text these patterns match would fail the check anyway: a zero byte is
    // U+0000, and outside a string no dialect allows it. JSON5 does allow it raw inside one, so
    // a first byte that opens a string is left alone.
    let opens_string = |b: u8| b == b'"' || b == b'\'';
    // UTF-32 LE first: its mark starts with UTF-16 LE's.
    let encoding = match *bytes.as_slice() {
        [0xFF, 0xFE, 0, 0, ..] => Some("UTF-32 (LE)"),
        [0, 0, 0xFE, 0xFF, ..] => Some("UTF-32 (BE)"),
        [0xFF, 0xFE, ..] => Some("UTF-16 (LE)"),
        [0xFE, 0xFF, ..] => Some("UTF-16 (BE)"),
        [0, 0, 0, a, ..] if a != 0 => Some("UTF-32 (BE)"),
        [0, a, 0, b, ..] if a != 0 && b != 0 => Some("UTF-16 (BE)"),
        [a, 0, 0, 0, ..] if a != 0 && !opens_string(a) => Some("UTF-32 (LE)"),
        [a, 0, b, 0, ..] if a != 0 && b != 0 && !opens_string(a) => Some("UTF-16 (LE)"),
        _ => None,
    };
    if let Some(encoding) = encoding {
        return Err(messages::fill("read.encoding", &[("encoding", &encoding)]));
    }
    String::from_utf8(bytes).map_err(|e| {
        let byte = e.utf8_error().valid_up_to();
        messages::fill("read.not-utf8", &[("byte", &byte)])
    })
}

/// The most a config file or an ignore file may hold: real ones take a few kilobytes.
pub(crate) const MAX_CONFIG_BYTES: u64 = 16 << 20;

/// The most a `--schema` file may hold: 40 times the largest schema on schemastore.org
/// (1.6 MB), and room for the 5,000,000 objects and arrays a schema may hold at 2 to 3 bytes each.
pub(crate) const MAX_SCHEMA_BYTES: u64 = 64 << 20;

/// The text of a config or schema file of at most `max` bytes. As in [`read`], only a regular
/// file, or a symlink to one, is opened, so a FIFO cannot hang the run and `/dev/zero` cannot
/// fill memory.
pub(crate) fn read_small(path: &Path, max: u64) -> io::Result<String> {
    String::from_utf8(read_small_bytes(path, max)?).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "stream did not contain valid UTF-8",
        )
    })
}

/// [`read_small`], as bytes.
pub(crate) fn read_small_bytes(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    let Some((file, _)) = open_regular(path)? else {
        return Err(io::Error::other(messages::text("read.not-regular")));
    };
    let mut bytes = Vec::new();
    // The cap holds even for a file that grows after the check.
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        let mb = max >> 20;
        return Err(io::Error::other(messages::fill(
            "read.too-large",
            &[("mb", &mb)],
        )));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    /// The type is checked on the opened file, and opening a FIFO with no writer returns at
    /// once, so a path swapped for one between a check and the open cannot hang the run.
    #[cfg(unix)]
    #[test]
    fn opening_a_fifo_does_not_wait_for_a_writer() {
        let dir = std::env::temp_dir().join(format!("jsonvet-fifo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        let fifo = dir.join("fifo.json");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("run mkfifo");
        assert!(made.success());
        let (send, receive) = std::sync::mpsc::channel();
        let path = fifo.clone();
        std::thread::spawn(move || {
            let opened = super::open_regular(&path).map(|o| o.is_none());
            let _ = send.send(opened.map_err(|e| e.to_string()));
        });
        let refused = receive.recv_timeout(std::time::Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            refused,
            Ok(Ok(true)),
            "the open waited, or did not refuse the FIFO"
        );
    }
}
