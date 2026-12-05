//! The re-sort probe: what `fx-ui-macos --sort-probe <out>` measures
//! (`measure` builds only).
//!
//! With every entry listed (the window's starting empty query) and the list
//! steady ([`list_settled`]), the probe clicks the column titles as the
//! user would: every sortable column twice per round ([`sort_clicks`]), so
//! from the window's starting sort (Name ascending) every click re-sorts
//! and each round sorts by every column in both directions. Each click is
//! timed from the call a header click makes (the column title's action) to
//! the first table draw after the re-sorted page is applied, as the gate
//! probe times a keystroke. The p95 over [`SORT_ROUNDS`] rounds is judged
//! against [`SORT_BUDGET`].
//!
//! [`WARM_UP_ROUNDS`] untimed rounds go first. The synthetic source builds
//! each column's sort order the first time it is asked for, which the engine
//! never does (its orders are kept with the index), so timing that would
//! measure the synthetic rows rather than the window. Both sources sort, so
//! the probe runs with `--synthetic` as well as with `--root`.
//!
//! A click whose repaint does not come within [`STEP_TIMEOUT`] is recorded
//! as that slow. The report is a [`LatencyProbe`] of kind [`SORT`].
//!
//! The report lists each timed click on a `sample` line
//! ([`LatencyProbe::record_with`]), so a slow p95 can be traced to its
//! clicks: its round, the sort the click gave, when it was clicked (seconds
//! from the probe's start), its time, and that time split where the
//! re-sorted page arrives, from the click to the page applied
//! (`applied_ms`: the controller, the search worker's re-sort and the page)
//! and from there to the repaint (`repaint_ms`: the wait for the display
//! pass and the draw), and the result cells built from scratch between the
//! click and the sample (`cells_built`: 0 when the table reuses its cell
//! views, as it should):
//!
//! ```text
//! sample 1 round=1 sort=name:ascending at_s=0.512 total_ms=8.41 applied_ms=7.90 repaint_ms=0.51 cells_built=0
//! ```
//!
//! A click never painted is `timed_out=yes`, without `repaint_ms`, and
//! without `applied_ms` when no page came.

#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use crate::columns::{Column, SortState};
use crate::gate_probe::{Observed, STEP_TIMEOUT, ms};
use crate::latency_probe::{LIST_TIMEOUT, LatencyKind, LatencyProbe, list_settled};

/// The gate: re-sort to repaint, p95 at most 50 ms.
pub const SORT_BUDGET: Duration = Duration::from_millis(50);

/// The rounds the probe times.
pub const SORT_ROUNDS: usize = 5;

/// The untimed rounds before them.
pub const WARM_UP_ROUNDS: usize = 1;

/// The re-sort probe's kind: `sort_*` metric keys.
pub const SORT: LatencyKind = LatencyKind {
    name: "sort",
    timed: "ui re-sort to repaint",
    budget: SORT_BUDGET,
};

/// The column titles clicked in `rounds` rounds: each column of
/// [`Column::ALL`] twice per round, in order. A click on a new column sorts
/// by it ascending and the second flips it, so each round visits every
/// column in both directions and every click changes the sort.
pub fn sort_clicks(rounds: usize) -> Vec<Column> {
    (0..rounds)
        .flat_map(|_| Column::ALL.into_iter().flat_map(|c| [c, c]))
        .collect()
}

/// What the window should do on this tick of a [`SortRun`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortAction {
    /// Nothing yet: wait for the list or a repaint.
    Wait,
    /// Note the time, click this column's title (send its action), and pass
    /// the time to [`SortRun::clicked`].
    Click(Column),
    /// Write the report and quit.
    Finish,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Listing,
    Clicking { index: usize, at: Option<Instant> },
    Done,
}

/// The order of one re-sort probe run: wait for a steady list (at most
/// [`LIST_TIMEOUT`]), then click through the warm-up and the timed rounds,
/// each click waiting for its repaint.
#[derive(Clone, Debug)]
pub struct SortRun {
    probe: LatencyProbe,
    started: Instant,
    clicks: Vec<Column>,
    untimed: usize,
    /// The sort the last click gave, from [`SortRun::clicked`].
    sorted: Option<SortState>,
    /// [`Observed::cells_built`] when the last click was sent.
    cells_at_click: u64,
    phase: Phase,
}

