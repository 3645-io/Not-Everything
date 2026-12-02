//! Tests for `fx_bench::appcast`: the writer of the update feed (the
//! appcast) that `scripts/release-macos.sh` publishes for Sparkle.
//!
//! - `add_item(feed, feed_title, item)` returns the feed with the new
//!   version's `<item>` first (newest first). With no feed it starts one.
//!   An item holds the title, `sparkle:version` (the bundle's build
//!   number, `700.1`), `sparkle:shortVersionString`, the publication date,
//!   `sparkle:minimumSystemVersion`, `sparkle:hardwareRequirements` arm64,
//!   the CHANGELOG entry as HTML release notes and the `<enclosure>` with
//!   the archive's URL, length and EdDSA signature.
//! - A version or an archive URL already in the feed is refused: a
//!   published version is immutable. A signature `add_item` finds in the
//!   feed is dropped, because the feed is signed again after every change.
//! - `markdown_to_html` turns the CHANGELOG subset (headings, bullets,
//!   paragraphs, bold, code, links) into escaped HTML.
//! - `rfc822_date(unix_seconds)` is the `pubDate` form, in UTC.
//! - The `fx-appcast` binary writes the feed from its arguments.

use fx_bench::appcast::{AppcastError, Item, add_item, markdown_to_html, rfc822_date};

fn item<'a>(version: &'a str, short: &'a str) -> Item<'a> {
    Item {
        title: "Not-Everything Preview 0.7.0-RC-1",
        version,
        short_version: short,
        pub_date: "Wed, 02 Dec 2026 12:00:00 +0000",
        url: "https://updates.3645.io/not-everything/preview/0.7.0-RC-1/Not-Everything-Preview-0.7.0-RC-1-macos-arm64.zip",
        length: 4_194_304,
        ed_signature: "c2lnbmF0dXJlLXNpZ25hdHVyZS1zaWduYXR1cmU=",
        minimum_system: "13.0",
        notes_markdown: "### New\n\n- **Updates.** Checks once a day.\n",
    }
}

const TITLE: &str = "Not-Everything Preview";

#[test]
fn a_new_feed_holds_one_item_with_everything_sparkle_reads() {
    let xml = add_item(None, TITLE, &item("700.1", "0.7.0-RC-1")).unwrap();
    assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<rss version=\"2.0\""));
    assert!(xml.contains("xmlns:sparkle=\"http://www.andymatuschak.org/xml-namespaces/sparkle\""));
    assert!(xml.contains("<title>Not-Everything Preview</title>"));
    assert!(xml.contains("<language>en</language>"));
    assert_eq!(xml.matches("<item>").count(), 1);
    assert!(xml.contains("<sparkle:version>700.1</sparkle:version>"));
    assert!(xml.contains("<sparkle:shortVersionString>0.7.0-RC-1</sparkle:shortVersionString>"));
    assert!(xml.contains("<sparkle:minimumSystemVersion>13.0</sparkle:minimumSystemVersion>"));
    assert!(xml.contains("<sparkle:hardwareRequirements>arm64</sparkle:hardwareRequirements>"));
    assert!(xml.contains("<pubDate>Wed, 02 Dec 2026 12:00:00 +0000</pubDate>"));
    assert!(xml.contains("<title>Not-Everything Preview 0.7.0-RC-1</title>"));
    assert!(xml.contains(
        "<enclosure url=\"https://updates.3645.io/not-everything/preview/0.7.0-RC-1/\
         Not-Everything-Preview-0.7.0-RC-1-macos-arm64.zip\" length=\"4194304\" \
         type=\"application/octet-stream\" \
         sparkle:edSignature=\"c2lnbmF0dXJlLXNpZ25hdHVyZS1zaWduYXR1cmU=\"/>"
    ));
    // The notes are embedded HTML.
    assert!(xml.contains("<description><![CDATA["));
    assert!(xml.contains("<h3>New</h3>"));
    assert!(xml.contains("<li><strong>Updates.</strong> Checks once a day.</li>"));
    assert!(xml.ends_with("</rss>\n"));
}

