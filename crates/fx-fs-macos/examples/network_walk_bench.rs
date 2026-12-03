//! `network_walk_bench`: walks a folder on a network share with the network
//! walker (`fx_fs_macos::network`) and measures the walk (macOS only; runs
//! 6.1 and 6.2).
//!
//! It prints `key=value` lines, numbers only, never a name or a path:
//!
//! - `protocol`: the share's file system (`smbfs`, `nfs`, `afpfs`,
//!   `webdav`), or `local` for a folder on a local disk;
//! - `share_identity`: `parsed` when the mount's source names a share
//!   (`volumes::ShareIdentity`), `none` otherwise; `share_round_trip`:
//!   whether the folder found from the path (`NetworkFolder::locate`) leads
//!   back to the same path (`NetworkFolder::path_in`);
//! - `guard`: `refused` when the writer's path stat (`MacPathStat`) refuses
//!   the folder and a path inside it without a system call, `allowed`
//!   otherwise;
//! - `end`: how the walk ended (`finished`, `not_answering`, `gone`);
//! - `entries`, `dirs_listed`, `unread`: what it listed;
//! - `seconds`, `cpu_user_ms`, `cpu_system_ms`: wall-clock time, and this
//!   process's CPU time over the walk (the walk's two threads and nothing
//!   else running in it);
//! - `rx_bytes`, `tx_bytes`: bytes the network interface named with
//!   `--interface` received and sent during the walk (everything on the
//!   Mac that used it, not only the walk: run it on a quiet Mac);
//! - the same per 100,000 entries: `seconds_per_100k`, `cpu_ms_per_100k`,
//!   `rx_bytes_per_100k`.
//!
//! The walk reads folder listings only and writes nothing; one reader
//! thread at the background class, a watchdog of `--timeout` seconds on
//! every read, entries keyed on a volume of their own and dropped after
//! counting.

use std::process::ExitCode;

#[cfg(not(target_os = "macos"))]
fn main() -> ExitCode {
    eprintln!("network_walk_bench requires macOS");
    ExitCode::from(2)
}

#[cfg(target_os = "macos")]
fn main() -> ExitCode {
    bench::main()
}

#[cfg(target_os = "macos")]
mod bench {
    use std::ffi::CStr;
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    use fx_fs::PathStat;
    use fx_fs_macos::network::{BulkReader, WalkEnd, WalkOptions, WalkRoot, walk};
    use fx_fs_macos::path_stat::{MacPathStat, is_network_path_error};
    use fx_fs_macos::volumes::{NetworkFolder, list_mounts};
    use fx_model::{FileKey, VolumeId};

    const USAGE: &str = "\
usage:
  network_walk_bench --path DIR [--interface IF] [--timeout SECS] [--runs N]

  --path DIR      the folder to walk, on a mounted share (or a local folder,
                  to compare)
  --interface IF  the network interface whose bytes are counted (en0 by
                  default; lo0 for a share served on this Mac)
  --timeout SECS  the walker's limit on one folder read (30 by default)
  --runs N        walks in a row (1 by default); the first may fill the
                  share's caches

Prints key=value lines, numbers only.";

    struct Args {
        path: PathBuf,
        interface: String,
        timeout: Duration,
        runs: u32,
    }

    fn parse(args: &[String]) -> Result<Option<Args>, String> {
        let mut path = None;
        let mut interface = "en0".to_string();
        let mut timeout = Duration::from_secs(30);
        let mut runs = 1;
        let mut it = args.iter();
        while let Some(arg) = it.next() {
            let mut value = || it.next().ok_or(format!("{arg} needs a value"));
            match arg.as_str() {
                "--path" => path = Some(PathBuf::from(value()?)),
                "--interface" => interface = value()?.clone(),
                "--timeout" => {
                    let secs: f64 = value()?.parse().map_err(|e| format!("--timeout: {e}"))?;
                    timeout = Duration::from_secs_f64(secs);
                }
                "--runs" => runs = value()?.parse().map_err(|e| format!("--runs: {e}"))?,
                "-h" | "--help" => return Ok(None),
                other => return Err(format!("unknown argument {other}")),
            }
        }
        let path = path.ok_or("--path is required")?;
        Ok(Some(Args {
            path,
            interface,
            timeout,
            runs,
        }))
    }

    pub fn main() -> ExitCode {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let args = match parse(&args) {
            Ok(Some(args)) => args,
            Ok(None) => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            Err(msg) => {
                eprintln!("network_walk_bench: {msg}\n\n{USAGE}");
                return ExitCode::from(2);
            }
        };
        println!("protocol={}", protocol(&args.path));
        checks(&args.path);
        for run in 1..=args.runs {
            println!("run={run}");
            measure(&args);
        }
        ExitCode::SUCCESS
    }

    /// The file system of the mount `path` is on, when it is a network
    /// one; `local` otherwise.
    fn protocol(path: &Path) -> String {
        let mounts = list_mounts().unwrap_or_default();
        mounts
            .iter()
            .filter(|m| path.starts_with(&m.mount_point))
            .max_by_key(|m| m.mount_point.components().count())
            .filter(|m| m.flags.network)
            .map_or_else(|| "local".to_string(), |m| m.fs_type.clone())
    }

