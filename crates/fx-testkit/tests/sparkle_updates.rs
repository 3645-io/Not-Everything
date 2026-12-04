//! Tests of the update-feed scripts: `scripts/fetch-sparkle.sh`,
//! `scripts/publish-update.sh` and the parts of `scripts/release-macos.sh`
//! that call them. Nothing here uses the network, Apple or a bucket: the
//! behaviour tests put fake `curl`, `aws`, `sign_update` and `fx-appcast`
//! tools first on `PATH`, and a folder stands in for the host.
//!
//! - `fetch-sparkle.sh` pins Sparkle's version, URL and SHA-256, refuses a
//!   copy with another checksum (nothing is unpacked and no tarball gets its
//!   name), and never deletes or moves anything.
//! - `publish-update.sh` without `--publish` signs, writes the feed and
//!   prints what it would upload (zip first, immutable; feed last,
//!   no-cache) and runs no upload tool; with `--publish` it asks the bucket,
//!   never the public host, whether the zip is there (a CDN keeps a 404 it
//!   served, which 0.7.0-RC-1's publish ran into), uploads the zip, checks
//!   the host serves it, uploads the feed and checks that too. It refuses a
//!   zip the bucket holds with other bytes, and goes on to the feed when the
//!   bucket already holds the same bytes, so a publish that stopped after
//!   the zip can finish. A beta has no feed.
//! - the feeds it names are the ones `updates.rs` names, a Preview build
//!   never the release feed.
//! - `release-macos.sh` checks the update key before building, gives the
//!   app Sparkle only for a release or an RC, and publishes the feed after
//!   the GitHub release.
//! - `scripts/sparkle-public-key.txt` holds the instructions and, until the
//!   owner sets it, no key.
//!
//! Only `std` is used.

mod common;

use common::shell::{code_lines, first_line_with, shell_function};
use common::{read, repo_root};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const PINNED_URL: &str =
    "https://github.com/sparkle-project/Sparkle/releases/download/2.10.1/Sparkle-2.10.1.tar.xz";
const PINNED_SHA: &str = "1a856d2a9edb8e628de88121d7be04cf0e2167f8641650b78fca00b14244cf27";

fn script(name: &str) -> PathBuf {
    repo_root().join("scripts").join(name)
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fx-sparkle-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

// ---------------------------------------------------------------------------
// The scripts' text.
// ---------------------------------------------------------------------------

#[test]
fn the_scripts_never_delete_rename_or_move() {
    for name in ["fetch-sparkle.sh", "publish-update.sh"] {
        let text = read(&script(name));
        assert!(text.starts_with("#!/bin/sh\n"), "{name}");
        let code = code_lines(&text);
        assert!(code.iter().any(|l| l.trim() == "set -eu"), "{name}");
        for line in &code {
            for word in line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-') {
                assert!(
                    !matches!(word, "rm" | "rmdir" | "unlink" | "mv" | "-delete"),
                    "{name} must never delete or move: {line}"
                );
            }
        }
    }
}

#[test]
fn fetch_sparkle_pins_the_version_url_and_checksum() {
    let text = read(&script("fetch-sparkle.sh"));
    assert!(text.contains("VERSION=2.10.1\n"));
    assert!(text.contains(&format!("URL={PINNED_URL}\n")));
    assert!(text.contains(&format!("SHA256={PINNED_SHA}\n")));
    // Only the pinned HTTPS address is fetched.
    assert!(text.contains("--proto '=https'"));
}

#[test]
fn the_feeds_in_the_scripts_are_the_apps() {
    let updates = read(&repo_root().join("crates/fx-ui-macos/src/updates.rs"));
    let release = "https://updates.3645.io/not-everything/appcast.xml";
    let preview = "https://updates.3645.io/not-everything/preview/appcast.xml";
    assert!(updates.contains(&format!("RELEASE_FEED_URL: &str = \"{release}\"")));
    assert!(updates.contains(&format!("PREVIEW_FEED_URL: &str = \"{preview}\"")));
    let rel = read(&script("release-macos.sh"));
    assert!(rel.contains(&format!("RELEASE_FEED={release}\n")));
    assert!(rel.contains(&format!("PREVIEW_FEED={preview}\n")));
    let publish = read(&script("publish-update.sh"));
    assert!(publish.contains("PUBLIC_BASE=https://updates.3645.io\n"));
    assert!(publish.contains("RELEASE_ROOT=not-everything\n"));
    assert!(publish.contains("PREVIEW_ROOT=not-everything/preview\n"));
}