#[test]
fn a_new_item_goes_first_and_the_old_ones_stay() {
    let first = add_item(None, TITLE, &item("700.1", "0.7.0-RC-1")).unwrap();
    let second_item = Item {
        url: "https://updates.3645.io/not-everything/preview/0.7.0-RC-2/a.zip",
        title: "Not-Everything Preview 0.7.0-RC-2",
        ..item("700.2", "0.7.0-RC-2")
    };
    let both = add_item(Some(&first), TITLE, &second_item).unwrap();
    assert_eq!(both.matches("<item>").count(), 2);
    assert_eq!(both.matches("</item>").count(), 2);
    let v1 = both.find("<sparkle:version>700.1<").unwrap();
    let v2 = both.find("<sparkle:version>700.2<").unwrap();
    assert!(v2 < v1, "the newest version comes first");
    // One channel header, one language line.
    assert_eq!(both.matches("<channel>").count(), 1);
    assert_eq!(both.matches("<language>").count(), 1);
    // The older item is byte for byte as it was.
    let start = first.find("<item>").unwrap();
    let end = first.find("</item>").unwrap() + "</item>".len();
    assert!(both.contains(&first[start..end]));
}

#[test]
fn a_published_version_or_archive_is_never_replaced() {
    let feed = add_item(None, TITLE, &item("700.1", "0.7.0-RC-1")).unwrap();
    assert!(matches!(
        add_item(Some(&feed), TITLE, &item("700.1", "0.7.0-RC-1")),
        Err(AppcastError::AlreadyListed(_))
    ));
    let same_url = Item {
        url: item("1", "x").url,
        ..item("700.2", "0.7.0-RC-2")
    };
    assert!(matches!(
        add_item(Some(&feed), TITLE, &same_url),
        Err(AppcastError::AlreadyListed(_))
    ));
}

#[test]
fn a_feed_that_is_not_an_appcast_is_refused() {
    for bad in [
        "",
        "hello",
        "<rss></rss>",
        "<html><channel></channel></html>",
    ] {
        assert!(
            matches!(
                add_item(Some(bad), TITLE, &item("700.1", "x")),
                Err(AppcastError::NotAFeed)
            ),
            "{bad:?}"
        );
    }
}

#[test]
fn only_https_is_published_and_only_loopback_may_use_http() {
    for bad in [
        "http://updates.3645.io/a.zip",
        "http://example.test/a.zip",
        "http://127.0.0.1.example.test/a.zip",
        "ftp://updates.3645.io/a.zip",
        "file:///tmp/a.zip",
    ] {
        let it = Item {
            url: bad,
            ..item("700.1", "x")
        };
        assert!(
            matches!(add_item(None, TITLE, &it), Err(AppcastError::Invalid(_))),
            "{bad}"
        );
    }
    for ok in ["http://127.0.0.1:8123/a.zip", "http://localhost:8123/a.zip"] {
        let it = Item {
            url: ok,
            ..item("700.1", "x")
        };
        assert!(add_item(None, TITLE, &it).is_ok(), "{ok}");
    }
}

#[test]
fn an_item_needs_every_field_and_a_length() {
    let blank = Item {
        ed_signature: " ",
        ..item("700.1", "x")
    };
    assert!(matches!(
        add_item(None, TITLE, &blank),
        Err(AppcastError::Invalid(_))
    ));
    let empty = Item {
        length: 0,
        ..item("700.1", "x")
    };
    assert!(matches!(
        add_item(None, TITLE, &empty),
        Err(AppcastError::Invalid(_))
    ));
}

#[test]
fn the_feed_s_old_signature_is_dropped() {
    let feed = add_item(None, TITLE, &item("700.1", "0.7.0-RC-1")).unwrap();
    let signed = format!("{feed}<!-- sparkle-signatures:\nedSignature: AAAA\nlength: 123\n-->\n");
    let next = Item {
        url: "https://updates.3645.io/not-everything/preview/0.7.0-RC-2/a.zip",
        ..item("700.2", "0.7.0-RC-2")
    };
    let out = add_item(Some(&signed), TITLE, &next).unwrap();
    assert!(!out.contains("sparkle-signatures"), "{out}");
    assert!(out.ends_with("</rss>\n"));
}

#[test]
fn xml_special_characters_are_escaped() {
    let nasty = Item {
        title: "A & B <c> \"d\"",
        url: "https://updates.3645.io/a.zip?x=1&y=2",
        notes_markdown: "Fish & <chips> ]]> `a<b` [a link](https://example.test/?a=1&b=2)\n",
        ..item("1", "1")
    };
    let xml = add_item(None, "T & U", &nasty).unwrap();
    assert!(xml.contains("<title>T &amp; U</title>"));
    assert!(xml.contains("<title>A &amp; B &lt;c&gt; \"d\"</title>"));
    assert!(xml.contains("url=\"https://updates.3645.io/a.zip?x=1&amp;y=2\""));
    assert!(xml.contains("Fish &amp; &lt;chips&gt; ]]&gt;"));
    assert!(xml.contains("<code>a&lt;b</code>"));
    assert!(xml.contains("<a href=\"https://example.test/?a=1&amp;b=2\">a link</a>"));
    // No CDATA terminator inside the notes.
    let notes = &xml[xml.find("<![CDATA[").unwrap()..];
    let notes = &notes[..notes.find("]]></description>").unwrap()];
    assert!(!notes[9..].contains("]]>"), "{notes}");
}

