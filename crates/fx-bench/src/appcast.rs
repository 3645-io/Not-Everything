//! The update feed (the appcast) Sparkle reads: `fx-appcast`, used by
//! `scripts/release-macos.sh`.
//!
//! Every release candidate and release adds one `<item>` to its channel's
//! feed: the archive's URL, length and EdDSA signature (from Sparkle's
//! `sign_update`), the bundle's version and build number, the minimum
//! macOS and the CHANGELOG entry as notes. [`add_item`] puts the item first
//! (newest first), keeps every older item as it was and never replaces a
//! published version or archive. The script signs the finished feed with
//! `sign_update`, which embeds a signature comment and a warning comment
//! and rewrites the XML's layout; [`add_item`] drops both comments, so the
//! feed it returns is signed again.
//!
//! The feed holds no system profile, no phone-home URL and no script: the
//! notes are embedded HTML made from the CHANGELOG's Markdown subset
//! ([`markdown_to_html`]).

use std::fmt::{self, Write as _};

/// One version's entry in the feed.
#[derive(Clone, Copy, Debug)]
pub struct Item<'a> {
    /// The entry's title, "Not-Everything 0.7.0".
    pub title: &'a str,
    /// The bundle's `CFBundleVersion` (`700`, or `700.1` for a candidate),
    /// which Sparkle compares with the running app's.
    pub version: &'a str,
    /// The bundle's `CFBundleShortVersionString`, shown in the update
    /// window.
    pub short_version: &'a str,
    /// The publication date, RFC 822 ([`rfc822_date`]).
    pub pub_date: &'a str,
    /// Where the zip is served from.
    pub url: &'a str,
    /// The zip's length in bytes.
    pub length: u64,
    /// The zip's EdDSA signature, base64 (`sign_update`'s `-p`).
    pub ed_signature: &'a str,
    /// The oldest macOS that runs the update, "13.0".
    pub minimum_system: &'a str,
    /// The release notes, in the CHANGELOG's Markdown.
    pub notes_markdown: &'a str,
}

/// Why [`add_item`] refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppcastError {
    /// The existing feed is not an appcast.
    NotAFeed,
    /// The feed already lists this version or archive (named).
    AlreadyListed(String),
    /// A field of the item can't be written (named).
    Invalid(String),
}

impl fmt::Display for AppcastError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AppcastError::NotAFeed => f.write_str("the existing feed is not an appcast"),
            AppcastError::AlreadyListed(what) => write!(
                f,
                "the feed already lists {what}; a published version is never replaced"
            ),
            AppcastError::Invalid(what) => write!(f, "invalid item: {what}"),
        }
    }
}

impl std::error::Error for AppcastError {}

const FEED_HEAD: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
<rss version=\"2.0\" xmlns:sparkle=\"http://www.andymatuschak.org/xml-namespaces/sparkle\" \
xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n    <channel>\n";

/// The feed with `item` added first. `feed` is the channel's current feed
/// (signed or not), or `None` to start one titled `feed_title`.
///
/// # Errors
///
/// [`AppcastError::NotAFeed`] for a `feed` that isn't an appcast;
/// [`AppcastError::AlreadyListed`] when it already has the item's
/// `sparkle:version` or archive URL; [`AppcastError::Invalid`] for an
/// item with an empty field, a control character or a zero length.
pub fn add_item(
    feed: Option<&str>,
    feed_title: &str,
    item: &Item<'_>,
) -> Result<String, AppcastError> {
    check_item(item)?;
    let rendered = render_item(item);
    let Some(feed) = feed else {
        let mut out = String::from(FEED_HEAD);
        let _ = writeln!(out, "        <title>{}</title>", text(feed_title));
        out.push_str("        <language>en</language>\n");
        out.push_str(&rendered);
        out.push_str("    </channel>\n</rss>\n");
        return Ok(out);
    };

    let mut feed = strip_signature_comments(feed);
    if !(feed.contains("<rss") && feed.contains("<channel>") && feed.contains("</channel>")) {
        return Err(AppcastError::NotAFeed);
    }
    if feed.contains(&format!(
        "<sparkle:version>{}</sparkle:version>",
        text(item.version)
    )) {
        return Err(AppcastError::AlreadyListed(format!(
            "version {}",
            item.version
        )));
    }
    if feed.contains(&format!("url=\"{}\"", attr(item.url))) {
        return Err(AppcastError::AlreadyListed(format!(
            "the archive {}",
            item.url
        )));
    }
    // Before the first item's line, or before the channel's end.
    let at = match feed.find("<item>") {
        Some(i) => feed[..i].rfind('\n').map_or(0, |n| n + 1),
        None => {
            let end = feed.find("</channel>").ok_or(AppcastError::NotAFeed)?;
            feed[..end].rfind('\n').map_or(0, |n| n + 1)
        }
    };
    feed.insert_str(at, &rendered);
    if !feed.ends_with('\n') {
        feed.push('\n');
    }
    Ok(feed)
}

