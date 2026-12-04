//! Folder rules (run 2.29): left-out folders, folders added back inside
//! them, and name patterns (a simplified gitignore).
//!
//! Written from docs/PLAN.md's plan for run 2.29 ("Include and exclude
//! folders") and the crate's own code only.

use std::path::{Path, PathBuf};

use fx_fs::{
    ExclusionError, Exclusions, FolderRules, FolderState, PathVerdict, PatternError, PatternScope,
    Verdict, parse_pattern,
};

fn rules(left_out: &[&str], added_back: &[&str], patterns: &[&str]) -> FolderRules {
    FolderRules {
        left_out: left_out.iter().map(PathBuf::from).collect(),
        added_back: added_back.iter().map(PathBuf::from).collect(),
        patterns: patterns.iter().map(|s| s.to_string()).collect(),
    }
}

fn compile(r: &FolderRules) -> Exclusions {
    r.compile().expect("rules compile")
}

fn dir(ex: &Exclusions, path: &str) -> Verdict {
    let p = Path::new(path);
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    ex.check(p, name, true, false, false)
}

fn file(ex: &Exclusions, path: &str) -> Verdict {
    let p = Path::new(path);
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    ex.check(p, name, false, false, false)
}

// ------------------------------------------------------- folders, added back

#[test]
fn a_folder_added_back_inside_a_left_out_one_is_indexed() {
    let ex = compile(&rules(
        &["/Users/me/Library"],
        &["/Users/me/Library/Mobile Documents"],
        &[],
    ));
    // The left-out folder is walked only towards the added-back one.
    assert_eq!(dir(&ex, "/Users/me/Library"), Verdict::Include);
    assert_eq!(dir(&ex, "/Users/me/Library/Caches"), Verdict::SkipSubtree);
    assert_eq!(
        file(&ex, "/Users/me/Library/prefs.plist"),
        Verdict::SkipEntry
    );
    assert_eq!(
        dir(&ex, "/Users/me/Library/Mobile Documents"),
        Verdict::Include
    );
    assert_eq!(
        file(&ex, "/Users/me/Library/Mobile Documents/notes/a.txt"),
        Verdict::Include
    );
    // Outside every rule nothing changes.
    assert_eq!(dir(&ex, "/Users/me/Documents"), Verdict::Include);
}

#[test]
fn the_deepest_folder_rule_wins() {
    let ex = compile(&rules(&["/a", "/a/b/c"], &["/a/b", "/a/b/c/d"], &[]));
    assert_eq!(ex.folder_state(Path::new("/a")), FolderState::PathOnly);
    assert_eq!(ex.folder_state(Path::new("/a/x")), FolderState::LeftOut);
    assert_eq!(ex.folder_state(Path::new("/a/b")), FolderState::Included);
    assert_eq!(ex.folder_state(Path::new("/a/b/x")), FolderState::Included);
    assert_eq!(ex.folder_state(Path::new("/a/b/c")), FolderState::PathOnly);
    assert_eq!(ex.folder_state(Path::new("/a/b/c/x")), FolderState::LeftOut);
    assert_eq!(
        ex.folder_state(Path::new("/a/b/c/d")),
        FolderState::Included
    );
    assert_eq!(
        ex.folder_state(Path::new("/a/b/c/d/e")),
        FolderState::Included
    );
    assert_eq!(ex.folder_state(Path::new("/z")), FolderState::Included);
}

#[test]
fn a_folder_both_left_out_and_added_back_stays_out() {
    // A tie: the exclusion wins, as for the priority folders.
    let ex = compile(&rules(&["/a/b"], &["/a/b"], &[]));
    assert_eq!(dir(&ex, "/a/b"), Verdict::SkipSubtree);
}

#[test]
fn an_added_back_folder_outside_left_out_ones_changes_nothing() {
    let ex = compile(&rules(&["/a"], &["/b/c"], &[]));
    assert_eq!(dir(&ex, "/b"), Verdict::Include);
    assert_eq!(dir(&ex, "/b/x"), Verdict::Include);
    assert_eq!(dir(&ex, "/b/c"), Verdict::Include);
}

#[test]
fn folder_rules_ignore_case_and_match_whole_components() {
    let ex = compile(&rules(
        &["/Users/Me/Library"],
        &["/users/me/library/Keep"],
        &[],
    ));
    assert_eq!(dir(&ex, "/users/me/LIBRARY/x"), Verdict::SkipSubtree);
    assert_eq!(dir(&ex, "/Users/me/Library2"), Verdict::Include);
    assert_eq!(dir(&ex, "/Users/me/Library/KEEP/y"), Verdict::Include);
    // Non-ASCII names fold too.
    let ex = compile(&rules(&["/Users/me/Ünïcode"], &[], &[]));
    assert_eq!(dir(&ex, "/Users/me/üNÏcode/x"), Verdict::SkipSubtree);
}

