//! Saved byte blobs (run 2.29): small opaque byte columns the engine saves
//! with the index, each tagged with a `u8` key code, such as the folder
//! rules the index was built with and the folders a pattern pruned.
//!
//! - `write_checkpoint_with_blobs` stores them after the saved orders as
//!   columns of kind `KIND_BLOB` (`u8` elements); `MappedIndex::blob`
//!   reads one back, zero-copy.
//! - A file without blobs is the same file `write_checkpoint` writes (and
//!   0.6.0 wrote), so an older index loads as before.
//! - Blob key codes are unique among blobs; an order may use the same code.
//!
//! Clean-room: written from docs/PLAN.md and the in-repo code only.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use fx_index::{Index, IndexParts};
use fx_model::{Entry, EntryFlags, EntryKind, FileKey, ResumeCursor, VolumeId};
use fx_store::layout::{
    COLUMN_CHECKSUM_FIELD, COLUMN_KEY_FIELD, COLUMN_KIND_FIELD, COLUMN_OFFSET_FIELD,
    COLUMN_RECORD_SIZE, CREATED_OFFSET, FIXED_HEADER_SIZE, HEADER_CHECKSUM_OFFSET,
    HEADER_LEN_OFFSET, KIND_BLOB, REQUIRED_COLUMNS, VOLUME_COUNT_OFFSET, VOLUME_RECORD_SIZE,
    header_checksum,
};
use fx_store::{
    Column, LoadError, MappedIndex, SaveInput, StoreError, write_checkpoint,
    write_checkpoint_with_blobs,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "fx-store-blobs-{tag}-{}-{n}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        TempDir(dir)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const VOL: VolumeId = VolumeId(3);

fn entry(n: u64, parent: Option<u64>, name: &str, kind: EntryKind) -> Entry {
    Entry {
        key: FileKey::new(VOL, n),
        parent: parent.map(|p| FileKey::new(VOL, p)),
        name: name.to_string(),
        kind,
        flags: EntryFlags::empty(),
        size: n,
        modified: 1_700_000_000,
        created: 1_600_000_000,
    }
}

fn parts() -> IndexParts {
    let mut index = Index::new();
    index
        .upsert(entry(1, None, "root", EntryKind::Dir))
        .expect("insert");
    for i in 0..5 {
        index
            .upsert(entry(10 + i, Some(1), &format!("f{i}"), EntryKind::File))
            .expect("insert");
    }
    index.snapshot().to_parts()
}

fn live_ids(p: &IndexParts) -> Vec<u32> {
    (0..p.id_bound() as u32)
        .filter(|&i| p.is_live(i as usize))
        .collect()
}

fn vols() -> Vec<(VolumeId, ResumeCursor)> {
    vec![(VOL, ResumeCursor::None { snapshot_epoch: 9 })]
}

fn input<'a>(
    p: &'a IndexParts,
    vols: &'a [(VolumeId, ResumeCursor)],
    orders: &'a [(u8, &'a [u32])],
) -> SaveInput<'a> {
    SaveInput {
        parts: p,
        volumes: vols,
        orders,
        clean_shutdown: true,
    }
}

const RULES: u8 = 1;
const PRUNED: u8 = 2;

#[test]
fn blobs_round_trip_next_to_the_orders() {
    let dir = TempDir::new("round-trip");
    let path = dir.file("index.fxs");
    let p = parts();
    let vols = vols();
    let order = live_ids(&p);
    let orders = [(RULES, order.as_slice())];
    let rules = b"FXR1 some rules".to_vec();
    let pruned = vec![7u8; 1000];
    write_checkpoint_with_blobs(
        &path,
        &input(&p, &vols, &orders),
        &[(RULES, &rules), (PRUNED, &pruned)],
    )
    .expect("write");

    let m = MappedIndex::open(&path).expect("open");
    m.verify_checksums().expect("checksums");
    assert_eq!(m.blob(RULES), Some(rules.as_slice()));
    assert_eq!(m.blob(PRUNED), Some(pruned.as_slice()));
    assert_eq!(m.blob(9), None);
    // Blobs are not orders: an order may share a blob's key code.
    assert_eq!(m.orders().len(), 1);
    assert_eq!(m.order(RULES), Some(order.as_slice()));
    assert_eq!(m.order(PRUNED), None);
    assert_eq!(m.to_parts(), p);
    assert!(
        m.column_ranges()
            .iter()
            .any(|(c, _)| *c == Column::Blob(PRUNED))
    );
}

#[test]
fn an_empty_blob_is_still_there() {
    let dir = TempDir::new("empty");
    let path = dir.file("index.fxs");
    let p = parts();
    let vols = vols();
    write_checkpoint_with_blobs(&path, &input(&p, &vols, &[]), &[(RULES, &[])]).expect("write");
    let m = MappedIndex::open(&path).expect("open");
    m.verify_checksums().expect("checksums");
    assert_eq!(m.blob(RULES), Some(&[][..]));
}

