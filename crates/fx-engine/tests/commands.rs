//! The writer's command queue (run 2.29): a long job that queues its next
//! chunk from the writer thread, as the queue's docs ask, lets the changes
//! that wait meanwhile through between its chunks.

mod common;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use common::*;
use fx_engine::Engine;
use fx_fs::VolumeEnumerator;
use fx_index::Index;
use fx_model::{Entry, StartOutcome};

/// What the scanner needs to queue the next chunk: the engine handle,
/// whether the job goes on, and how many chunks ran.
#[derive(Clone, Default)]
struct Relay {
    engine: Arc<Mutex<Option<Arc<Engine>>>>,
    going: Arc<AtomicBool>,
    chunks: Arc<AtomicUsize>,
}

/// The fake tree. While the relay is going, every walk of `folder` queues
/// another rescan of it from inside the walk, on the writer thread, as a
/// chunked job queues its next chunk.
struct Requeue {
    tree: FakeTree,
    folder: PathBuf,
    relay: Relay,
}

impl VolumeEnumerator for Requeue {
    fn enumerate(&self, root: &Path, sink: &mut dyn FnMut(Entry)) -> io::Result<()> {
        if root == self.folder && self.relay.going.load(Ordering::Acquire) {
            self.relay.chunks.fetch_add(1, Ordering::AcqRel);
            if let Some(engine) = self.relay.engine.lock().unwrap().as_ref() {
                engine.rescan_path(root);
            }
        }
        self.tree.enumerate(root, sink)
    }
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + WAIT;
    while !done() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn changes_get_through_between_the_chunks_of_a_long_job() {
    let tree = FakeTree::new();
    tree.mkdir("/vol/a");
    tree.mkdir("/vol/b");
    tree.touch("/vol/a/x.txt", 1);
    tree.touch("/vol/b/y.txt", 1);
    let source = FakeSource::new(StartOutcome::Resumed);
    let relay = Relay::default();
    let scanner = Requeue {
        tree: tree.clone(),
        folder: PathBuf::from("/vol/a"),
        relay: relay.clone(),
    };
    let engine = Arc::new(
        Engine::start(
            Index::new(),
            config(),
            source.clone(),
            tree.clone(),
            scanner,
        )
        .expect("engine starts"),
    );
    wait_for_tree(&engine, &tree, "the first scan");

    // A job with no end, until the test stops it.
    *relay.engine.lock().unwrap() = Some(Arc::clone(&engine));
    relay.going.store(true, Ordering::Release);
    engine.rescan_path("/vol/a");
    wait_until("the job's chunks", || {
        relay.chunks.load(Ordering::Acquire) >= 3
    });

    // A change reported meanwhile is applied while the job goes on.
    tree.touch("/vol/b/new.txt", 2);
    source.push(vec![check("/vol/b/new.txt")]);
    wait_for_tree(&engine, &tree, "the change, between two chunks");
    let chunks = relay.chunks.load(Ordering::Acquire);
    wait_until("the job going on", || {
        relay.chunks.load(Ordering::Acquire) > chunks
    });
    assert_orders_match(&engine.snapshot());

    // Stops the job and lets the engine go.
    relay.going.store(false, Ordering::Release);
    *relay.engine.lock().unwrap() = None;
}