/// `feed` without the two comments `sign_update` adds, the warning after
/// the XML declaration and the signature after the root element, and the
/// line break after each.
fn strip_signature_comments(feed: &str) -> String {
    let mut out = feed.to_owned();
    for marker in ["<!-- sparkle-sign-warning:", "<!-- sparkle-signatures:"] {
        while let Some(start) = out.find(marker) {
            let Some(len) = out[start..].find("-->") else {
                break;
            };
            let mut end = start + len + 3;
            if out[end..].starts_with('\n') {
                end += 1;
            }
            out.replace_range(start..end, "");
        }
    }
    // The signed form follows `</rss>` with no line break.
    if out.ends_with("</rss>") {
        out.push('\n');
    }
    out
}

fn check_item(item: &Item<'_>) -> Result<(), AppcastError> {
    for (name, value) in [
        ("title", item.title),
        ("version", item.version),
        ("short version", item.short_version),
        ("date", item.pub_date),
        ("url", item.url),
        ("signature", item.ed_signature),
        ("minimum system version", item.minimum_system),
    ] {
        if value.trim().is_empty() || value.chars().any(char::is_control) {
            return Err(AppcastError::Invalid(format!(
                "{name} is empty or has a control character"
            )));
        }
    }
    // Only a feed served on this Mac (the update round-trip test) may use
    // plain HTTP; anything published is HTTPS.
    let loopback = ["http://127.0.0.1:", "http://localhost:"]
        .iter()
        .any(|p| item.url.starts_with(p));
    if !(item.url.starts_with("https://") || loopback) {
        return Err(AppcastError::Invalid(
            "url must be https (or, for a local test, http://127.0.0.1)".to_string(),
        ));
    }
    if item.length == 0 {
        return Err(AppcastError::Invalid(
            "the archive's length is 0".to_string(),
        ));
    }
    Ok(())
}

fn render_item(item: &Item<'_>) -> String {
    let mut s = String::new();
    s.push_str("        <item>\n");
    let _ = writeln!(s, "            <title>{}</title>", text(item.title));
    let _ = writeln!(s, "            <pubDate>{}</pubDate>", text(item.pub_date));
    let _ = writeln!(
        s,
        "            <sparkle:version>{}</sparkle:version>",
        text(item.version)
    );
    let _ = writeln!(
        s,
        "            <sparkle:shortVersionString>{}</sparkle:shortVersionString>",
        text(item.short_version)
    );
    let _ = writeln!(
        s,
        "            <sparkle:minimumSystemVersion>{}</sparkle:minimumSystemVersion>",
        text(item.minimum_system)
    );
    // The app is Apple silicon only; an Intel Mac is not offered it.
    s.push_str("            <sparkle:hardwareRequirements>arm64</sparkle:hardwareRequirements>\n");
    let notes = markdown_to_html(item.notes_markdown);
    if !notes.is_empty() {
        // `markdown_to_html` escapes `>`, so the notes never hold the CDATA
        // terminator.
        let _ = writeln!(
            s,
            "            <description><![CDATA[{notes}]]></description>"
        );
    }
    let _ = writeln!(
        s,
        "            <enclosure url=\"{}\" length=\"{}\" type=\"application/octet-stream\" \
         sparkle:edSignature=\"{}\"/>",
        attr(item.url),
        item.length,
        attr(item.ed_signature)
    );
    s.push_str("        </item>\n");
    s
}

/// `s` as XML text.
fn text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// `s` as an XML attribute value in double quotes.
fn attr(s: &str) -> String {
    text(s).replace('"', "&quot;")
}