#[test]
fn the_feed_is_well_formed_xml() {
    let first = add_item(None, TITLE, &item("700.1", "0.7.0-RC-1")).unwrap();
    let second = add_item(
        Some(&first),
        TITLE,
        &Item {
            url: "https://updates.3645.io/not-everything/preview/0.7.0-RC-2/a.zip",
            ..item("700.2", "0.7.0-RC-2")
        },
    )
    .unwrap();
    // xmllint ships with macOS; elsewhere the check is skipped.
    let Ok(mut child) = std::process::Command::new("xmllint")
        .arg("--noout")
        .arg("-")
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    else {
        return;
    };
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), second.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn markdown_of_the_changelog_becomes_html() {
    let md = "Intro line one\nline two.\n\n### Fixed\n\n- **One.** Text with `code`.\n- Two.\n\n### Install\n\nOpen the disk image.\n";
    assert_eq!(
        markdown_to_html(md),
        "<p>Intro line one line two.</p>\n<h3>Fixed</h3>\n<ul>\n<li><strong>One.</strong> Text with <code>code</code>.</li>\n<li>Two.</li>\n</ul>\n<h3>Install</h3>\n<p>Open the disk image.</p>\n"
    );
    assert_eq!(markdown_to_html(""), "");
    assert_eq!(markdown_to_html("\n\n"), "");
}

#[test]
fn dates_are_rfc_822_in_utc() {
    assert_eq!(rfc822_date(0), "Thu, 01 Jan 1970 00:00:00 +0000");
    assert_eq!(
        rfc822_date(1_764_676_800),
        "Tue, 02 Dec 2025 12:00:00 +0000"
    );
    assert_eq!(
        rfc822_date(1_796_212_800),
        "Wed, 02 Dec 2026 12:00:00 +0000"
    );
    // A leap day.
    assert_eq!(
        rfc822_date(1_709_164_800),
        "Thu, 29 Feb 2024 00:00:00 +0000"
    );
}

// ---------------------------------------------------------------------------
// The fx-appcast binary.
// ---------------------------------------------------------------------------

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("fx-appcast-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_tool(
    dir: &std::path::Path,
    version: &str,
    out: &str,
    feed: Option<&str>,
) -> std::process::Output {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_fx-appcast"));
    cmd.args(["--feed-title", "Not-Everything Preview"])
        .args(["--title", &format!("Version {version}")])
        .args(["--version", version])
        .args(["--short-version", "0.7.0-RC"])
        .args([
            "--url",
            &format!("https://updates.3645.io/not-everything/preview/{version}.zip"),
        ])
        .args(["--length", "1234"])
        .args(["--signature", "c2ln"])
        .args(["--notes"])
        .arg(dir.join("notes.md"))
        .args(["--date", "1796212800"])
        .arg("--out")
        .arg(dir.join(out));
    if let Some(feed) = feed {
        cmd.arg("--feed").arg(dir.join(feed));
    }
    cmd.output().unwrap()
}

#[test]
fn the_tool_starts_a_feed_adds_to_it_and_never_overwrites() {
    let dir = scratch("tool");
    std::fs::write(dir.join("notes.md"), "- One.\n").unwrap();
    let first = run_tool(&dir, "700.1", "a.xml", None);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let second = run_tool(&dir, "700.2", "b.xml", Some("a.xml"));
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let b = std::fs::read_to_string(dir.join("b.xml")).unwrap();
    assert_eq!(b.matches("<item>").count(), 2);
    assert!(b.contains("<pubDate>Wed, 02 Dec 2026 12:00:00 +0000</pubDate>"));
    // The same version again, and an existing output, are refused with 1.
    let again = run_tool(&dir, "700.2", "c.xml", Some("b.xml"));
    assert_eq!(again.status.code(), Some(1));
    assert!(!dir.join("c.xml").exists());
    let exists = run_tool(&dir, "700.3", "a.xml", Some("b.xml"));
    assert_eq!(exists.status.code(), Some(1));
    // A missing argument is a usage error, 2.
    let usage = std::process::Command::new(env!("CARGO_BIN_EXE_fx-appcast"))
        .output()
        .unwrap();
    assert_eq!(usage.status.code(), Some(2));
    let _ = std::fs::remove_dir_all(&dir);
}
