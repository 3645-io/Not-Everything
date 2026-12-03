//! The no-matches screen's syntax examples find what their words say.
//!
//! Each example is a query the user can type, shown next to a short
//! meaning. These tests run the example's own query through the search
//! engine's matcher, so the words can't promise more or less than the
//! query matches. Run 2.28: `size:>10mb` read "Larger than 10 MB", but a
//! size as typed stands for a range at the precision it was written with
//! (`10mb` is 10 MiB up to 1 byte under 11 MiB) and `>` compares against
//! the range's end, so it left out files from 10 MiB to just under 11 MiB.

use fx_query::eval::EvalContext;
use fx_query::matcher::{CompiledQuery, Metadata, VecView};
use fx_query::{CancelToken, SearchOptions, parse};
use fx_ui_macos::ui_text::SYNTAX_EXAMPLES;

const MIB: u64 = 1024 * 1024;

/// The names of the files `query` finds among `files` (name, size).
fn found(query: &str, files: &[(&str, u64)]) -> Vec<String> {
    let mut view = VecView::new();
    let root = view.push("", None, true, Metadata::default());
    for (name, size) in files {
        view.push(
            name,
            Some(root),
            false,
            Metadata {
                size: Some(*size),
                ..Default::default()
            },
        );
    }
    let opts = SearchOptions::default();
    let parsed = parse(query, &opts);
    let ids = CompiledQuery::compile(&parsed, &opts, EvalContext::default())
        .unwrap_or_else(|e| panic!("the example {query:?} doesn't compile: {e:?}"))
        .search(&view, &CancelToken::never())
        .expect("a never-cancelled search succeeds");
    ids.into_iter()
        .filter(|&id| id != root)
        .map(|id| files[id as usize - 1].0.to_owned())
        .collect()
}

fn size_example() -> (&'static str, &'static str) {
    let example = SYNTAX_EXAMPLES
        .iter()
        .find(|e| e.query.starts_with("size:"))
        .expect("the examples include a size search");
    (example.query, example.meaning)
}

#[test]
fn the_size_example_reads_10_mb_or_larger() {
    assert_eq!(size_example(), ("size:>=10mb", "10 MB or larger"));
}

#[test]
fn the_size_example_finds_files_of_10_mb_and_up_and_nothing_smaller() {
    let (query, _) = size_example();
    let files = [
        ("just-under.bin", 10 * MIB - 1),
        ("exactly-10.bin", 10 * MIB),
        ("ten-and-a-half.bin", 10 * MIB + MIB / 2),
    ];
    assert_eq!(
        found(query, &files),
        ["exactly-10.bin", "ten-and-a-half.bin"]
    );
}