/// The CHANGELOG's Markdown subset as HTML: `#` headings, `-` or `*`
/// bullets, paragraphs, `**bold**`, `` `code` `` and `[text](https://…)`
/// links. Everything is escaped first, so no markup but this reaches the
/// notes. Empty text gives an empty string.
pub fn markdown_to_html(md: &str) -> String {
    #[derive(PartialEq)]
    enum Block {
        None,
        Paragraph,
        List,
    }
    let mut out = String::new();
    let mut block = Block::None;
    let mut paragraph: Vec<&str> = Vec::new();
    let close = |out: &mut String, block: &mut Block, paragraph: &mut Vec<&str>| {
        match block {
            Block::Paragraph => {
                let _ = writeln!(out, "<p>{}</p>", inline(&paragraph.join(" ")));
                paragraph.clear();
            }
            Block::List => out.push_str("</ul>\n"),
            Block::None => {}
        }
        *block = Block::None;
    };
    for line in md.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            close(&mut out, &mut block, &mut paragraph);
            continue;
        }
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && trimmed[hashes..].starts_with(' ') {
            close(&mut out, &mut block, &mut paragraph);
            let _ = writeln!(
                out,
                "<h{hashes}>{}</h{hashes}>",
                inline(trimmed[hashes..].trim())
            );
            continue;
        }
        if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            if block != Block::List {
                close(&mut out, &mut block, &mut paragraph);
                out.push_str("<ul>\n");
                block = Block::List;
            }
            let _ = writeln!(out, "<li>{}</li>", inline(item.trim()));
            continue;
        }
        if block == Block::List && line.starts_with(' ') {
            // A wrapped bullet continues the last item.
            if let Some(end) = out.rfind("</li>\n") {
                let more = inline(trimmed);
                out.replace_range(end..end, &format!(" {more}"));
                continue;
            }
        }
        if block != Block::Paragraph {
            close(&mut out, &mut block, &mut paragraph);
            block = Block::Paragraph;
        }
        paragraph.push(trimmed);
    }
    close(&mut out, &mut block, &mut paragraph);
    out
}

/// A line's inline Markdown as escaped HTML. An odd number of backticks
/// means none of them opens a code span.
fn inline(s: &str) -> String {
    if s.matches('`').count() % 2 == 1 {
        return emphasis_and_links(&text(s));
    }
    let mut out = String::new();
    for (i, part) in s.split('`').enumerate() {
        if i % 2 == 1 {
            let _ = write!(out, "<code>{}</code>", text(part));
        } else {
            out.push_str(&emphasis_and_links(&text(part)));
        }
    }
    out
}

/// `**bold**` and `[text](https://url)` in already escaped text.
fn emphasis_and_links(escaped: &str) -> String {
    let mut bold = String::new();
    for (i, part) in escaped.split("**").enumerate() {
        if i > 0 {
            bold.push_str(if i % 2 == 1 { "<strong>" } else { "</strong>" });
        }
        bold.push_str(part);
    }
    // An unmatched `**` stays text.
    if escaped.matches("**").count() % 2 == 1 {
        bold = escaped.to_owned();
    }
    let mut out = String::new();
    let mut rest = bold.as_str();
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let link = after.find("](").and_then(|mid| {
            let url_start = mid + 2;
            let url_len = after[url_start..].find(')')?;
            let label = &after[..mid];
            let url = &after[url_start..url_start + url_len];
            (url.starts_with("https://") || url.starts_with("http://")).then_some((
                label,
                url,
                url_start + url_len + 1,
            ))
        });
        match link {
            Some((label, url, used)) if !url.contains('"') && !label.contains('[') => {
                out.push_str(&rest[..open]);
                let _ = write!(out, "<a href=\"{url}\">{label}</a>");
                rest = &after[used..];
            }
            _ => {
                out.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `unix_seconds` as an RFC 822 date in UTC, the form of `<pubDate>`:
/// `Wed, 02 Dec 2026 12:00:00 +0000`.
pub fn rfc822_date(unix_seconds: i64) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = unix_seconds.div_euclid(86_400);
    let secs = unix_seconds.rem_euclid(86_400);
    // 1970-01-01 was a Thursday.
    let weekday = (days + 4).rem_euclid(7) as usize;
    // Civil date from days since the epoch (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!(
        "{}, {day:02} {} {year} {:02}:{:02}:{:02} +0000",
        DAYS[weekday],
        MONTHS[(month - 1) as usize],
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}
