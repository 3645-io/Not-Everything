//! `folder_rules_bench`: what folder rules cost and save (run 2.29).
//!
//! ```text
//! cargo run --release -p fx-engine --example folder_rules_bench -- --dir DIR --projects 400 --runs 3 --cache warm
//! ```
//!
//! It builds a tree of `--projects` software projects in a new folder
//! inside `--dir` (each with sources, a `node_modules` holding nested
//! packages, a `.git`, a Rust `target`, a `build` folder and Python
//! scripts beside their `.pyc` files), then measures with the macOS
//! scanner (`MacScanner`, `MacPathStat`):
//!
//! 1. a walk of the tree with no rules against one with the profile
//!    patterns `node_modules`, `.git`, `target`, `build/` and `*.pyc`
//!    (`scan_none_*`, `scan_profile_*`: the median of `--runs` walks,
//!    alternated);
//! 2. on an engine that indexed the whole tree, how long each change of
//!    rules takes from `Engine::set_folder_rules` to `RulesProgress::Done`
//!    and how many entries it took out or brought back: adding and then
//!    dropping `node_modules`, `*.pyc` (a pattern pruning files one by
//!    one), the whole profile, and a left-out project with its `src`
//!    added back (`apply_<case>_ms`, `apply_<case>_removed`,
//!    `apply_<case>_added`). The writer takes a command within one batch
//!    window, 50 ms here, which the times include.
//!
//! Output: `metric=value` lines (see the crate README). Exit codes: 0 when
//! done, 1 on an error or a timeout, 2 for bad arguments. On hosts other
//! than macOS it prints a message and exits with 0. It writes only the
//! folder it creates inside `--dir`, and removes it at the end.

use std::process::ExitCode;

#[cfg(not(target_os = "macos"))]
fn main() -> ExitCode {
    println!("folder_rules_bench requires macOS (the macOS scanner); nothing to do on this OS");
    ExitCode::SUCCESS
}

#[cfg(target_os = "macos")]
mod bench_common;

#[cfg(target_os = "macos")]
fn main() -> ExitCode {
    bench::main()
}

#[cfg(target_os = "macos")]
mod bench {
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use crate::bench_common::{Flags, UsageError, header, metric, ms};
    use fx_engine::{Engine, EngineConfig, EngineHealth, RulesProgress};
    use fx_fs::{ChangeSource, FolderRules};
    use fx_fs_macos::enumerator::MacScanner;
    use fx_fs_macos::path_stat::MacPathStat;
    use fx_fs_macos::scan::{ScanOptions, scan, scan_with_rules};
    use fx_index::Index;
    use fx_model::{Change, ResumeCursor, StartOutcome};

    const USAGE: &str = "\
usage:
  folder_rules_bench --dir DIR [--projects N] [--runs N] [--timeout SECS]
                     [--cache warm|cold|unknown]

  --dir DIR       the folder to build the tree in (a new folder inside it)
  --projects N    software projects in the tree, 1..=5000 (default 400,
                  about 330,000 entries)
  --runs N        walks of each kind to measure, 1..=20 (default 3)
  --timeout SECS  give up on a step after SECS (default 600)
  --cache STATE   cache state label for the report (default unknown)";

    /// The patterns a developer's profile leaves out.
    const PROFILE: [&str; 5] = ["node_modules", ".git", "target", "build/", "*.pyc"];