// ---------------------------------------------------------------- patterns

#[test]
fn a_bare_name_matches_files_and_folders_everywhere() {
    let ex = compile(&rules(&[], &[], &["node_modules"]));
    assert_eq!(dir(&ex, "/p/node_modules"), Verdict::SkipSubtree);
    assert_eq!(dir(&ex, "/p/q/r/node_modules"), Verdict::SkipSubtree);
    assert_eq!(file(&ex, "/p/node_modules"), Verdict::SkipEntry);
    assert_eq!(dir(&ex, "/p/node_modules2"), Verdict::Include);
    assert_eq!(dir(&ex, "/p/my_node_modules"), Verdict::Include);
}

#[test]
fn a_trailing_slash_matches_folders_only() {
    let ex = compile(&rules(&[], &[], &["build/"]));
    assert_eq!(dir(&ex, "/p/build"), Verdict::SkipSubtree);
    assert_eq!(file(&ex, "/p/build"), Verdict::Include);
    let ex = compile(&rules(&[], &[], &["*.app/"]));
    assert_eq!(dir(&ex, "/Applications/Xcode.app"), Verdict::SkipSubtree);
    assert_eq!(file(&ex, "/tmp/fake.app"), Verdict::Include);
}

#[test]
fn star_and_question_mark_match_within_a_name() {
    let ex = compile(&rules(&[], &[], &["*.pyc", "cache-?", "~$*"]));
    assert_eq!(file(&ex, "/p/a/b.pyc"), Verdict::SkipEntry);
    assert_eq!(file(&ex, "/p/a/b.PYC"), Verdict::SkipEntry);
    assert_eq!(file(&ex, "/p/a/b.pyc.txt"), Verdict::Include);
    assert_eq!(dir(&ex, "/p/cache-1"), Verdict::SkipSubtree);
    assert_eq!(dir(&ex, "/p/cache-12"), Verdict::Include);
    assert_eq!(file(&ex, "/p/~$report.docx"), Verdict::SkipEntry);
}

#[test]
fn a_slash_inside_matches_that_path_in_any_folder() {
    let ex = compile(&rules(&[], &[], &["Library/Caches/"]));
    assert_eq!(dir(&ex, "/Users/me/Library/Caches"), Verdict::SkipSubtree);
    assert_eq!(dir(&ex, "/Library/Caches"), Verdict::SkipSubtree);
    assert_eq!(dir(&ex, "/Users/me/Caches"), Verdict::Include);
    assert_eq!(dir(&ex, "/Users/me/MyLibrary/Caches"), Verdict::Include);
    assert_eq!(file(&ex, "/Users/me/Library/Caches"), Verdict::Include);
}

#[test]
fn a_leading_slash_matches_one_place() {
    let ex = compile(&rules(&[], &[], &["/Applications/Xcode.app"]));
    assert_eq!(dir(&ex, "/Applications/Xcode.app"), Verdict::SkipSubtree);
    assert_eq!(
        dir(&ex, "/Users/me/Applications/Xcode.app"),
        Verdict::Include
    );
    let ex = compile(&rules(&[], &[], &["/Users/*/Library/Caches"]));
    assert_eq!(dir(&ex, "/Users/me/Library/Caches"), Verdict::SkipSubtree);
    assert_eq!(dir(&ex, "/Users/me/x/Library/Caches"), Verdict::Include);
}

#[test]
fn double_star_crosses_folders() {
    let ex = compile(&rules(&[], &[], &["src/**/generated", "logs/**"]));
    assert_eq!(dir(&ex, "/p/src/generated"), Verdict::SkipSubtree);
    assert_eq!(dir(&ex, "/p/src/a/b/generated"), Verdict::SkipSubtree);
    assert_eq!(dir(&ex, "/p/lib/generated"), Verdict::Include);
    // `logs/**` leaves out what is inside, not the folder itself.
    assert_eq!(dir(&ex, "/p/logs"), Verdict::Include);
    assert_eq!(file(&ex, "/p/logs/today.log"), Verdict::SkipEntry);
    // Elsewhere `**` is `*`.
    let ex = compile(&rules(&[], &[], &["a**z"]));
    assert_eq!(file(&ex, "/p/abcz"), Verdict::SkipEntry);
}