#[test]
fn the_upload_is_one_marked_function() {
    let text = read(&script("publish-update.sh"));
    assert!(text.contains("OWNER SETS UP"));
    let function = shell_function(&text, "upload_object").expect("upload_object");
    assert!(function.contains("aws s3api put-object"));
    let asks = shell_function(&text, "bucket_object").expect("bucket_object");
    assert!(asks.contains("aws s3api head-object"));
    // Nothing else in the script talks to the bucket: both calls sit in the
    // owner's marked section, which ends where the steps begin.
    assert_eq!(text.matches("put-object").count(), 1);
    assert_eq!(text.matches("head-object").count(), 1);
    let start = text.find("OWNER SETS UP").unwrap();
    let end = start + text[start..].find("\nstep ").unwrap();
    for call in ["put-object", "head-object"] {
        let at = text.find(call).unwrap();
        assert!(
            start < at && at < end,
            "{call} is outside the marked section"
        );
    }
    assert_eq!(
        text.matches("aws ").count(),
        text.matches("aws s3api").count() + {
            // Words in comments such as "the AWS command-line tool" are not calls.
            text.lines()
                .filter(|l| l.trim_start().starts_with('#') && l.contains("aws "))
                .count()
        }
    );
}

#[test]
fn the_release_script_wires_the_updates_in_the_right_order() {
    let text = read(&script("release-macos.sh"));
    let code = code_lines(&text);
    let at = |needle: &str| {
        first_line_with(&code, needle).unwrap_or_else(|| panic!("release script lacks {needle}"))
    };
    // The key is checked before anything is built.
    assert!(at("    check_updates") < at("build -p fx-ui-macos"));
    // Sparkle goes in the app for a release or an RC, never a beta.
    let call = shell_function(&text, "check_updates").unwrap();
    assert!(call.contains("[ \"$CHANNEL\" != beta ] || return 0"));
    assert!(
        text.contains("[ \"$CHANNEL\" = beta ] ||\n        set -- --sparkle-framework \"$SPARKLE_DIR\" --sparkle-public-key \"$PUBLIC_KEY\"")
    );
    assert!(at("    check_updater_in_app") > at("--sign-identity \"$IDENTITY\" \"$@\""));
    // The feed is the last thing published: after the GitHub release.
    let call = code
        .iter()
        .rposition(|l| l.trim() == "publish_updates")
        .expect("the script calls publish_updates");
    assert!(call > at("publish_step gh release create \"$TAG\" --verify-tag --latest"));
    assert!(call > at("publish_step gh release create \"$TAG\" --verify-tag --prerelease"));
    let publish = shell_function(&text, "publish_updates").unwrap();
    assert!(publish.contains("[ \"$CHANNEL\" != beta ] || return 0"));
    assert!(publish.contains("--publish"));
    // A Preview app never carries the release feed.
    let check = shell_function(&text, "check_updater_in_app").unwrap();
    assert!(check.contains("a Preview app must never name the release feed"));
    assert!(text.contains("Updates: feed $PREVIEW_FEED, build $BUILD.$NUMBER"));
}

#[test]
fn the_public_key_file_says_how_to_set_it_and_holds_no_key_yet() {
    let text = read(&script("sparkle-public-key.txt"));
    assert!(text.contains("generate_keys"));
    let keys: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .collect();
    // The owner sets it; a key, once there, is 44 base64 characters.
    for key in keys {
        assert_eq!(key.trim().len(), 44, "{key}");
    }
}

// ---------------------------------------------------------------------------
// fetch-sparkle.sh
// ---------------------------------------------------------------------------

