//! Reading files into buffer text, and turning buffer text back into file bytes.
//!
//! Everything here blocks on the file system, so the shell calls it off the UI thread.

use std::io;
use std::path::Path;

use ropey::Rope;
use sha2::{Digest as _, Sha256};

use crate::store::{Edit, Version};

/// The sha256 of a file's bytes. The shell knows its own writes by this hash.
pub type Hash = [u8; 32];

/// Files larger than this do not open, so one stray click cannot hold gigabytes.
pub const MAX_FILE: u64 = 32 << 20;

pub fn hash(bytes: &[u8]) -> Hash {
    Sha256::digest(bytes).into()
}

/// How a file's text is laid out in bytes. Buffers always hold `\n` line breaks and no BOM,
/// and a save writes the file back the way it was read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Encoding {
    pub bom: bool,
    /// Every line break in the file is `\r\n`. A file that mixes breaks is kept as it is.
    pub crlf: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub text: String,
    pub encoding: Encoding,
    pub hash: Hash,
    /// The user cannot write the file, so a save refuses instead of replacing it.
    pub read_only: bool,
}

#[derive(Debug)]
pub enum LoadError {
    NotUtf8,
    TooLarge(u64),
    Io(io::Error),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::NotUtf8 => write!(f, "not UTF-8 text"),
            LoadError::TooLarge(len) => {
                write!(
                    f,
                    "{} MB is over the {} MB limit",
                    len >> 20,
                    MAX_FILE >> 20
                )
            }
            LoadError::Io(e) => write!(f, "{e}"),
        }
    }
}

const BOM: &str = "\u{feff}";

pub fn decode(bytes: &[u8]) -> Result<Loaded, LoadError> {
    let hash = hash(bytes);
    let text = std::str::from_utf8(bytes).map_err(|_| LoadError::NotUtf8)?;
    let (bom, text) = match text.strip_prefix(BOM) {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let breaks = text.matches('\n').count();
    // `\r\r\n` would decode to `\r\n`, which a save cannot tell from a pasted CRLF, so a
    // file holding it keeps its breaks as they are.
    let crlf = breaks > 0 && text.matches("\r\n").count() == breaks && !text.contains("\r\r\n");
    let text = if crlf {
        text.replace("\r\n", "\n")
    } else {
        text.to_string()
    };
    Ok(Loaded {
        text,
        encoding: Encoding { bom, crlf },
        hash,
        read_only: false,
    })
}

pub fn encode(text: &Rope, encoding: Encoding) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() + if encoding.crlf { text.len() / 16 } else { 0 });
    if encoding.bom {
        out.extend_from_slice(BOM.as_bytes());
    }
    for chunk in text.chunks() {
        if encoding.crlf {
            for piece in chunk.split_inclusive('\n') {
                match piece.strip_suffix('\n') {
                    Some(line) => {
                        out.extend_from_slice(line.as_bytes());
                        // A pasted `\r\n` is already a CRLF break; adding one would write `\r\r\n`.
                        if out.last() != Some(&b'\r') {
                            out.push(b'\r');
                        }
                        out.push(b'\n');
                    }
                    None => out.extend_from_slice(piece.as_bytes()),
                }
            }
        } else {
            out.extend_from_slice(chunk.as_bytes());
        }
    }
    out
}

pub fn read(path: &Path) -> Result<Loaded, LoadError> {
    let len = std::fs::metadata(path).map_err(LoadError::Io)?.len();
    if len > MAX_FILE {
        return Err(LoadError::TooLarge(len));
    }
    let mut loaded = decode(&std::fs::read(path).map_err(LoadError::Io)?)?;
    loaded.read_only = !writable(path);
    Ok(loaded)
}

/// Whether the user may write `path`. Opening for write without truncating asks the kernel,
/// which knows the owner, the mode, and any ACL, and changes nothing.
pub fn writable(path: &Path) -> bool {
    !matches!(
        std::fs::OpenOptions::new().write(true).open(path),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied
    )
}

/// The key a buffer for `path` is stored under: the file a symlink points at, so every path
/// to one file shares one buffer. Blocks on the file system.
pub fn key(path: &Path) -> std::io::Result<std::path::PathBuf> {
    std::fs::canonicalize(path)
}

/// The one edit that turns `old` into `new`: everything between their common prefix and
/// common suffix. `None` when the texts are equal. Keeping the edit small keeps the user's
/// cursor and scroll position when a file reloads.
pub fn minimal_edit(old: &Rope, new: &str) -> Option<Edit> {
    let old_len = old.len();
    let mut prefix = 0;
    'outer: for chunk in old.chunks() {
        for (a, b) in chunk.bytes().zip(new.as_bytes()[prefix..].iter()) {
            if a != *b {
                break 'outer;
            }
            prefix += 1;
        }
        if prefix == new.len() {
            break;
        }
    }
    if prefix == old_len && prefix == new.len() {
        return None;
    }
    let max_suffix = (old_len - prefix).min(new.len() - prefix);
    let mut suffix = 0;
    let new_bytes = new.as_bytes();
    while suffix < max_suffix && old.byte(old_len - 1 - suffix) == new_bytes[new.len() - 1 - suffix]
    {
        suffix += 1;
    }
    // Both texts are UTF-8, so widen to the nearest boundary that is one in both.
    while !(old.is_char_boundary(prefix) && new.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    while !(old.is_char_boundary(old_len - suffix) && new.is_char_boundary(new.len() - suffix)) {
        suffix -= 1;
    }
    Some(Edit {
        range: prefix..old_len - suffix,
        text: new[prefix..new.len() - suffix].to_string(),
    })
}