impl SortRun {
    /// A run of `warm_up` untimed rounds and then `rounds` timed ones, its
    /// list timeout counted from `started`.
    pub fn new(started: Instant, warm_up: usize, rounds: usize) -> SortRun {
        SortRun {
            probe: LatencyProbe::new(SORT, 0),
            started,
            clicks: sort_clicks(warm_up + rounds),
            untimed: sort_clicks(warm_up).len(),
            sorted: None,
            cells_at_click: 0,
            phase: Phase::Listing,
        }
    }

    /// A run of [`WARM_UP_ROUNDS`] and [`SORT_ROUNDS`].
    pub fn with_defaults(started: Instant) -> SortRun {
        SortRun::new(started, WARM_UP_ROUNDS, SORT_ROUNDS)
    }

    /// The samples so far.
    pub fn probe(&self) -> &LatencyProbe {
        &self.probe
    }

    /// Whether the run has finished.
    pub fn is_done(&self) -> bool {
        self.phase == Phase::Done
    }

    /// The window sent the click for [`SortAction::Click`] at `at`, and its
    /// results are now sorted by `sort`: the sample starts there.
    pub fn clicked(&mut self, at: Instant, sort: SortState) {
        if let Phase::Clicking { at: Some(t), .. } = &mut self.phase {
            *t = at;
            self.sorted = Some(sort);
        }
    }

    /// Advances the run with what the window observed at `now` and whether
    /// its source is `indexing`, and says what to do next.
    pub fn tick(&mut self, now: Instant, seen: Observed, indexing: bool) -> SortAction {
        loop {
            match self.phase {
                Phase::Listing => {
                    let waited = now.saturating_duration_since(self.started);
                    if !list_settled(now, &seen, indexing) && waited < LIST_TIMEOUT {
                        return SortAction::Wait;
                    }
                    self.probe.set_entries(seen.rows);
                    self.phase = if seen.rows == 0 {
                        // Nothing to sort: no samples, and the window exits 1.
                        Phase::Done
                    } else {
                        Phase::Clicking { index: 0, at: None }
                    };
                }
                Phase::Clicking { index, at: None } => {
                    let Some(&column) = self.clicks.get(index) else {
                        self.phase = Phase::Done;
                        continue;
                    };
                    self.phase = Phase::Clicking {
                        index,
                        at: Some(now),
                    };
                    // A click the window could not send never reports its
                    // sort, and must not be listed with the one before.
                    self.sorted = None;
                    self.cells_at_click = seen.cells_built;
                    return SortAction::Click(column);
                }
                Phase::Clicking {
                    index,
                    at: Some(at),
                } => {
                    let drawn = seen.painted_since(at);
                    let latency = match drawn {
                        Some(drawn) => drawn.saturating_duration_since(at),
                        None if now.saturating_duration_since(at) >= STEP_TIMEOUT => {
                            now.saturating_duration_since(at)
                        }
                        None => return SortAction::Wait,
                    };
                    if index >= self.untimed {
                        let applied = seen.last_applied.filter(|&a| a >= at);
                        let cells = seen.cells_built.saturating_sub(self.cells_at_click);
                        let detail = self.detail(index, at, latency, applied, drawn, cells);
                        self.probe.record_with(latency, detail);
                    }
                    self.phase = Phase::Clicking {
                        index: index + 1,
                        at: None,
                    };
                }
                Phase::Done => return SortAction::Finish,
            }
        }
    }

    /// The `sample` line's fields for click `index`, clicked at `at`, timed
    /// at `latency`, its page applied at `applied` and drawn at `drawn`,
    /// with `cells` result cells built since the click.
    fn detail(
        &self,
        index: usize,
        at: Instant,
        latency: Duration,
        applied: Option<Instant>,
        drawn: Option<Instant>,
        cells: u64,
    ) -> String {
        let per_round = sort_clicks(1).len();
        let round = (index - self.untimed) / per_round + 1;
        let sort = self
            .sorted
            .map_or_else(|| "-".to_string(), |s| s.to_string());
        let at_s = at.saturating_duration_since(self.started).as_secs_f64();
        let mut out = format!(
            "round={round} sort={sort} at_s={at_s:.3} total_ms={:.2}",
            ms(latency)
        );
        if let Some(applied) = applied {
            let _ = write!(
                out,
                " applied_ms={:.2}",
                ms(applied.saturating_duration_since(at))
            );
        }
        match (applied, drawn) {
            (Some(applied), Some(drawn)) => {
                let _ = write!(
                    out,
                    " repaint_ms={:.2}",
                    ms(drawn.saturating_duration_since(applied))
                );
            }
            _ => out.push_str(" timed_out=yes"),
        }
        let _ = write!(out, " cells_built={cells}");
        out
    }
}