#[test]
fn fetch_sparkle_refuses_a_copy_with_another_checksum() {
    let dir = scratch("fetch-bad");
    let dest = dir.join("dest");
    fs::create_dir(&dest).unwrap();
    let bogus = dir.join("Sparkle-2.10.1.tar.xz");
    fs::write(&bogus, b"not sparkle").unwrap();
    let out = Command::new("sh")
        .arg(script("fetch-sparkle.sh"))
        .arg("--from")
        .arg(&bogus)
        .arg(&dest)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let message = text(&out);
    assert!(message.contains("not the pinned"), "{message}");
    assert!(message.contains(PINNED_SHA), "{message}");
    // Nothing was unpacked and the tarball never got its name.
    assert!(!dest.join("2.10.1").exists());
    assert!(!dest.join("download/Sparkle-2.10.1.tar.xz").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fetch_sparkle_refuses_a_tarball_already_in_place_with_another_checksum() {
    let dir = scratch("fetch-planted");
    let dest = dir.join("dest");
    fs::create_dir_all(dest.join("download")).unwrap();
    fs::write(dest.join("download/Sparkle-2.10.1.tar.xz"), b"planted").unwrap();
    let out = Command::new("sh")
        .arg(script("fetch-sparkle.sh"))
        .arg(&dest)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(text(&out).contains("not the pinned"), "{}", text(&out));
    assert!(!dest.join("2.10.1").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn fetch_sparkle_usage_errors_exit_2() {
    for args in [
        &[][..],
        &["--from"][..],
        &["--nope", "x"][..],
        &["a", "b"][..],
    ] {
        let out = Command::new("sh")
            .arg(script("fetch-sparkle.sh"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", text(&out));
    }
}

/// With the real tarball (`NE_SPARKLE_TARBALL`), the pinned checksum
/// matches and Sparkle unpacks. Skipped without it.
#[test]
fn fetch_sparkle_accepts_the_real_tarball() {
    let Some(tarball) = std::env::var_os("NE_SPARKLE_TARBALL") else {
        return;
    };
    let dir = scratch("fetch-good");
    let out = Command::new("sh")
        .arg(script("fetch-sparkle.sh"))
        .arg("--from")
        .arg(&tarball)
        .arg(&dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        dir.join("2.10.1/Sparkle.framework/Versions/B/Sparkle")
            .is_file()
    );
    assert!(dir.join("2.10.1/bin/sign_update").is_file());
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// publish-update.sh, over fake tools.
// ---------------------------------------------------------------------------

/// A sandbox: fake tools first on PATH, a folder as the host, and a log of
/// every tool call.
struct Rig {
    dir: PathBuf,
}

impl Rig {
    fn new(tag: &str) -> Rig {
        let dir = scratch(tag);
        for sub in ["bin", "host", "sparkle/bin", "out"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let rig = Rig { dir };
        // curl: GET from the host folder, headers from <file>.cc.
        rig.tool(
            "bin/curl",
            r#"
out=; hdr=; url=
while [ "$#" -gt 0 ]; do
  case $1 in
  --output) out=$2; shift ;;
  --dump-header) hdr=$2; shift ;;
  --silent|--show-error|--location) ;;
  --max-time|--write-out) shift ;;
  *) url=$1 ;;
  esac
  shift
done
key=${url#https://updates.3645.io/}
echo "curl $url" >>"$FAKE_LOG"
# A CDN that keeps the 404 it served for a .zip, after the file arrives.
if [ -n "${FAKE_CDN:-}" ] && [ ! -f "$FAKE_HOST/$key" ]; then
  case $key in *.zip) mkdir -p "$(dirname "$FAKE_HOST/$key")"; : >"$FAKE_HOST/$key.cached-404" ;; esac
fi
if [ -f "$FAKE_HOST/$key" ] && [ ! -f "$FAKE_HOST/$key.cached-404" ]; then
  cp "$FAKE_HOST/$key" "$out"
  { echo "HTTP/2 200"; echo "cache-control: $(cat "$FAKE_HOST/$key.cc" 2>/dev/null)"; } >"$hdr"
  printf 200
else
  : >"$out"; : >"$hdr"
  printf 404
fi
"#,
        );
        // aws: s3api put-object copies the body into the host folder.
        rig.tool(
            "bin/aws",
            r#"
key=; body=; cc=; op=
while [ "$#" -gt 0 ]; do
  case $1 in
  --key) key=$2; shift ;;
  --body) body=$2; shift ;;
  --cache-control) cc=$2; shift ;;
  head-object|put-object) op=$1 ;;
  *) ;;
  esac
  shift
done
if [ "$op" = head-object ]; then
  echo "aws head $key" >>"$FAKE_LOG"
  if [ -n "${FAKE_AWS_HEAD_FAILS:-}" ]; then
    echo "An error occurred (403) when calling the HeadObject operation: Forbidden" >&2
    exit 254
  fi
  if [ ! -f "$FAKE_HOST/$key" ]; then
    echo "An error occurred (404) when calling the HeadObject operation: Not Found" >&2
    exit 254
  fi
  printf '%s\t"%s"\n' "$(stat -f %z "$FAKE_HOST/$key")" "$(/sbin/md5 -q "$FAKE_HOST/$key")"
  exit 0
fi
echo "aws put $key [$cc]" >>"$FAKE_LOG"
mkdir -p "$(dirname "$FAKE_HOST/$key")"
cp "$body" "$FAKE_HOST/$key"
printf '%s' "$cc" >"$FAKE_HOST/$key.cc"
"#,
        );
        // sign_update: -p prints a signature; a bare xml file is signed in place.
        rig.tool(
            "sparkle/bin/sign_update",
            r#"
if [ "$1" = -p ]; then echo "SIG-$(basename "$2")"; exit 0; fi
echo "<!-- sparkle-signatures: signed -->" >>"$1"
echo "sign $1" >>"$FAKE_LOG"
"#,
        );
        // fx-appcast: writes its arguments (and the old feed) to --out.
        rig.tool(
            "bin/fx-appcast",
            r#"
out=; feed=
for a in "$@"; do :; done
while [ "$#" -gt 0 ]; do
  case $1 in
  --out) out=$2 ;;
  --feed) feed=$2 ;;
  esac
  args="${args:-} $1"
  shift
