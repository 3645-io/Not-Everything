//! `fx-appcast`: adds one version's entry to a channel's update feed, for
//! `scripts/release-macos.sh` (see `fx_bench::appcast`).
//!
//! ```text
//! fx-appcast --feed-title TITLE [--feed OLD_FEED.xml] --title TEXT --version BUILD
//!            --short-version LABEL --url URL --length BYTES --signature BASE64
//!            --notes NOTES.md [--min-os 13.0] [--date UNIX_SECONDS] --out NEW_FEED.xml
//! ```
//!
//! Without `--feed` it starts a new feed. `--out` must not exist; the
//! tool never overwrites a file. `--date` defaults to now. It exits 0 on
//! success, 2 for bad arguments and 1 when the feed or the item is refused
//! (an existing feed already lists the version or archive, a feed that is
//! not an appcast).

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use fx_bench::appcast::{Item, add_item, rfc822_date};

const USAGE: &str = "usage: fx-appcast --feed-title TITLE [--feed OLD_FEED.xml] --title TEXT \
--version BUILD --short-version LABEL --url URL --length BYTES --signature BASE64 \
--notes NOTES.md [--min-os 13.0] [--date UNIX_SECONDS] --out NEW_FEED.xml";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, message)) => {
            eprintln!("fx-appcast: {message}");
            if code == 2 {
                eprintln!("{USAGE}");
            }
            ExitCode::from(code)
        }
    }
}

fn run() -> Result<(), (u8, String)> {
    let usage = |m: String| (2u8, m);
    let mut args = std::env::args().skip(1);
    let (mut feed_title, mut feed, mut title, mut version, mut short) =
        (None, None, None, None, None);
    let (mut url, mut length, mut signature, mut notes, mut out) = (None, None, None, None, None);
    let mut min_os = "13.0".to_string();
    let mut date: Option<i64> = None;
    while let Some(flag) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| usage(format!("{flag} needs a value")))
        };
        match flag.as_str() {
            "--feed-title" => feed_title = Some(value()?),
            "--feed" => feed = Some(PathBuf::from(value()?)),
            "--title" => title = Some(value()?),
            "--version" => version = Some(value()?),
            "--short-version" => short = Some(value()?),
            "--url" => url = Some(value()?),
            "--length" => {
                length = Some(
                    value()?
                        .parse::<u64>()
                        .map_err(|_| usage("--length needs a whole number of bytes".into()))?,
                );
            }
            "--signature" => signature = Some(value()?),
            "--notes" => notes = Some(PathBuf::from(value()?)),
            "--min-os" => min_os = value()?,
            "--date" => {
                date = Some(
                    value()?
                        .parse::<i64>()
                        .map_err(|_| usage("--date needs unix seconds".into()))?,
                );
            }
            "--out" => out = Some(PathBuf::from(value()?)),
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            other => return Err(usage(format!("unknown argument {other:?}"))),
        }
    }
    let need =
        |name: &str, v: Option<String>| v.ok_or_else(|| usage(format!("{name} is required")));
    let feed_title = need("--feed-title", feed_title)?;
    let title = need("--title", title)?;
    let version = need("--version", version)?;
    let short = need("--short-version", short)?;
    let url = need("--url", url)?;
    let signature = need("--signature", signature)?;
    let length = length.ok_or_else(|| usage("--length is required".into()))?;
    let notes = notes.ok_or_else(|| usage("--notes is required".into()))?;
    let out = out.ok_or_else(|| usage("--out is required".into()))?;

    let old = match &feed {
        Some(path) => Some(
            fs::read_to_string(path)
                .map_err(|e| (1, format!("cannot read {}: {e}", path.display())))?,
        ),
        None => None,
    };
    let notes_markdown = fs::read_to_string(&notes)
        .map_err(|e| (1, format!("cannot read {}: {e}", notes.display())))?;
    let seconds = date.unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
    });
    let pub_date = rfc822_date(seconds);
    let xml = add_item(
        old.as_deref(),
        &feed_title,
        &Item {
            title: &title,
            version: &version,
            short_version: &short,
            pub_date: &pub_date,
            url: &url,
            length,
            ed_signature: &signature,
            minimum_system: &min_os,
            notes_markdown: &notes_markdown,
        },
    )
    .map_err(|e| (1, e.to_string()))?;
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&out)
        .and_then(|mut f| std::io::Write::write_all(&mut f, xml.as_bytes()));
    written.map_err(|e| (1, format!("cannot write {}: {e}", out.display())))
}
