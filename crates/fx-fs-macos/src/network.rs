//! The network folders' walker on macOS (runs 6.1 and 6.2).
//!
//! The walker itself is platform-neutral and lives in `fx_fs::network`
//! (re-exported here): it runs every folder read on a reader thread of its
//! own under a watchdog, so a share that stops answering never holds up
//! its caller. This module adds what is macOS's:
//!
//! * [`BulkReader`], the [`DirReader`]: opens a folder read-only and lists
//!   it with `getattrlistbulk(2)`, the same attributes the disk scanner
//!   reads, on a reader thread at the background quality-of-service class
//!   ([`DirReader::prepare_thread`]);
//! * [`MacShareMounts`], the [`ShareMounts`]: the network mounts in the
//!   kernel's mount table ([`crate::volumes::list_mounts`]) that name a
//!   share ([`crate::volumes::MountInfo::share`]). Reading the table never
//!   touches a share.

pub use fx_fs::network::*;

#[cfg(target_os = "macos")]
use std::io;

/// The mounted network shares, from the kernel's mount table.
#[derive(Debug, Clone, Copy, Default)]
pub struct MacShareMounts;

#[cfg(target_os = "macos")]
impl ShareMounts for MacShareMounts {
    fn mounted(&self) -> io::Result<Vec<MountedShare>> {
        let mounts = crate::volumes::list_mounts()?;
        Ok(mounts
            .into_iter()
            .filter_map(|m| {
                let share = m.share()?;
                Some(MountedShare {
                    key: share.key(),
                    server: share.server,
                    name: share.share,
                    mount_point: m.mount_point,
                })
            })
            .collect())
    }
}

/// Sets the calling thread's class to background (a refusal is ignored).
#[cfg(target_os = "macos")]
fn set_background_class() {
    // SAFETY: changes only the calling thread; the class is a documented
    // value and 0 is the default relative priority.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_BACKGROUND, 0);
    }
}

#[cfg(target_os = "macos")]
pub use macos::BulkReader;

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;
    use std::ffi::{CString, OsStr, c_int, c_void};
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use fx_model::EntryKind;

    use super::{DirReader, ListedEntry, Listing};
    use crate::attrbuf::{
        ATTR_BIT_MAP_COUNT, Descend, Entries, REQUESTED_DIR_ATTRS, REQUESTED_FILE_ATTRS,
        REQUESTED_OPTIONS, WALKER_COMMON_ATTRS, descend_decision,
    };

    /// `struct attrlist` from `sys/attr.h`.
    #[repr(C)]
    struct AttrList {
        bitmapcount: u16,
        reserved: u16,
        commonattr: u32,
        volattr: u32,
        dirattr: u32,
        fileattr: u32,
        forkattr: u32,
    }

    unsafe extern "C" {
        fn getattrlistbulk(
            dirfd: c_int,
            attr_list: *mut c_void,
            attr_buf: *mut c_void,
            attr_buf_size: usize,
            options: u64,
        ) -> c_int;
    }

    /// The listing buffer of the reader thread: 128 KiB, a few hundred
    /// entries a call.
    const BUF_SIZE: usize = 128 * 1024;

    thread_local! {
        static BUF: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    }

    /// An open folder, closed on drop.
    struct Fd(c_int);

    impl Drop for Fd {
        fn drop(&mut self) {
            // SAFETY: a descriptor this reader opened and owns.
            unsafe {
                libc::close(self.0);
            }
        }
    }

    /// The real [`DirReader`]: opens the folder (read-only, never a
    /// symlink) and lists it with `getattrlistbulk(2)`, the same
    /// attributes the disk scanner reads. Nothing else is opened, read or
    /// written.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct BulkReader;

    impl DirReader for BulkReader {
        fn prepare_thread(&self) {
            super::set_background_class();
        }

        fn list(&self, dir: &Path) -> io::Result<Listing> {
            let c = CString::new(dir.as_os_str().as_bytes()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte")
            })?;
            let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
            let fd = loop {
                // SAFETY: `c` is NUL-terminated and outlives the call.
                let fd = unsafe { libc::open(c.as_ptr(), flags) };
                if fd >= 0 {
                    break Fd(fd);
                }
                let err = io::Error::last_os_error();
                if err.raw_os_error() != Some(libc::EINTR) {
                    return Err(err);
                }
            };
            // SAFETY: `stat` is plain old data; all-zero is a valid value.
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            // SAFETY: `fd.0` is open and `st` is valid for writes.
            if unsafe { libc::fstat(fd.0, &raw mut st) } != 0 {
                return Err(io::Error::last_os_error());
            }
            #[allow(clippy::cast_sign_loss)]
            let dev = st.st_dev as u32;
            let entries = BUF.with(|buf| list_fd(&fd, &mut buf.borrow_mut()))?;
            Ok(Listing { dev, entries })
        }
    }

    /// Every entry of the open folder `fd`; an error if any call fails.
    fn list_fd(fd: &Fd, buf: &mut Vec<u8>) -> io::Result<Vec<ListedEntry>> {
        buf.resize(BUF_SIZE, 0);
        let mut attrs = AttrList {
            bitmapcount: ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: WALKER_COMMON_ATTRS,
            volattr: 0,
            dirattr: REQUESTED_DIR_ATTRS,
            fileattr: REQUESTED_FILE_ATTRS,
            forkattr: 0,
        };
        let mut out = Vec::new();
        loop {
            // SAFETY: `attrs` and `buf` are valid for the call, and the
            // length passed is the buffer's.
            let n = unsafe {
                getattrlistbulk(
                    fd.0,
                    (&raw mut attrs).cast(),
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                    REQUESTED_OPTIONS,
                )
            };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(err);
            }
            if n == 0 {
                return Ok(out);
            }
            #[allow(clippy::cast_sign_loss)]
            for raw in Entries::with_crtime(buf, n as usize) {
                // A record that can't be decoded fails the folder: a
                // listing without it would read as the entry removed. An
                // entry with its own error is kept, as the disk scanner
                // keeps it.
                let raw = raw.map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                let kind = match raw.kind {
                    crate::attrbuf::EntryKind::Dir => EntryKind::Dir,
                    crate::attrbuf::EntryKind::Symlink => EntryKind::Symlink,
                    crate::attrbuf::EntryKind::File | crate::attrbuf::EntryKind::Other => {
                        EntryKind::File
                    }
                };
                out.push(ListedEntry {
                    name: OsStr::from_bytes(raw.name).to_os_string(),
                    kind,
                    size: raw.size.unwrap_or(0),
                    modified: raw.mtime_sec,
                    created: raw.crtime_sec,
                    file_id: raw.file_id,
                    flags: raw.flags,
                    enter: descend_decision(&raw, false) == Descend::Descend,
                });
            }
        }
    }
}