done
{ echo "<feed args=\"$args\">"; [ -z "$feed" ] || cat "$feed"; } >"$out"
echo "appcast $out" >>"$FAKE_LOG"
"#,
        );
        fs::write(rig.dir.join("notes.md"), "- One.\n").unwrap();
        fs::write(
            rig.dir
                .join("Not-Everything-Preview-0.7.0-RC-1-macos-arm64.zip"),
            b"zip bytes",
        )
        .unwrap();
        rig
    }

    fn tool(&self, rel: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let path = self.dir.join(rel);
        fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn log(&self) -> String {
        fs::read_to_string(self.dir.join("log.txt")).unwrap_or_default()
    }

    fn host(&self, key: &str) -> PathBuf {
        self.dir.join("host").join(key)
    }

    fn run(&self, channel: &str, label: &str, publish: bool, env: bool) -> Output {
        self.run_with(channel, label, publish, env, &[])
    }

    fn run_with(
        &self,
        channel: &str,
        label: &str,
        publish: bool,
        env: bool,
        extra: &[(&str, &str)],
    ) -> Output {
        let zip = self
            .dir
            .join(format!("Not-Everything-Preview-{label}-macos-arm64.zip"));
        if !zip.exists() {
            fs::write(&zip, b"zip bytes").unwrap();
        }
        let mut cmd = Command::new("/bin/sh");
        cmd.arg(script("publish-update.sh"));
        if publish {
            cmd.arg("--publish");
        }
        cmd.args([
            "--channel",
            channel,
            "--label",
            label,
            "--bundle-version",
            "700.1",
        ])
        .arg("--zip")
        .arg(&zip)
        .arg("--notes")
        .arg(self.dir.join("notes.md"))
        .arg("--out")
        .arg(self.dir.join("out"))
        .arg("--sparkle")
        .arg(self.dir.join("sparkle"))
        .arg("--appcast-tool")
        .arg(self.dir.join("bin/fx-appcast"))
        .env_clear()
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", self.dir.join("bin").display()),
        )
        .env("FAKE_LOG", self.dir.join("log.txt"))
        .env("FAKE_HOST", self.dir.join("host"))
        .env("NE_UPDATES_RETRY_SLEEP", "0")
        // Never the owner's real keychain items.
        .env(
            "NE_UPDATES_KEYCHAIN_SERVICE",
            "not-everything-r2-test-that-does-not-exist",
        );
        if env {
            cmd.env("NE_UPDATES_BUCKET", "bucket")
                .env("NE_UPDATES_ENDPOINT", "https://example.test")
                .env("NE_UPDATES_PROFILE", "test");
        }
        for (k, v) in extra {
            cmd.env(k, v);
        }
        cmd.output().unwrap()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_dry_run_prints_the_uploads_in_order_and_uploads_nothing() {
    let rig = Rig::new("dry");
    let out = rig.run("rc", "0.7.0-RC-1", false, false);
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    // The feed is written and signed, the zip signed; nothing is uploaded.
    assert!(rig.dir.join("out/appcast.xml").is_file());
    let feed = fs::read_to_string(rig.dir.join("out/appcast.xml")).unwrap();
    assert!(feed.contains("--version 700.1"));
    assert!(feed.contains("--signature SIG-Not-Everything-Preview-0.7.0-RC-1-macos-arm64.zip"));
    assert!(feed.contains(
        "--url https://updates.3645.io/not-everything/preview/releases/0.7.0-RC-1/Not-Everything-Preview-0.7.0-RC-1-macos-arm64.zip"
    ));
    assert!(feed.contains("--feed-title Not-Everything Preview"));
    assert!(feed.contains("--min-os 13.0"));
    assert!(rig.log().contains("sign "));
    assert!(
        !rig.log().contains("aws "),
        "a dry run runs no upload tool:\n{}",
        rig.log()
    );
    assert!(!rig.host("not-everything").exists());
    // What it would upload, zip first and immutable, feed last and no-cache.
    let zip_at = said
        .find("--key not-everything/preview/releases/0.7.0-RC-1/Not-Everything-Preview-0.7.0-RC-1-macos-arm64.zip")
        .unwrap_or_else(|| panic!("{said}"));
    let feed_at = said
        .find("--key not-everything/preview/appcast.xml")
        .unwrap_or_else(|| panic!("{said}"));
    assert!(zip_at < feed_at, "{said}");
    assert!(
        said.contains("--cache-control 'public, max-age=31536000, immutable'"),
        "{said}"
    );
    assert!(said.contains("--cache-control no-cache"), "{said}");
    assert!(said.contains("--content-type application/zip"), "{said}");
    assert!(said.contains("--content-type application/xml"), "{said}");
    assert!(said.contains("Not uploaded (no --publish)"), "{said}");
    assert!(said.contains("To roll back"), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn publishing_uploads_the_zip_first_then_the_feed_and_checks_both() {
    let rig = Rig::new("publish");
    let out = rig.run("rc", "0.7.0-RC-1", true, true);
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    let log = rig.log();
    let puts: Vec<&str> = log.lines().filter(|l| l.starts_with("aws put")).collect();
    assert_eq!(
        puts,
        [
            "aws put not-everything/preview/releases/0.7.0-RC-1/Not-Everything-Preview-0.7.0-RC-1-macos-arm64.zip [public, max-age=31536000, immutable]",
            "aws put not-everything/preview/appcast.xml [no-cache]",
        ],
        "{log}"
    );
    // After each upload the host is asked for the new bytes.
    let lines: Vec<&str> = log.lines().collect();
    let zip_put = lines
        .iter()
        .position(|l| l.contains("aws put") && l.contains(".zip"))
        .unwrap();
    let feed_put = lines
        .iter()
        .position(|l| l.contains("aws put") && l.contains("appcast.xml"))
        .unwrap();
    assert!(
        lines[zip_put + 1..feed_put]
            .iter()
            .any(|l| l.starts_with("curl") && l.ends_with(".zip"))
    );
    assert!(
        lines[feed_put + 1..]
            .iter()
            .any(|l| l.starts_with("curl") && l.ends_with("preview/appcast.xml"))
    );
    assert!(said.contains("Published 0.7.0-RC-1"), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_release_names_the_release_feed_and_a_preview_never_does() {
    let rig = Rig::new("release-feed");
    let out = rig.run("release", "0.7.0", false, false);
    assert!(out.status.success(), "{}", text(&out));
    let feed = fs::read_to_string(rig.dir.join("out/appcast.xml")).unwrap();
    assert!(feed.contains("--url https://updates.3645.io/not-everything/releases/0.7.0/"));
    assert!(feed.contains("--feed-title Not-Everything "));
    assert!(text(&out).contains("--key not-everything/appcast.xml"));

    let rig = Rig::new("preview-feed");
    let out = rig.run("rc", "0.7.0-RC-1", false, false);
    let said = text(&out);
    assert!(!said.contains("--key not-everything/appcast.xml"), "{said}");
    assert!(!said.contains("releases/0.7.0/"), "{said}");
}

const RC1_ZIP_KEY: &str =
    "not-everything/preview/releases/0.7.0-RC-1/Not-Everything-Preview-0.7.0-RC-1-macos-arm64.zip";

#[cfg(target_os = "macos")]
#[test]
fn publishing_refuses_a_zip_the_bucket_holds_with_other_bytes() {
    let rig = Rig::new("immutable");
    fs::create_dir_all(rig.host(RC1_ZIP_KEY).parent().unwrap()).unwrap();
    fs::write(rig.host(RC1_ZIP_KEY), b"old bytes").unwrap();
    let out = rig.run("rc", "0.7.0-RC-1", true, true);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(text(&out).contains("immutable"), "{}", text(&out));
    assert!(!rig.log().contains("aws put"), "{}", rig.log());
    assert_eq!(fs::read(rig.host(RC1_ZIP_KEY)).unwrap(), b"old bytes");
}

/// 0.7.0-RC-1: the check before the upload fetched the zip's public URL,
/// the CDN kept that 404, and the check after the upload got it again, so
/// the feed was never uploaded.
#[cfg(target_os = "macos")]
#[test]
fn publishing_never_asks_the_public_host_for_the_zip_before_uploading_it() {
    let rig = Rig::new("cdn");
    let out = rig.run_with("rc", "0.7.0-RC-1", true, true, &[("FAKE_CDN", "1")]);
    let said = text(&out);
    assert!(out.status.success(), "{said}\n{}", rig.log());
    let log = rig.log();
    let lines: Vec<&str> = log.lines().collect();
    let zip_put = lines
        .iter()
        .position(|l| l.starts_with("aws put") && l.contains(".zip"))
        .unwrap_or_else(|| panic!("{log}"));
    assert!(
        !lines[..zip_put]
            .iter()
            .any(|l| l.starts_with("curl") && l.ends_with(".zip")),
        "the zip's public URL was fetched before its upload:\n{log}"
    );
    assert!(
        lines[..zip_put]
            .iter()
            .any(|l| *l == format!("aws head {RC1_ZIP_KEY}")),
        "the bucket was not asked first:\n{log}"
    );
    assert!(said.contains("Published 0.7.0-RC-1"), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn publishing_finishes_when_the_bucket_already_holds_the_same_zip() {
    let rig = Rig::new("resume");
    fs::create_dir_all(rig.host(RC1_ZIP_KEY).parent().unwrap()).unwrap();
    fs::write(rig.host(RC1_ZIP_KEY), b"zip bytes").unwrap();
    fs::write(
        rig.host(&format!("{RC1_ZIP_KEY}.cc")),
        "public, max-age=31536000, immutable",
    )
    .unwrap();
    let out = rig.run("rc", "0.7.0-RC-1", true, true);
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    let log = rig.log();
    let puts: Vec<&str> = log.lines().filter(|l| l.starts_with("aws put")).collect();
    assert_eq!(
        puts,
        ["aws put not-everything/preview/appcast.xml [no-cache]"],
        "{log}"
    );
    assert!(said.contains("already holds"), "{said}");
    // The zip is still checked on the host before the feed goes up.
    let lines: Vec<&str> = log.lines().collect();
    let feed_put = lines.iter().position(|l| l.starts_with("aws put")).unwrap();
    assert!(
        lines[..feed_put]
            .iter()
            .any(|l| l.starts_with("curl") && l.ends_with(".zip")),
        "{log}"
    );
    assert!(said.contains("Published 0.7.0-RC-1"), "{said}");
}

#[cfg(target_os = "macos")]
#[test]
fn publishing_stops_when_the_bucket_cannot_be_asked() {
    let rig = Rig::new("head-fails");
    let out = rig.run_with(
        "rc",
        "0.7.0-RC-1",
        true,
        true,
        &[("FAKE_AWS_HEAD_FAILS", "1")],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains("cannot ask the bucket"),
        "{}",
        text(&out)
    );
    assert!(!rig.log().contains("aws put"), "{}", rig.log());
}

#[cfg(target_os = "macos")]
#[test]
fn publishing_needs_the_owner_s_bucket_settings() {
    let rig = Rig::new("no-bucket");
    let out = rig.run("rc", "0.7.0-RC-1", true, false);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(text(&out).contains("not-everything-r2"), "{}", text(&out));
    assert!(text(&out).contains("NE_UPDATES_ENDPOINT"), "{}", text(&out));
    assert!(!rig.log().contains("aws "), "{}", rig.log());
}

#[cfg(target_os = "macos")]
#[test]
fn an_existing_feed_is_extended_and_kept_for_a_rollback() {
    let rig = Rig::new("extend");
    let key = "not-everything/preview/appcast.xml";
    fs::create_dir_all(rig.host(key).parent().unwrap()).unwrap();
    fs::write(rig.host(key), b"<rss>previous feed</rss>\n").unwrap();
    let out = rig.run("rc", "0.7.0-RC-2", false, false);
    assert!(out.status.success(), "{}", text(&out));
    let before = fs::read_to_string(rig.dir.join("out/appcast-before.xml")).unwrap();
    assert_eq!(before, "<rss>previous feed</rss>\n");
    let feed = fs::read_to_string(rig.dir.join("out/appcast.xml")).unwrap();
    assert!(feed.contains("--feed "), "{feed}");
    assert!(feed.contains("previous feed"), "{feed}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_beta_has_no_feed_to_publish() {
    let rig = Rig::new("beta");
    let out = rig.run("beta", "0.7.0-beta-1", false, false);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains("a beta has no update feed"),
        "{}",
        text(&out)
    );
    assert!(!Path::new(&rig.dir.join("out/appcast.xml")).exists());
}

#[cfg(target_os = "macos")]
#[test]
fn the_key_check_refuses_while_the_public_key_is_not_set() {
    let rig = Rig::new("key");
    let mut out = Command::new("/bin/sh");
    out.arg(script("publish-update.sh"))
        .arg("--check-key")
        .arg("--sparkle")
        .arg(rig.dir.join("sparkle"))
        .arg("--out")
        .arg(rig.dir.join("out"))
        .env_clear()
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", rig.dir.join("bin").display()),
        );
    let key = read(&script("sparkle-public-key.txt"));
    let has_key = key
        .lines()
        .any(|l| !l.trim().is_empty() && !l.starts_with('#'));
    let out = out.output().unwrap();
    if has_key {
        // The owner has set it: the fake signer can't match it.
        assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    } else {
        assert_eq!(out.status.code(), Some(1), "{}", text(&out));
        assert!(text(&out).contains("holds no key"), "{}", text(&out));
    }
}