/// A file as it was on disk, read against the buffer text at `base_version`.
#[derive(Debug, Clone)]
pub struct DiskRead {
    pub base_version: Version,
    /// The buffer's write generation when the read was asked for. A read that overlaps a
    /// save is thrown away, because it may have seen the file from before the save.
    pub generation: u64,
    pub loaded: Loaded,
    /// The edit from the buffer text at `base_version` to the file's text.
    pub edit: Option<Edit>,
}

/// Reads `path` and diffs it against `snapshot`. `Ok(None)` means the file is gone.
pub fn read_against(
    path: &Path,
    base_version: Version,
    generation: u64,
    snapshot: &Rope,
) -> Result<Option<DiskRead>, LoadError> {
    match read(path) {
        Ok(loaded) => {
            let edit = minimal_edit(snapshot, &loaded.text);
            Ok(Some(DiskRead {
                base_version,
                generation,
                loaded,
                edit,
            }))
        }
        Err(LoadError::Io(e)) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crlf_files_load_with_lf_and_save_with_crlf() {
        let loaded = decode(b"a\r\nb\r\n").unwrap();
        assert_eq!(loaded.text, "a\nb\n");
        assert!(loaded.encoding.crlf);
        let out = encode(&Rope::from_str("a\nx\nb\n"), loaded.encoding);
        assert_eq!(out, b"a\r\nx\r\nb\r\n");
    }

    #[test]
    fn pasted_crlf_in_a_crlf_file_saves_as_one_crlf() {
        let crlf = Encoding {
            bom: false,
            crlf: true,
        };
        assert_eq!(
            encode(&Rope::from_str("a\nb\r\nc\n"), crlf),
            b"a\r\nb\r\nc\r\n"
        );
    }

    #[test]
    fn mixed_line_breaks_are_kept_as_they_are() {
        let loaded = decode(b"a\r\nb\nc").unwrap();
        assert_eq!(loaded.text, "a\r\nb\nc");
        assert!(!loaded.encoding.crlf);
        assert_eq!(
            encode(&Rope::from_str(&loaded.text), loaded.encoding),
            b"a\r\nb\nc"
        );
    }

    #[test]
    fn a_bom_round_trips_and_is_not_in_the_text() {
        let loaded = decode("\u{feff}héllo".as_bytes()).unwrap();
        assert_eq!(loaded.text, "héllo");
        assert_eq!(
            encode(&Rope::from_str("héllo!"), loaded.encoding),
            "\u{feff}héllo!".as_bytes()
        );
    }

    #[test]
    fn a_doubled_carriage_return_before_a_break_round_trips() {
        let bytes = b"a\r\r\nb\r\n";
        let loaded = decode(bytes).unwrap();
        assert_eq!(
            encode(&Rope::from_str(&loaded.text), loaded.encoding),
            bytes
        );
    }

    proptest::proptest! {
        #[test]
        fn unedited_bytes_round_trip(
            bytes in proptest::collection::vec(proptest::sample::select(&b"a\r\n"[..]), 0..24),
            bom: bool,
        ) {
            let mut file = if bom { "\u{feff}".as_bytes().to_vec() } else { vec![] };
            file.extend(bytes);
            let loaded = decode(&file).unwrap();
            proptest::prop_assert_eq!(encode(&Rope::from_str(&loaded.text), loaded.encoding), file);
        }
    }

    #[test]
    fn invalid_utf8_does_not_load() {
        assert!(matches!(decode(b"\xff\xfe"), Err(LoadError::NotUtf8)));
    }

    #[test]
    fn minimal_edit_is_the_middle_that_changed_and_respects_char_boundaries() {
        let old = Rope::from_str("héllo wörld");
        let edit = minimal_edit(&old, "héllo wärld").unwrap();
        let mut text = old.to_string();
        text.replace_range(edit.range.clone(), &edit.text);
        assert_eq!(text, "héllo wärld");
        assert!(edit.range.len() <= "ö".len());
        assert_eq!(minimal_edit(&old, "héllo wörld"), None);
        for new in ["", "x", "héllo", "wörld", "héllo wörld!", "éé"] {
            let edit = minimal_edit(&old, new).unwrap();
            let mut text = old.to_string();
            text.replace_range(edit.range, &edit.text);
            assert_eq!(text, new);
        }
    }
}