#[test]
fn patterns_ignore_case() {
    let ex = compile(&rules(
        &[],
        &[],
        &["Node_Modules", "*.PyC", "LIBRARY/caches"],
    ));
    assert_eq!(dir(&ex, "/p/NODE_MODULES"), Verdict::SkipSubtree);
    assert_eq!(dir(&ex, "/p/node_modules"), Verdict::SkipSubtree);
    assert_eq!(file(&ex, "/p/x.pyc"), Verdict::SkipEntry);
    assert_eq!(dir(&ex, "/Users/me/Library/Caches"), Verdict::SkipSubtree);
    let ex = compile(&rules(&[], &[], &["café"]));
    assert_eq!(dir(&ex, "/p/CAFÉ"), Verdict::SkipSubtree);
}

#[test]
fn patterns_apply_inside_added_back_folders_and_win_over_them() {
    let ex = compile(&rules(&["/a"], &["/a/keep"], &["node_modules", "keep"]));
    // `keep` matches the added-back folder's own name: patterns win.
    assert_eq!(dir(&ex, "/a/keep"), Verdict::SkipSubtree);
    let ex = compile(&rules(&["/a"], &["/a/keep"], &["node_modules"]));
    assert_eq!(dir(&ex, "/a/keep/node_modules"), Verdict::SkipSubtree);
    assert_eq!(dir(&ex, "/a/keep/src"), Verdict::Include);
}

#[test]
fn a_backslash_escapes_the_next_character() {
    let ex = compile(&rules(&[], &[], &[r"what\?.txt", r"\*star"]));
    assert_eq!(file(&ex, "/p/what?.txt"), Verdict::SkipEntry);
    assert_eq!(file(&ex, "/p/whatX.txt"), Verdict::Include);
    assert_eq!(file(&ex, "/p/*star"), Verdict::SkipEntry);
    assert_eq!(file(&ex, "/p/a-star"), Verdict::Include);
}

#[test]
fn brackets_are_literal() {
    let ex = compile(&rules(&[], &[], &["file[1].txt"]));
    assert_eq!(file(&ex, "/p/file[1].txt"), Verdict::SkipEntry);
    assert_eq!(file(&ex, "/p/file1.txt"), Verdict::Include);
}

// ------------------------------------------------------------- validation

#[test]
fn the_parser_describes_valid_patterns() {
    let info = parse_pattern("node_modules").unwrap();
    assert_eq!(info.scope, PatternScope::Name);
    assert!(!info.folders_only);
    assert!(!info.wildcards);
    let info = parse_pattern("  build/ ").unwrap();
    assert_eq!(
        info.pattern, "build/",
        "spaces around a pattern are trimmed"
    );
    assert!(info.folders_only);
    let info = parse_pattern("*.pyc").unwrap();
    assert!(info.wildcards);
    assert_eq!(info.scope, PatternScope::Name);
    assert_eq!(
        parse_pattern("Library/Caches/").unwrap().scope,
        PatternScope::AnyFolder
    );
    assert_eq!(
        parse_pattern("**/Caches").unwrap().scope,
        PatternScope::AnyFolder
    );
    assert_eq!(
        parse_pattern("/Applications/Xcode.app").unwrap().scope,
        PatternScope::OnePlace
    );
}