    /// The share identity and the path-stat guard on the real mount. Pure
    /// for the identity; the guard refuses before any system call, and a
    /// guard that let a path through would only stat it.
    fn checks(path: &Path) {
        let mounts = list_mounts().unwrap_or_default();
        let folder = NetworkFolder::locate(path, &mounts);
        let identity = if folder.is_some() { "parsed" } else { "none" };
        println!("share_identity={identity}");
        let round_trip = folder
            .as_ref()
            .and_then(|f| f.path_in(&mounts))
            .is_some_and(|p| p == path);
        println!("share_round_trip={round_trip}");
        let stat = MacPathStat::new();
        let refused = [path.to_path_buf(), path.join("not-there")]
            .iter()
            .all(|p| stat.stat(p).is_err_and(|e| is_network_path_error(&e)));
        println!("guard={}", if refused { "refused" } else { "allowed" });
    }

    fn measure(args: &Args) {
        let root = WalkRoot {
            path: args.path.clone(),
            key: FileKey::new(VolumeId(0xFE00_0000), 1),
            volume: Some(VolumeId(0xFE00_0000)),
        };
        let opts = WalkOptions {
            read_timeout: args.timeout,
            ..WalkOptions::default()
        };
        let net_before = interface_bytes(&args.interface);
        let cpu_before = cpu_ms();
        let mut chunks = 0u64;
        let report = walk(
            Arc::new(BulkReader),
            &root,
            &opts,
            &AtomicBool::new(false),
            &mut |chunk| {
                chunks += 1;
                drop(chunk);
            },
        );
        let cpu_after = cpu_ms();
        let net_after = interface_bytes(&args.interface);
        let end = match report.end {
            WalkEnd::Finished => "finished",
            WalkEnd::NotAnswering { .. } => "not_answering",
            WalkEnd::Gone(_) => "gone",
            WalkEnd::Stopped => "stopped",
        };
        let secs = report.elapsed.as_secs_f64();
        let user = cpu_after.0 - cpu_before.0;
        let system = cpu_after.1 - cpu_before.1;
        println!("end={end}");
        println!("entries={}", report.entries);
        println!("dirs_listed={}", report.dirs_listed);
        println!("unread={}", report.unread);
        println!("chunks={chunks}");
        println!("seconds={secs:.3}");
        println!("cpu_user_ms={user:.1}");
        println!("cpu_system_ms={system:.1}");
        let per = |v: f64| {
            if report.entries == 0 {
                0.0
            } else {
                #[allow(clippy::cast_precision_loss)]
                let entries = report.entries as f64;
                v * 100_000.0 / entries
            }
        };
        println!("seconds_per_100k={:.3}", per(secs));
        println!("cpu_ms_per_100k={:.1}", per(user + system));
        if let (Some(before), Some(after)) = (net_before, net_after) {
            let rx = after.0.wrapping_sub(before.0);
            let tx = after.1.wrapping_sub(before.1);
            println!("rx_bytes={rx}");
            println!("tx_bytes={tx}");
            #[allow(clippy::cast_precision_loss)]
            let rx_per = per(rx as f64);
            println!("rx_bytes_per_100k={rx_per:.0}");
        } else {
            println!("rx_bytes=unknown");
        }
    }

    /// This process's user and system CPU time, in milliseconds.
    fn cpu_ms() -> (f64, f64) {
        // SAFETY: `rusage` is plain old data; all-zero is a valid value.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: `usage` is valid for writes.
        unsafe {
            libc::getrusage(libc::RUSAGE_SELF, &raw mut usage);
        }
        let ms = |t: libc::timeval| {
            #[allow(clippy::cast_precision_loss)]
            let v = t.tv_sec as f64 * 1000.0 + f64::from(t.tv_usec) / 1000.0;
            v
        };
        (ms(usage.ru_utime), ms(usage.ru_stime))
    }

    /// Bytes received and sent on `interface` so far (32-bit counters,
    /// which wrap: the caller subtracts with wrapping).
    fn interface_bytes(interface: &str) -> Option<(u32, u32)> {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        // SAFETY: `list` is valid for writes; freed below.
        if unsafe { libc::getifaddrs(&raw mut list) } != 0 {
            return None;
        }
        let mut found = None;
        let mut cur = list;
        while !cur.is_null() {
            // SAFETY: `cur` is a node of the list getifaddrs returned.
            let ifa = unsafe { &*cur };
            cur = ifa.ifa_next;
            if ifa.ifa_addr.is_null() || ifa.ifa_data.is_null() || ifa.ifa_name.is_null() {
                continue;
            }
            // SAFETY: a non-null address of the node.
            let family = i32::from(unsafe { (*ifa.ifa_addr).sa_family });
            if family != libc::AF_LINK {
                continue;
            }
            // SAFETY: a NUL-terminated name of the node.
            let name = unsafe { CStr::from_ptr(ifa.ifa_name) };
            if name.to_bytes() != interface.as_bytes() {
                continue;
            }
            // SAFETY: for an AF_LINK node, `ifa_data` points at `if_data`.
            let data = unsafe { &*(ifa.ifa_data as *const libc::if_data) };
            found = Some((data.ifi_ibytes, data.ifi_obytes));
            break;
        }
        // SAFETY: the list getifaddrs returned, freed once.
        unsafe { libc::freeifaddrs(list) };
        found
    }
}