    /// The folder the tree is built in; removed, and only it, on drop.
    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn touch(dir: &Path, name: &str) -> io::Result<()> {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(name))
            .map(drop)
    }

    fn files(dir: &Path, prefix: &str, ext: &str, n: usize) -> io::Result<usize> {
        fs::create_dir_all(dir)?;
        for i in 0..n {
            touch(dir, &format!("{prefix}{i}.{ext}"))?;
        }
        Ok(n + 1)
    }

    /// One project; returns the entries it made.
    fn project(root: &Path, p: usize) -> io::Result<usize> {
        let dir = root.join(format!("project{p}"));
        let mut n = 1;
        fs::create_dir(&dir)?;
        for m in 0..4 {
            n += files(&dir.join("src").join(format!("mod{m}")), "file", "rs", 30)?;
        }
        n += 1;
        n += files(&dir.join("scripts"), "tool", "py", 15)?;
        for i in 0..15 {
            touch(&dir.join("scripts"), &format!("tool{i}.pyc"))?;
            n += 1;
        }
        let modules = dir.join("node_modules");
        for k in 0..12 {
            let package = modules.join(format!("package{k}"));
            n += files(&package.join("lib"), "part", "js", 20)?;
            n += files(&package.join("node_modules").join("inner"), "x", "js", 8)? + 2;
        }
        n += 1;
        for o in 0..8 {
            n += files(
                &dir.join(".git").join("objects").join(format!("{o:02x}")),
                "obj",
                "pack",
                10,
            )?;
        }
        n += 2;
        n += files(
            &dir.join("target").join("debug").join("deps"),
            "lib",
            "rlib",
            40,
        )? + 2;
        n += files(&dir.join("build"), "out", "o", 20)?;
        Ok(n)
    }

    struct Idle;

    impl ChangeSource for Idle {
        fn start(&mut self, _from: Option<&ResumeCursor>) -> fx_fs::Result<StartOutcome> {
            Ok(StartOutcome::Resumed)
        }

        fn next_batch(&mut self, deadline: Instant) -> fx_fs::Result<Vec<Change>> {
            let now = Instant::now();
            if deadline > now {
                std::thread::sleep(deadline - now);
            }
            Ok(Vec::new())
        }

        fn cursor(&self) -> ResumeCursor {
            ResumeCursor::None { snapshot_epoch: 1 }
        }
    }

    fn rules(left_out: &[PathBuf], added_back: &[PathBuf], patterns: &[&str]) -> FolderRules {
        FolderRules {
            left_out: left_out.to_vec(),
            added_back: added_back.to_vec(),
            patterns: patterns.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn median(mut v: Vec<Duration>) -> Duration {
        v.sort();
        v[v.len() / 2]
    }

    pub fn main() -> ExitCode {
        let args: Vec<String> = std::env::args().skip(1).collect();
        match run(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(Failure::Usage(e)) => {
                eprintln!("folder_rules_bench: {}\n{USAGE}", e.0);
                ExitCode::from(2)
            }
            Err(Failure::Run(e)) => {
                eprintln!("folder_rules_bench: {e}");
                ExitCode::from(1)
            }
        }
    }

    enum Failure {
        Usage(UsageError),
        Run(String),
    }

    impl From<UsageError> for Failure {
        fn from(e: UsageError) -> Failure {
            Failure::Usage(e)
        }
    }

    impl From<io::Error> for Failure {
        fn from(e: io::Error) -> Failure {
            Failure::Run(e.to_string())
        }
    }

    fn run(args: &[String]) -> Result<(), Failure> {
        let flags = Flags::parse(
            args,
            &["--dir", "--projects", "--runs", "--timeout", "--cache"],
            &[],
        )?;
        let cache = flags.cache()?;
        let projects = flags.number("--projects", 400, 1, 5000)? as usize;
        let runs = flags.number("--runs", 3, 1, 20)? as usize;
        let timeout = Duration::from_secs(flags.number("--timeout", 600, 1, 86_400)?);
        let parent = flags
            .get("--dir")
            .ok_or_else(|| UsageError("--dir is required".into()))?;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let parent = fs::canonicalize(parent)?;
        let scratch =
            Scratch(parent.join(format!("folder-rules-bench-{}-{nanos}", std::process::id())));
        fs::create_dir(&scratch.0)?;
        let root = scratch.0.join("tree");
        fs::create_dir(&root)?;

        header("folder_rules_bench", cache);
        let made = Instant::now();
        let mut entries = 0;
        for p in 0..projects {
            entries += project(&root, p)?;
        }
        metric("tree_entries", entries);
        metric("tree_build_ms", ms(made.elapsed()));

        // 1. Walks.
        let opts = ScanOptions {
            collect: false,
            ..ScanOptions::default()
        };
        let profile = rules(&[], &[], &PROFILE)
            .compile()
            .map_err(|e| Failure::Run(e.to_string()))?;
        // One walk of each first, so both find the tree in the cache.
        scan(&root, &opts)?;
        scan_with_rules(&root, &opts, &profile)?;
        let (mut none, mut with) = (Vec::new(), Vec::new());
        let (mut none_entries, mut with_entries, mut with_dirs, mut pruned) = (0, 0, 0, 0);
        for _ in 0..runs {
            let t = Instant::now();
            let r = scan(&root, &opts)?;
            none.push(t.elapsed());
            none_entries = r.stats.entries;
            let t = Instant::now();
            let r = scan_with_rules(&root, &opts, &profile)?;
            with.push(t.elapsed());
            with_entries = r.stats.entries;
            with_dirs = r.stats.dirs_read;
            pruned = r.pruned.len();
        }
        metric("scan_none_entries", none_entries);
        metric("scan_none_p50_ms", ms(median(none)));
        metric("scan_profile_entries", with_entries);
        metric("scan_profile_dirs_read", with_dirs);
        metric("scan_profile_pruned", pruned);
        metric("scan_profile_p50_ms", ms(median(with)));

        // 2. Changes of rules on a running engine.
        let config = EngineConfig::new(&root).with_batch_window(Duration::from_millis(50));
        let engine = Engine::start(
            Index::new(),
            config,
            Idle,
            MacPathStat::new(),
            MacScanner::new(ScanOptions::default()),
        )?;
        let t = Instant::now();
        while engine.health() != EngineHealth::Live || engine.snapshot().index().live_count() < 2 {
            if t.elapsed() > timeout {
                return Err(Failure::Run("the first scan timed out".into()));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        metric("engine_first_scan_ms", ms(t.elapsed()));
        metric("engine_entries", engine.snapshot().index().live_count());
        let progress = engine.subscribe_rules();
        let project1 = root.join("project1");
        let cases: Vec<(&str, FolderRules)> = vec![
            ("add_node_modules", rules(&[], &[], &["node_modules"])),
            ("drop_node_modules", FolderRules::default()),
            ("add_pyc", rules(&[], &[], &["*.pyc"])),
            ("drop_pyc", FolderRules::default()),
            ("add_profile", rules(&[], &[], &PROFILE)),
            ("drop_profile", FolderRules::default()),
            (
                "add_left_out_project",
                rules(
                    std::slice::from_ref(&project1),
                    &[project1.join("src")],
                    &[],
                ),
            ),
            ("drop_left_out_project", FolderRules::default()),
        ];
        for (name, new) in cases {
            let t = Instant::now();
            engine
                .set_folder_rules(new)
                .map_err(|e| Failure::Run(e.to_string()))?;
            loop {
                let left = timeout.saturating_sub(t.elapsed());
                match progress.recv_timeout(left) {
                    Ok(RulesProgress::Done { removed, added }) => {
                        metric(&format!("apply_{name}_ms"), ms(t.elapsed()));
                        metric(&format!("apply_{name}_removed"), removed);
                        metric(&format!("apply_{name}_added"), added);
                        break;
                    }
                    Ok(_) => {}
                    Err(_) => return Err(Failure::Run(format!("{name} timed out"))),
                }
            }
        }
        metric(
            "engine_entries_after",
            engine.snapshot().index().live_count(),
        );
        engine.shutdown();
        Ok(())
    }
}