#[test]
fn the_parser_explains_invalid_patterns() {
    let cases: [(&str, PatternError); 9] = [
        ("", PatternError::Empty),
        ("   ", PatternError::Empty),
        ("!node_modules", PatternError::Negation),
        ("*", PatternError::MatchesEverything),
        ("**/", PatternError::MatchesEverything),
        ("/*", PatternError::MatchesEverything),
        ("a//b", PatternError::EmptyName),
        ("a/../b", PatternError::DotName),
        (r"trailing\", PatternError::TrailingBackslash),
    ];
    for (text, want) in cases {
        assert_eq!(parse_pattern(text).unwrap_err(), want, "{text:?}");
        // Every error says something a person can read.
        assert!(!want.to_string().is_empty());
    }
    assert_eq!(
        parse_pattern("/").unwrap_err(),
        PatternError::MatchesEverything
    );
    let long = "a".repeat(2000);
    assert_eq!(parse_pattern(&long).unwrap_err(), PatternError::TooLong);
}

#[test]
fn an_invalid_pattern_makes_the_rules_fail_to_compile() {
    let err = rules(&[], &[], &["node_modules", "!x"])
        .compile()
        .unwrap_err();
    match err {
        ExclusionError::InvalidPattern { pattern, error } => {
            assert_eq!(pattern, "!x");
            assert_eq!(error, PatternError::Negation);
        }
        other => panic!("unexpected error {other:?}"),
    }
}

#[test]
fn many_literal_names_compile_and_match() {
    let names: Vec<String> = (0..5000).map(|i| format!("name{i}")).collect();
    let r = FolderRules {
        patterns: names,
        ..FolderRules::default()
    };
    let ex = compile(&r);
    assert_eq!(dir(&ex, "/p/NAME4999"), Verdict::SkipSubtree);
    assert_eq!(dir(&ex, "/p/name5000"), Verdict::Include);
}

// ---------------------------------------------------- one path, live changes

#[test]
fn a_path_is_checked_with_its_folders_below_the_root() {
    let ex = compile(&rules(
        &["/r/out"],
        &["/r/out/back"],
        &["node_modules", "build/"],
    ));
    let root = Path::new("/r");
    let v = |p: &str, is_dir: bool| ex.path_verdict(root, Path::new(p), is_dir);
    assert_eq!(v("/r/src/a.js", false), PathVerdict::Included);
    // A change deep inside a pruned folder is pruned at that folder.
    assert_eq!(
        v("/r/src/node_modules/x/y.js", false),
        PathVerdict::Pruned(PathBuf::from("/r/src/node_modules"))
    );
    assert_eq!(
        v("/r/src/build/out.o", false),
        PathVerdict::Pruned(PathBuf::from("/r/src/build"))
    );
    // A file named like a folder-only pattern is not.
    assert_eq!(v("/r/src/build", false), PathVerdict::Included);
    assert_eq!(v("/r/out/x", false), PathVerdict::LeftOut);
    assert_eq!(v("/r/out/back/x", false), PathVerdict::Included);
    assert_eq!(
        v("/r/out", true),
        PathVerdict::Included,
        "on the path to /r/out/back"
    );
    // The root and folders above it are never matched by a pattern.
    let ex = compile(&rules(&[], &[], &["r"]));
    assert_eq!(
        ex.path_verdict(root, Path::new("/r/a"), false),
        PathVerdict::Included
    );
}

#[test]
fn no_rules_compile_to_nothing_to_check() {
    let r = FolderRules::default();
    assert!(r.is_empty());
    let ex = compile(&r);
    assert!(ex.is_empty());
    assert_eq!(dir(&ex, "/anything"), Verdict::Include);
    assert!(!compile(&rules(&[], &[], &["x"])).is_empty());
}

// ------------------------------------------------------------ saved rules

#[test]
fn rules_round_trip_through_bytes() {
    let r = rules(
        &["/Users/me/Library", "/Volumes/Backup"],
        &["/Users/me/Library/Mobile Documents"],
        &[
            "node_modules",
            "build/",
            "*.pyc",
            "/Applications/Xcode.app",
            "café",
        ],
    );
    let bytes = r.encode();
    assert_eq!(FolderRules::decode(&bytes), Some(r.clone()));
    assert_eq!(
        FolderRules::decode(&FolderRules::default().encode()),
        Some(FolderRules::default())
    );
    // A damaged blob is refused, never misread.
    for cut in 0..bytes.len() {
        assert_eq!(FolderRules::decode(&bytes[..cut]), None, "cut at {cut}");
    }
    assert_eq!(FolderRules::decode(b"not rules at all"), None);
}

#[test]
fn rules_that_differ_only_in_spelling_are_the_same() {
    let a = rules(&["/a/b/", "/c"], &[], &["Node_Modules", " build/"]);
    let b = rules(
        &["/c", "/A/B"],
        &[],
        &["build/", "node_modules", "node_modules"],
    );
    assert!(a.same_as(&b));
    let c = rules(&["/c"], &[], &["build/", "node_modules"]);
    assert!(!a.same_as(&c));
}

// ------------------------------------------- the default rules walk

/// A tiny enumerator over a fixed list of `(path, is_dir)` below `/r`,
/// listing parents first, like a walker that emits what it lists.
struct Listing(Vec<(&'static str, bool)>);

impl fx_fs::VolumeEnumerator for Listing {
    fn enumerate(&self, root: &Path, sink: &mut dyn FnMut(fx_model::Entry)) -> std::io::Result<()> {
        use fx_model::{Entry, EntryFlags, EntryKind, FileKey, VolumeId};
        let key = |p: &str| {
            FileKey::new(
                VolumeId(1),
                p.len() as u64 * 1000 + p.bytes().map(u64::from).sum::<u64>(),
            )
        };
        for (p, is_dir) in &self.0 {
            let path = Path::new(p);
            if !path.starts_with(root) || path == root {
                continue;
            }
            sink(Entry {
                key: key(p),
                parent: Some(key(path.parent().unwrap().to_str().unwrap())),
                name: path.file_name().unwrap().to_str().unwrap().to_string(),
                kind: if *is_dir {
                    EntryKind::Dir
                } else {
                    EntryKind::File
                },
                flags: EntryFlags::empty(),
                size: 0,
                modified: 0,
                created: 0,
            });
        }
        Ok(())
    }
}

#[test]
fn the_default_rules_walk_filters_and_reports_what_patterns_pruned() {
    use fx_fs::VolumeEnumerator;
    let tree = Listing(vec![
        ("/r/a", true),
        ("/r/a/node_modules", true),
        ("/r/a/node_modules/x.js", false),
        ("/r/a/b.pyc", false),
        ("/r/a/c.txt", false),
        ("/r/out", true),
        ("/r/out/junk", false),
        ("/r/out/back", true),
        ("/r/out/back/keep.txt", false),
    ]);
    let ex = compile(&rules(
        &["/r/out"],
        &["/r/out/back"],
        &["node_modules", "*.pyc"],
    ));
    let mut names = Vec::new();
    let mut pruned = Vec::new();
    tree.enumerate_with_rules(
        Path::new("/r"),
        &ex,
        &mut |e| names.push(e.name),
        &mut |p, is_dir| pruned.push((p.to_path_buf(), is_dir)),
    )
    .unwrap();
    assert_eq!(names, ["a", "c.txt", "out", "back", "keep.txt"]);
    assert_eq!(
        pruned,
        [
            (PathBuf::from("/r/a/node_modules"), true),
            (PathBuf::from("/r/a/b.pyc"), false)
        ]
    );
}

// --------------------------------------------------- what a change of rules does

#[test]
fn the_difference_of_two_rule_sets_ignores_case_and_trailing_slashes() {
    let old = rules(
        &["/Users/me/Library", "/Users/me/tmp"],
        &["/Users/me/Library/Mail"],
        &["node_modules", ".git", "*.pyc"],
    );
    let new = rules(
        &["/users/me/library/", "/Users/me/Movies"],
        &["/Users/me/Library/Mail", "/Users/me/Library/Keep"],
        &["node_modules", "  .GIT ", "build/"],
    );
    let d = old.diff(&new);
    assert_eq!(d.left_out_added, [PathBuf::from("/Users/me/Movies")]);
    assert_eq!(d.left_out_removed, [PathBuf::from("/Users/me/tmp")]);
    assert_eq!(
        d.added_back_added,
        [PathBuf::from("/Users/me/Library/Keep")]
    );
    assert!(d.added_back_removed.is_empty());
    assert_eq!(d.patterns_added, ["build/"]);
    assert_eq!(d.patterns_removed, ["*.pyc"]);
    assert!(!d.is_empty());
    assert!(old.diff(&old).is_empty());
}

#[test]
fn a_pattern_check_builds_the_path_only_when_a_path_pattern_could_match() {
    let ex = compile(&rules(
        &[],
        &[],
        &["node_modules", "*.pyc", "Library/Caches/"],
    ));
    // Name patterns need no path.
    assert!(ex.pattern_matches("node_modules", true, &mut || unreachable!()));
    assert!(ex.pattern_matches("a.PYC", false, &mut || unreachable!()));
    // Neither does a name no pattern's last part can match.
    assert!(!ex.pattern_matches("notes.txt", false, &mut || unreachable!()));
    // A path pattern whose last name matches asks for the path.
    let mut asked = 0;
    assert!(ex.pattern_matches("Caches", true, &mut || {
        asked += 1;
        PathBuf::from("/Users/me/Library/Caches")
    }));
    assert!(!ex.pattern_matches("Caches", true, &mut || {
        asked += 1;
        PathBuf::from("/Users/me/Caches")
    }));
    assert_eq!(asked, 2);
    // Folder-only: a file named Caches is not asked about.
    assert!(!ex.pattern_matches("Caches", false, &mut || unreachable!()));
    // Folder rules are not patterns.
    let folders = compile(&rules(&["/Users/me/Library"], &[], &[]));
    assert!(!folders.pattern_matches("Library", true, &mut || unreachable!()));
}
