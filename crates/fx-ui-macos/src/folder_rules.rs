//! The Exclude tab's folder lists as pure data: which folders are left out
//! of search and which folders inside them are added back, and how the
//! settings file writes a list of paths or names so any path round-trips.
//!
//! # Left out and added back
//!
//! A folder in the left-out list is left out with everything inside it. A
//! folder in the added-back list is searched again, though a folder above
//! it is left out; so it must lie inside a left-out folder
//! ([`AddBack::NotInsideLeftOut`] otherwise: the folder is already
//! searched, and the Exclude tab says so). Removing a left-out folder also
//! removes the folders added back inside it, unless another left-out folder
//! still covers them ([`remove_left_out`]).
//!
//! # The file encoding
//!
//! The settings file is line-based `key=value`, and a path can hold any
//! byte but NUL: a newline, an `=`, a `%`, spaces at its ends (which
//! reading trims) or bytes that aren't UTF-8. [`escape`] therefore writes
//! text as itself except `%`, control characters, whitespace at either end
//! and the characters in `extra` (a field separator), which become `%XX`
//! (two upper-case hexadecimal digits per byte), and any byte that isn't
//! part of valid UTF-8 likewise. [`unescape`] reads it back to the same
//! bytes. A list is one `key=value` line per entry, in order.

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// `bytes` as settings-file text. See the module documentation.
pub fn escape_bytes(bytes: &[u8], extra: &[char]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut first = true;
    let chunks: Vec<_> = bytes.utf8_chunks().collect();
    let last_chunk = chunks.len().saturating_sub(1);
    for (n, chunk) in chunks.iter().enumerate() {
        let valid = chunk.valid();
        let count = valid.chars().count();
        for (k, c) in valid.chars().enumerate() {
            let at_start = first && k == 0;
            let at_end = n == last_chunk && chunk.invalid().is_empty() && k + 1 == count;
            let plain = c != '%'
                && !c.is_control()
                && !extra.contains(&c)
                && !(c.is_whitespace() && (at_start || at_end));
            if plain {
                out.push(c);
            } else {
                let mut buf = [0u8; 4];
                for b in c.encode_utf8(&mut buf).bytes() {
                    push_hex(&mut out, b);
                }
            }
        }
        for &b in chunk.invalid() {
            push_hex(&mut out, b);
        }
        if !valid.is_empty() || !chunk.invalid().is_empty() {
            first = false;
        }
    }
    out
}

fn push_hex(out: &mut String, byte: u8) {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    out.push('%');
    out.push(char::from(DIGITS[usize::from(byte >> 4)]));
    out.push(char::from(DIGITS[usize::from(byte & 15)]));
}

/// `text` as settings-file text; see [`escape_bytes`].
pub fn escape(text: &str, extra: &[char]) -> String {
    escape_bytes(text.as_bytes(), extra)
}

/// A path as settings-file text; see [`escape_bytes`].
pub fn escape_path(path: &Path, extra: &[char]) -> String {
    escape_bytes(path.as_os_str().as_bytes(), extra)
}

/// The bytes `text` stands for: [`escape_bytes`] undone. A `%` not followed
/// by two hexadecimal digits stays as it is.
pub fn unescape_bytes(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'F' => Some(b - b'A' + 10),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

/// `text` read back from [`escape`]'s output, with invalid UTF-8 replaced.
pub fn unescape(text: &str) -> String {
    String::from_utf8_lossy(&unescape_bytes(text)).into_owned()
}

/// A path read back from [`escape_path`]'s output.
pub fn unescape_path(text: &str) -> PathBuf {
    PathBuf::from(OsString::from_vec(unescape_bytes(text)))
}

/// Whether `folder` lies inside `parent`, strictly: a folder is not inside
/// itself.
pub fn is_inside(folder: &Path, parent: &Path) -> bool {
    folder != parent && folder.starts_with(parent)
}

/// The deepest of `left_out` that `folder` lies inside.
pub fn left_out_parent<'a>(folder: &Path, left_out: &'a [PathBuf]) -> Option<&'a Path> {
    left_out
        .iter()
        .map(PathBuf::as_path)
        .filter(|p| is_inside(folder, p))
        .max_by_key(|p| p.components().count())
}

/// What adding a folder to the added-back list did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddBack {
    /// The folder was added.
    Added,
    /// The folder is already in the list.
    AlreadyThere,
    /// The folder is not inside a left-out folder: it is searched already.
    NotInsideLeftOut,
    /// The folder is itself left out; it comes back by removing it from the
    /// first list.
    IsLeftOut,
}

/// Adds `folder` to `back` if it lies inside one of `left_out`.
pub fn add_back(left_out: &[PathBuf], back: &mut Vec<PathBuf>, folder: &Path) -> AddBack {
    if left_out.iter().any(|p| p == folder) {
        return AddBack::IsLeftOut;
    }
    if left_out_parent(folder, left_out).is_none() {
        return AddBack::NotInsideLeftOut;
    }
    if back.iter().any(|p| p == folder) {
        return AddBack::AlreadyThere;
    }
    back.push(folder.to_path_buf());
    AddBack::Added
}

/// Adds `folder` to `left_out`; `false` when it is there already.
pub fn add_left_out(left_out: &mut Vec<PathBuf>, folder: &Path) -> bool {
    if left_out.iter().any(|p| p == folder) {
        return false;
    }
    left_out.push(folder.to_path_buf());
    true
}

/// Removes `folder` from `left_out`, and from `back` the folders that were
/// added back inside it and are no longer inside a left-out folder.
/// Returns whether `folder` was in the list.
pub fn remove_left_out(
    left_out: &mut Vec<PathBuf>,
    back: &mut Vec<PathBuf>,
    folder: &Path,
) -> bool {
    let Some(at) = left_out.iter().position(|p| p == folder) else {
        return false;
    };
    left_out.remove(at);
    back.retain(|b| !is_inside(b, folder) || left_out_parent(b, left_out).is_some());
    true
}

/// The last part of `path`, as a folder row names it ("Caches"); the whole
/// path for one without a name ("/").
pub fn folder_name(path: &Path) -> String {
    match path.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => path.to_string_lossy().into_owned(),
    }
}

/// `path` as a folder row's second line shows it: "~/Library/Caches" under
/// the home folder `home`, else the full path.
pub fn display_path(path: &Path, home: Option<&Path>) -> String {
    let text = path.to_string_lossy();
    let home = home.map(|h| h.to_string_lossy());
    crate::formats::display_folder(&text, home.as_deref()).into_owned()
}

/// What an added-back folder's row says at its right: "inside Archive", the
/// name of the left-out folder it lies in. Empty when it lies in none.
pub fn inside_text(folder: &Path, left_out: &[PathBuf]) -> String {
    left_out_parent(folder, left_out)
        .map(|p| format!("inside {}", folder_name(p)))
        .unwrap_or_default()
}

/// The line shown when an added-back folder isn't inside a left-out one:
/// "Projects isn't inside a left-out folder, so it's already searched."
pub fn not_inside_text(folder: &Path) -> String {
    format!(
        "{} isn\u{2019}t inside a left-out folder, so it\u{2019}s already searched.",
        folder_name(folder)
    )
}

/// The line shown when the folder to add back is a left-out folder itself.
pub fn is_left_out_text(folder: &Path) -> String {
    format!(
        "{} is left out itself. Remove it from the folders left out to search it again.",
        folder_name(folder)
    )
}