#[test]
fn without_blobs_the_file_is_the_one_write_checkpoint_writes() {
    let dir = TempDir::new("same");
    let a = dir.file("a.fxs");
    let b = dir.file("b.fxs");
    let p = parts();
    let vols = vols();
    let order = live_ids(&p);
    let orders = [(4u8, order.as_slice())];
    write_checkpoint(&a, &input(&p, &vols, &orders)).expect("write a");
    write_checkpoint_with_blobs(&b, &input(&p, &vols, &orders), &[]).expect("write b");
    let mut a = fs::read(&a).expect("read a");
    let mut b = fs::read(&b).expect("read b");
    // Only the creation time (and so the header checksum) may differ.
    for bytes in [&mut a, &mut b] {
        bytes[CREATED_OFFSET..CREATED_OFFSET + 8].fill(0);
        bytes[HEADER_CHECKSUM_OFFSET..HEADER_CHECKSUM_OFFSET + 8].fill(0);
    }
    assert_eq!(a, b);
    let m = MappedIndex::open(dir.file("a.fxs")).expect("open");
    assert_eq!(m.blob(RULES), None);
}

#[test]
fn two_blobs_with_one_key_are_refused() {
    let dir = TempDir::new("dup");
    let path = dir.file("index.fxs");
    let p = parts();
    let vols = vols();
    let err = write_checkpoint_with_blobs(&path, &input(&p, &vols, &[]), &[(5, b"a"), (5, b"b")])
        .expect_err("duplicate blob key");
    assert!(
        matches!(err, StoreError::DuplicateBlob { key: 5 }),
        "{err:?}"
    );
    assert!(!path.exists(), "nothing is written");
}

fn get_u32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().expect("4 bytes"))
}

fn get_u64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().expect("8 bytes"))
}

/// Byte offset of column record `i`.
fn record(b: &[u8], i: usize) -> usize {
    let volumes = get_u32(b, VOLUME_COUNT_OFFSET) as usize;
    FIXED_HEADER_SIZE + volumes * VOLUME_RECORD_SIZE + i * COLUMN_RECORD_SIZE
}

fn reseal_header(b: &mut [u8]) {
    let header_len = get_u32(b, HEADER_LEN_OFFSET) as usize;
    let sum = header_checksum(&b[..header_len]);
    b[HEADER_CHECKSUM_OFFSET..HEADER_CHECKSUM_OFFSET + 8].copy_from_slice(&sum.to_le_bytes());
}

#[test]
fn a_damaged_blob_fails_its_checksum() {
    let dir = TempDir::new("damaged");
    let path = dir.file("index.fxs");
    let p = parts();
    let vols = vols();
    write_checkpoint_with_blobs(&path, &input(&p, &vols, &[]), &[(PRUNED, b"/Users/me/a/")])
        .expect("write");
    let mut b = fs::read(&path).expect("read");
    let rec = record(&b, REQUIRED_COLUMNS);
    assert_eq!(
        u16::from_le_bytes([b[rec + COLUMN_KIND_FIELD], b[rec + COLUMN_KIND_FIELD + 1]]),
        KIND_BLOB
    );
    let offset = get_u64(&b, rec + COLUMN_OFFSET_FIELD) as usize;
    b[offset] ^= 0x20;
    fs::write(&path, &b).expect("write");
    let m = MappedIndex::open(&path).expect("the header is intact");
    match m.verify_checksums() {
        Err(LoadError::ColumnChecksum { column }) => assert_eq!(column, Column::Blob(PRUNED)),
        other => panic!("expected a blob checksum error, got {other:?}"),
    }
}

#[test]
fn a_file_with_one_blob_key_twice_is_malformed() {
    let dir = TempDir::new("dup-load");
    let path = dir.file("index.fxs");
    let p = parts();
    let vols = vols();
    write_checkpoint_with_blobs(
        &path,
        &input(&p, &vols, &[]),
        &[(RULES, b"one"), (PRUNED, b"two")],
    )
    .expect("write");
    let mut b = fs::read(&path).expect("read");
    let rec = record(&b, REQUIRED_COLUMNS + 1);
    b[rec + COLUMN_KEY_FIELD] = RULES;
    // The column's own checksum is unchanged; only the table is patched.
    let _ = get_u64(&b, rec + COLUMN_CHECKSUM_FIELD);
    reseal_header(&mut b);
    fs::write(&path, &b).expect("write");
    match MappedIndex::open(&path) {
        Err(LoadError::Malformed { .. }) => {}
        other => panic!("expected Malformed, got {:?}", other.map(|_| ())),
    }
}
