//! Request-scoped snapshot of every document in `docs/`, loaded once and
//! mutated in memory (wiki/240-performance-design.md §4 P-M3). Handlers that
//! touch several documents within a single MCP call — `link_requirements_to_task`,
//! `unlink_requirements_from_task`, `propagate_dev_stage_for_task`
//! (`src/mcp/handlers/docs.rs`) — used to call `read_all_docs`/`find_doc_by_id`
//! once per document group and then re-read the whole corpus a second time to
//! recompute `_requirements_summary.json` (wiki/240 §3 C3/C4). A `DocSet`
//! loads the corpus exactly once, lets callers mutate documents by `id`
//! in-memory, and on [`DocSet::flush`] writes back only the documents that
//! were actually marked dirty — everything else in the request (including
//! the summary aggregation) reads from the same in-memory snapshot instead
//! of touching disk again.
//!
//! Kept deliberately small so the M1 work that follows this task
//! (wiki/220-vmodel-integration-design.md §2.4 — `sync_layer_items` riding on
//! `doc_save`/`doc_update_section`) has a stable place to hang additional
//! post-mutation passes (layer sync, trace derivation) without re-loading
//! the corpus itself: `iter()`/`docs()` expose the loaded snapshot, and
//! `get_mut`/`mark_dirty` are the two primitives any such pass would also
//! need.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::Result;

use super::{
    doc_body_path, list_doc_slugs, read_doc_with_stamp, write_doc, DocCacheStamp, DocMetadata,
    LegacyDocs, UnreadableDoc,
};

/// `(len, mtime_ns)` snapshot of one document's `_doc.<slug>.md` file at the
/// time [`DocSet::load`] read it — the optimistic-lock fingerprint P-M7
/// (wiki/240-performance-design.md §4, NFR-007) compares against right
/// before writing it back. `None` means the file did not exist at load time
/// (should not happen for anything already in the loaded set, but kept
/// `Option` so a missing/removed file at flush time is a comparable "not the
/// same as before" state rather than a special case).
type Fingerprint = Option<(u64, u64)>;

fn stat_fingerprint(path: &Path) -> Result<Fingerprint> {
    match std::fs::metadata(path) {
        Ok(meta) => {
            // `0` here (platform doesn't report mtime at all, or reports one
            // before the Unix epoch — both practically never happen on a
            // real filesystem) is a safe default *for this specific use*:
            // both the load-time and flush-time calls degrade to the same
            // constant, so the `(len, mtime_ns)` comparison below still
            // correctly detects a length change and simply loses precision
            // on mtime-only changes, rather than making `flush()` fail
            // outright on such a platform. This is not the same tradeoff as
            // `compute_derived_inputs`'s `mtime_ns` (wiki/220 §4.3's
            // `inputs.docs_max_mtime_ns`), which *is* serialized out to an
            // external reader and bails loudly on the same failure instead.
            let mtime_ns = meta
                .modified()
                .map(|m| {
                    m.duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos() as u64
                })
                .unwrap_or(0);
            Ok(Some((meta.len(), mtime_ns)))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Returned by [`DocSet::flush`] when one or more dirty documents' files
/// changed on disk since [`DocSet::load`] — some other process (an external
/// MCP server sharing this `.handoff/`, the VSCode writer, a hand edit)
/// wrote to the same file in between. Flushing anyway would silently
/// discard that other write, so `flush()` refuses instead: it writes none
/// of the conflicting documents and reports every conflicting `id` here so
/// a caller can reload and retry (see [`load_mutate_flush_with_retry`])
/// rather than the conflict being swallowed into "just overwrite it".
#[derive(Debug)]
pub struct DocSetConflict {
    pub doc_ids: Vec<String>,
}

impl fmt::Display for DocSetConflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "document(s) changed on disk since this DocSet was loaded, refusing to overwrite: {}",
            self.doc_ids.join(", ")
        )
    }
}

impl std::error::Error for DocSetConflict {}

/// A snapshot of every document in `docs/`, loaded once via [`DocSet::load`].
/// Documents are looked up by their stable `id` (not file-naming `slug`) in
/// O(1) via an in-memory index built at load time, so callers that resolve a
/// batch of `id`s up front (e.g. `resolve_stable_ids`) never need to fall
/// back to a per-lookup full-corpus scan (`find_doc_by_id`).
#[derive(Clone)]
pub struct DocSet {
    handoff_dir: PathBuf,
    docs: Vec<DocMetadata>,
    index_by_id: HashMap<String, usize>,
    dirty: HashSet<String>,
    /// Optimistic-lock fingerprints (P-M7), keyed by `slug` (the file: two
    /// files may carry the same `id`), captured at `load()` and refreshed after
    /// each successful `flush()` write.
    snapshot: HashMap<String, Fingerprint>,
    /// Documents whose frontmatter failed to parse during `load()` (FR-804,
    /// E11, wiki/260-vmodel-m2-design.md §4.12) — reported via
    /// [`DocSet::unreadable`] instead of silently vanishing from the
    /// snapshot, same policy [`super::read_all_docs_with_unreadable`]
    /// applies at the plain-function level.
    unreadable: Vec<UnreadableDoc>,
    /// The slugs listed at `load()`, to notice documents added or removed.
    slugs: Vec<String>,
}

/// Converts the pre-read stamp [`read_doc_with_stamp`] captured for one
/// document into this module's own `Fingerprint` shape — same `(len,
/// mtime_ns)` pair `stat_fingerprint` produces, just sourced from the stamp
/// taken at read time instead of a `stat` taken afterward (S2, t360.43). The
/// `u128 -> u64` nanosecond truncation matches [`stat_fingerprint`]'s own
/// (both values only ever feed an equality comparison against another value
/// produced the same way, so a lossy-but-consistent narrowing is harmless —
/// see [`Fingerprint`]'s doc comment).
fn stamp_from_cache(stamp: Option<DocCacheStamp>) -> Fingerprint {
    stamp.map(|s| (s.len, s.mtime_ns as u64))
}

impl DocSet {
    /// Loads every document in `docs/` exactly once for the lifetime of this
    /// `DocSet`. Unlike a plain `read_all_docs` followed by a separate
    /// per-document `stat` pass (the pre-t360.43 shape of this function),
    /// each document's optimistic-lock snapshot here is the *pre-read* stamp
    /// [`read_doc_with_stamp`] already captures for its own process cache —
    /// see that function's doc comment for the lost-update this closes: a
    /// `stat` taken only after the *entire* corpus has been read can land
    /// after an external write to a document read early in this loop,
    /// silently baking that write into "what `load()` saw" even though the
    /// in-memory `DocMetadata` for it is unaffected.
    pub fn load(handoff_dir: &Path) -> Result<Self> {
        Self::load_with(handoff_dir, LegacyDocs::Migrate)
    }

    /// [`DocSet::load`] that changes nothing on disk: an old-format document
    /// is read as it is instead of being migrated. For previews; the set is
    /// not meant to be flushed.
    pub fn load_without_migration(handoff_dir: &Path) -> Result<Self> {
        Self::load_with(handoff_dir, LegacyDocs::ReadOnly)
    }

    fn load_with(handoff_dir: &Path, legacy: LegacyDocs) -> Result<Self> {
        #[cfg(test)]
        io_counts::record(handoff_dir, |c| {
            c.loads += 1;
            c.corpus_reads += 1;
        });
        let mut docs = Vec::new();
        let mut snapshot = HashMap::new();
        let mut unreadable = Vec::new();
        let slugs = list_doc_slugs(handoff_dir)?;
        for slug in slugs.iter().cloned() {
            #[cfg(test)]
            test_hooks::run_load_hook(&slug);
            match read_doc_with_stamp(handoff_dir, &slug, legacy) {
                Ok(Some((doc, stamp))) => {
                    snapshot.insert(doc.slug.clone(), stamp_from_cache(stamp));
                    docs.push(doc);
                }
                Ok(None) => {}
                // Corrupt frontmatter / failed migration: `load()` must not
                // fail the whole request over one bad document, but (FR-804,
                // E11) it must not vanish without a trace either — recorded
                // in `unreadable` (see `DocSet::unreadable`) rather than
                // dropped outright.
                Err(e) => unreadable.push(super::describe_unreadable(slug, &e)),
            }
        }
        let index_by_id = docs
            .iter()
            .enumerate()
            .map(|(i, d)| (d.id.clone(), i))
            .collect();
        Ok(Self {
            handoff_dir: handoff_dir.to_path_buf(),
            docs,
            index_by_id,
            dirty: HashSet::new(),
            snapshot,
            unreadable,
            slugs,
        })
    }

    /// Whether the files on disk are still the ones this set was loaded from
    /// (or last flushed), including the documents it did not change. A value
    /// recomputed from a set that is no longer current may be stale even when
    /// it leaves nothing to write.
    pub fn is_current(&self) -> Result<bool> {
        if list_doc_slugs(&self.handoff_dir)? != self.slugs {
            return Ok(false);
        }
        for doc in &self.docs {
            let current = stat_fingerprint(&doc_body_path(&self.handoff_dir, &doc.slug))?;
            if self.snapshot.get(&doc.slug) != Some(&current) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Brings the set up to date with one document the caller has written or
    /// deleted since the load. Only that file is read; changes to it that
    /// were not flushed are dropped.
    pub fn reread(&mut self, slug: &str) -> Result<()> {
        // The order of `list_doc_slugs`: by file name.
        let file_name = |slug: &str| format!("_doc.{slug}.md");
        let name = file_name(slug);
        self.slugs = list_doc_slugs(&self.handoff_dir)?;
        for doc in self.docs.iter().filter(|d| d.slug == slug) {
            self.dirty.remove(&doc.id);
        }
        self.docs.retain(|d| d.slug != slug);
        self.unreadable.retain(|u| u.slug != slug);
        self.snapshot.remove(slug);
        match read_doc_with_stamp(&self.handoff_dir, slug, LegacyDocs::Migrate) {
            Ok(Some((doc, stamp))) => {
                self.snapshot
                    .insert(doc.slug.clone(), stamp_from_cache(stamp));
                let at = self.docs.partition_point(|d| file_name(&d.slug) < name);
                self.docs.insert(at, doc);
            }
            Ok(None) => {}
            Err(e) => {
                let at = self
                    .unreadable
                    .partition_point(|u| file_name(&u.slug) < name);
                let broken = super::describe_unreadable(slug.to_string(), &e);
                self.unreadable.insert(at, broken);
            }
        }
        self.index_by_id = self
            .docs
            .iter()
            .enumerate()
            .map(|(i, d)| (d.id.clone(), i))
            .collect();
        Ok(())
    }

    /// Documents whose frontmatter failed to parse when this `DocSet` was
    /// loaded (FR-804, E11) — empty in the overwhelmingly common case of a
    /// fully-parseable corpus.
    pub fn unreadable(&self) -> &[UnreadableDoc] {
        &self.unreadable
    }

    /// Read-only lookup by stable `id` — O(1), no scan.
    pub fn get(&self, id: &str) -> Option<&DocMetadata> {
        self.index_by_id.get(id).map(|&i| &self.docs[i])
    }

    /// Mutable lookup by stable `id` — O(1), no scan. Does **not** mark the
    /// document dirty by itself (a caller that ends up not changing
    /// anything through the reference should not force a write) — call
    /// [`DocSet::mark_dirty`] once a real change has been made.
    pub fn get_mut(&mut self, id: &str) -> Option<&mut DocMetadata> {
        let &i = self.index_by_id.get(id)?;
        Some(&mut self.docs[i])
    }

    /// Marks `id` as changed since load (or the last [`DocSet::flush`]) —
    /// `flush()` will write it back. A no-op if `id` isn't in the set.
    pub fn mark_dirty(&mut self, id: &str) {
        if self.index_by_id.contains_key(id) {
            self.dirty.insert(id.to_string());
        }
    }

    /// Iterates every loaded document (post-mutation, if any `get_mut` calls
    /// happened first) — the in-memory equivalent of `read_all_docs`, used
    /// e.g. to recompute `_requirements_summary.json` from this same
    /// snapshot instead of re-reading the corpus.
    pub fn iter(&self) -> impl Iterator<Item = &DocMetadata> {
        self.docs.iter()
    }

    /// The full loaded/mutated document slice.
    pub fn docs(&self) -> &[DocMetadata] {
        &self.docs
    }

    /// Writes back every document marked dirty since load (or the last
    /// flush) via `write_doc`, then clears the dirty set. Documents never
    /// marked dirty are never written — the whole point of P-M3 ("変更され
    /// た文書だけを書く").
    ///
    /// P-M7 (wiki/240 §4, NFR-007): before writing anything, re-stats every
    /// dirty document's file and compares against the fingerprint recorded
    /// at `load()` (or the previous `flush()`). Any mismatch means another
    /// process wrote that file in between — `flush()` writes **none** of
    /// the dirty documents in that case (not just skips the conflicting
    /// one, so a caller retrying the whole mutation against a freshly
    /// reloaded `DocSet` never has to reason about a partially-applied
    /// previous attempt) and returns [`DocSetConflict`] instead of silently
    /// overwriting the other write.
    pub fn flush(&mut self) -> Result<()> {
        if self.dirty.is_empty() {
            return Ok(());
        }

        let mut conflicts = Vec::new();
        for id in &self.dirty {
            let Some(&i) = self.index_by_id.get(id) else {
                continue;
            };
            let current = stat_fingerprint(&doc_body_path(&self.handoff_dir, &self.docs[i].slug))?;
            if self.snapshot.get(&self.docs[i].slug) != Some(&current) {
                conflicts.push(id.clone());
            }
        }
        if !conflicts.is_empty() {
            conflicts.sort();
            return Err(DocSetConflict { doc_ids: conflicts }.into());
        }

        #[cfg(test)]
        io_counts::record(&self.handoff_dir, |c| c.writing_flushes += 1);

        for id in std::mem::take(&mut self.dirty) {
            if let Some(&i) = self.index_by_id.get(&id) {
                write_doc(&self.handoff_dir, &self.docs[i])?;
                let fp = stat_fingerprint(&doc_body_path(&self.handoff_dir, &self.docs[i].slug))?;
                self.snapshot.insert(self.docs[i].slug.clone(), fp);
            }
        }
        Ok(())
    }
}

/// Maximum number of reload-and-retry attempts [`load_mutate_flush_with_retry`]
/// makes after a [`DocSetConflict`] before giving up and returning the
/// conflict to the caller as an error — retries are for the ordinary case of
/// racing one other concurrent writer, not an unbounded spin under sustained
/// contention (P-M7, NFR-007: bounded, fails loudly rather than looping
/// forever or silently dropping a change).
pub(crate) const DOC_SET_MAX_RETRIES: u32 = 3;

/// Loads a fresh [`DocSet`], runs `mutate` against it, and flushes — retrying
/// the *entire* load/mutate/flush cycle from a freshly reloaded `DocSet` up
/// to [`DOC_SET_MAX_RETRIES`] times when `flush()` reports a
/// [`DocSetConflict`] (P-M7, wiki/240 §4). `mutate` must derive its changes
/// only from the `DocSet` it is given (plus whatever inputs the caller
/// closes over) — never from state left over by a previous attempt — so that
/// re-running it against the post-conflict on-disk state is a correct
/// "reapply", not a re-application of stale reads. This is what
/// `link_requirements_to_task`/`unlink_requirements_from_task`/
/// `propagate_dev_stage_for_task` (`src/mcp/handlers/docs.rs`) use for their
/// document read-modify-write (wiki/240 §3 C9: "link/unlink/propagate の文書
/// RMW には楽観ロックがない").
///
/// Exhausting the retry budget returns the last [`DocSetConflict`] as an
/// error rather than silently giving up — a caller must not treat an
/// unresolved conflict as success.
pub fn load_mutate_flush_with_retry<F, T>(handoff_dir: &Path, mutate: F) -> Result<(DocSet, T)>
where
    F: FnMut(&mut DocSet) -> Result<T>,
{
    mutate_flush_with_retry(handoff_dir, None, mutate)
}

/// [`load_mutate_flush_with_retry`] whose first attempt uses `loaded`, a
/// `DocSet` the caller read and decided from while holding the document lock.
pub fn mutate_flush_with_retry<F, T>(
    handoff_dir: &Path,
    mut loaded: Option<DocSet>,
    mut mutate: F,
) -> Result<(DocSet, T)>
where
    F: FnMut(&mut DocSet) -> Result<T>,
{
    let _lock = super::lock_documents(handoff_dir)?;
    let mut attempt = 0u32;
    loop {
        let mut doc_set = match loaded.take() {
            Some(doc_set) => doc_set,
            None => DocSet::load(handoff_dir)?,
        };
        let out = mutate(&mut doc_set)?;
        match doc_set.flush() {
            Ok(()) => return Ok((doc_set, out)),
            Err(e) => {
                let is_conflict = e.downcast_ref::<DocSetConflict>().is_some();
                if is_conflict && attempt < DOC_SET_MAX_RETRIES {
                    attempt += 1;
                    continue;
                }
                return Err(e);
            }
        }
    }
}

/// Test-only per-project counters of [`DocSet::load`] calls, of
/// [`DocSet::flush`] calls that wrote something and of every read of the whole
/// corpus, so a test can assert that one operation reads and writes it once.
#[cfg(test)]
pub(crate) mod io_counts {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, OnceLock};

    #[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
    pub(crate) struct DocSetIo {
        pub(crate) loads: usize,
        pub(crate) writing_flushes: usize,
        /// Reads of every document: [`super::DocSet::load`] and the
        /// `read_all_docs` family alike.
        pub(crate) corpus_reads: usize,
    }

    static COUNTS: OnceLock<Mutex<HashMap<PathBuf, DocSetIo>>> = OnceLock::new();

    fn counts() -> &'static Mutex<HashMap<PathBuf, DocSetIo>> {
        COUNTS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub(crate) fn record(handoff_dir: &Path, add: impl FnOnce(&mut DocSetIo)) {
        let mut counts = counts().lock().expect("doc set io counts poisoned");
        add(counts.entry(handoff_dir.to_path_buf()).or_default());
    }

    pub(crate) fn of(handoff_dir: &Path) -> DocSetIo {
        counts()
            .lock()
            .expect("doc set io counts poisoned")
            .get(handoff_dir)
            .copied()
            .unwrap_or_default()
    }
}

/// Test-only injection point for [`DocSet::load`]'s per-slug loop (S2,
/// t360.43): lets a test deterministically race an external write against a
/// specific point in `load()`'s scan — e.g. "after slug `a` has already been
/// read/stamped, but before the whole corpus scan (and thus `load()` itself)
/// has returned" — without a sleep-based timing guess or spawning a real
/// thread. Mirrors this crate's existing `#[cfg(test)]` static-hook
/// instrumentation (e.g. `HASH_COMPUTE_COUNTS` in `storage::docs`) rather
/// than adding a production-facing callback parameter to `load()` itself.
#[cfg(test)]
mod test_hooks {
    use std::sync::Mutex;

    type Hook = Box<dyn Fn(&str) + Send>;

    static HOOK: Mutex<Option<Hook>> = Mutex::new(None);

    pub(super) fn run_load_hook(slug: &str) {
        if let Some(f) = HOOK.lock().expect("docset load hook poisoned").as_ref() {
            f(slug);
        }
    }

    /// Registers `hook`, to be called with each slug `DocSet::load` is about
    /// to read, in scan order. A test must pair this with [`clear`] (ideally
    /// via a `Drop` guard or explicit call right after `load()` returns) so
    /// the hook never leaks into an unrelated later test sharing this
    /// process — this module has no per-test isolation of its own.
    pub(super) fn set(hook: impl Fn(&str) + Send + 'static) {
        *HOOK.lock().expect("docset load hook poisoned") = Some(Box::new(hook));
    }

    pub(super) fn clear() {
        *HOOK.lock().expect("docset load hook poisoned") = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::docs::{ensure_docs_dir, read_doc, write_doc as storage_write_doc};
    use tempfile::TempDir;

    fn handoff(tmp: &TempDir) -> PathBuf {
        let dir = tmp.path().join(".handoff");
        ensure_docs_dir(&dir).unwrap();
        dir
    }

    fn sample_doc(id: &str, slug: &str) -> DocMetadata {
        DocMetadata::new(
            id.to_string(),
            slug.to_string(),
            "DocSet test doc".to_string(),
            "note".to_string(),
            "2026-09-26T00:00:00Z".to_string(),
        )
    }

    #[test]
    fn load_indexes_every_document_by_id() {
        let tmp = TempDir::new().unwrap();
        let h = handoff(&tmp);
        storage_write_doc(&h, &sample_doc("doc-1", "one")).unwrap();
        storage_write_doc(&h, &sample_doc("doc-2", "two")).unwrap();

        let set = DocSet::load(&h).unwrap();
        assert_eq!(set.get("doc-1").unwrap().slug, "one");
        assert_eq!(set.get("doc-2").unwrap().slug, "two");
        assert!(set.get("doc-nope").is_none());
    }

    #[test]
    fn flush_writes_only_dirty_documents() {
        let tmp = TempDir::new().unwrap();
        let h = handoff(&tmp);
        storage_write_doc(&h, &sample_doc("doc-1", "one")).unwrap();
        storage_write_doc(&h, &sample_doc("doc-2", "two")).unwrap();

        let mut set = DocSet::load(&h).unwrap();
        set.get_mut("doc-1")
            .unwrap()
            .tags
            .push("touched".to_string());
        set.mark_dirty("doc-1");
        // doc-2 is mutated in memory but never marked dirty — flush() must
        // not write it. The in-memory change is what makes a regression
        // observable: if flush() rewrote every loaded document, this tag
        // would reach disk (an unchanged in-memory copy would be written
        // back byte-identical and the assertion below could not tell).
        set.get_mut("doc-2")
            .unwrap()
            .tags
            .push("not-persisted".to_string());
        set.flush().unwrap();

        let one = read_doc(&h, "one").unwrap().unwrap();
        assert_eq!(one.tags, vec!["touched".to_string()]);
        let two = read_doc(&h, "two").unwrap().unwrap();
        assert!(
            two.tags.is_empty(),
            "doc-2 was never marked dirty, must not have been rewritten with stale in-memory state"
        );
    }

    /// FR-804/E11 (wiki/260-vmodel-m2-design.md §4.12): `DocSet::load` must
    /// report a document whose frontmatter fails to parse via `unreadable()`
    /// instead of silently omitting it from the loaded snapshot with no
    /// trace at all.
    #[test]
    fn load_reports_unreadable_documents_without_dropping_the_rest() {
        let tmp = TempDir::new().unwrap();
        let h = handoff(&tmp);
        storage_write_doc(&h, &sample_doc("doc-good", "good")).unwrap();
        std::fs::write(
            h.join("docs").join("_doc.bad.md"),
            "---\nid: doc-bad\ntitle: T\ndoc_type: spec\nscope_paths:\n[]\n\
             created_at: 2026-01-01T00:00:00Z\nupdated_at: 2026-01-01T00:00:00Z\n---\nbody\n",
        )
        .unwrap();

        let set = DocSet::load(&h).unwrap();
        assert_eq!(set.get("doc-good").unwrap().slug, "good");
        assert_eq!(set.unreadable().len(), 1);
        assert_eq!(set.unreadable()[0].slug, "bad");
        assert!(set.unreadable()[0].line.is_some());
    }

    #[test]
    fn is_current_until_a_document_is_written_or_added_by_someone_else() {
        let tmp = TempDir::new().unwrap();
        let h = handoff(&tmp);
        storage_write_doc(&h, &sample_doc("doc-1", "one")).unwrap();

        let mut set = DocSet::load(&h).unwrap();
        assert!(set.is_current().unwrap());
        set.get_mut("doc-1").unwrap().tags.push("mine".to_string());
        set.mark_dirty("doc-1");
        set.flush().unwrap();
        assert!(set.is_current().unwrap(), "its own flush keeps it current");

        storage_write_doc(&h, &sample_doc("doc-1", "one")).unwrap();
        assert!(!set.is_current().unwrap(), "a changed document");

        let set = DocSet::load(&h).unwrap();
        storage_write_doc(&h, &sample_doc("doc-2", "two")).unwrap();
        assert!(!set.is_current().unwrap(), "an added document");
    }

    #[test]
    fn two_files_sharing_a_document_id_are_still_current_after_load() {
        let tmp = TempDir::new().unwrap();
        let h = handoff(&tmp);
        storage_write_doc(&h, &sample_doc("doc-1", "one")).unwrap();
        let mut copy = sample_doc("doc-1", "one-copy");
        copy.tags
            .push("so the two files differ in size".to_string());
        storage_write_doc(&h, &copy).unwrap();

        assert!(DocSet::load(&h).unwrap().is_current().unwrap());
    }

    #[test]
    fn mark_dirty_on_unknown_id_is_a_no_op() {
        let tmp = TempDir::new().unwrap();
        let h = handoff(&tmp);
        let mut set = DocSet::load(&h).unwrap();
        set.mark_dirty("doc-does-not-exist");
        // Must not panic and flush() must not error.
        set.flush().unwrap();
    }

    /// P-M7 (wiki/240-performance-design.md §4, NFR-007): a document `flush`
    /// must not blindly overwrite a file another process (e.g. the VSCode
    /// writer) modified after this `DocSet` was loaded — that would silently
    /// discard the other writer's change. `flush()` re-stats each dirty
    /// document's file right before writing and refuses (returns a
    /// [`DocSetConflict`], not a generic error swallowed into a default) if
    /// its `(len, mtime_ns)` no longer matches what was recorded at `load`
    /// time.
    #[test]
    fn flush_detects_conflicting_external_write_and_does_not_overwrite_it() {
        let tmp = TempDir::new().unwrap();
        let h = handoff(&tmp);
        storage_write_doc(&h, &sample_doc("doc-1", "one")).unwrap();

        let mut set = DocSet::load(&h).unwrap();
        set.get_mut("doc-1")
            .unwrap()
            .tags
            .push("from-docset".to_string());
        set.mark_dirty("doc-1");

        // Simulate a concurrent external writer (e.g. VSCode) touching the
        // same file after `load()` but before this `flush()`.
        std::thread::sleep(std::time::Duration::from_millis(5));
        let mut external = sample_doc("doc-1", "one");
        external.tags.push("from-external-writer".to_string());
        storage_write_doc(&h, &external).unwrap();

        let err = set
            .flush()
            .expect_err("a conflicting external write must be reported, not silently overwritten");
        let conflict = err
            .downcast_ref::<DocSetConflict>()
            .expect("flush() must return a DocSetConflict, not a generic error");
        assert_eq!(conflict.doc_ids, vec!["doc-1".to_string()]);

        let on_disk = read_doc(&h, "one").unwrap().unwrap();
        assert_eq!(
            on_disk.tags,
            vec!["from-external-writer".to_string()],
            "the external writer's content must survive untouched"
        );
    }

    /// `load_mutate_flush_with_retry` (P-M7): on a detected conflict, it
    /// reloads a fresh `DocSet` and re-runs the mutation closure against the
    /// post-conflict state, so neither side's change is lost — the retry
    /// finishes successfully instead of surfacing the conflict to the
    /// caller.
    #[test]
    fn load_mutate_flush_with_retry_recovers_from_one_external_write_without_losing_either_change()
    {
        let tmp = TempDir::new().unwrap();
        let h = handoff(&tmp);
        storage_write_doc(&h, &sample_doc("doc-1", "one")).unwrap();

        let mut attempts = 0u32;
        let (doc_set, ()) = load_mutate_flush_with_retry(&h, |set| {
            attempts += 1;
            set.get_mut("doc-1")
                .unwrap()
                .tags
                .push("from-docset".to_string());
            set.mark_dirty("doc-1");

            // Only on the *first* attempt, race in an external write after
            // this closure already read/mutated its own in-memory copy but
            // before `flush()` re-stats the file — deterministic (no sleep
            // races): the closure itself is the injection point.
            if attempts == 1 {
                let mut external = sample_doc("doc-1", "one");
                external.tags.push("from-external-writer".to_string());
                storage_write_doc(&h, &external).unwrap();
            }
            Ok(())
        })
        .unwrap();

        assert_eq!(attempts, 2, "must retry exactly once after the conflict");
        let on_disk = read_doc(&h, "one").unwrap().unwrap();
        assert_eq!(
            on_disk.tags,
            vec![
                "from-external-writer".to_string(),
                "from-docset".to_string()
            ],
            "retry must preserve the external writer's change AND apply ours"
        );
        assert!(doc_set
            .get("doc-1")
            .unwrap()
            .tags
            .contains(&"from-docset".to_string()));
    }

    /// S2 (t360.43, review round finding): `DocSet::load`'s optimistic-lock
    /// snapshot for each document must be the stamp taken at *that
    /// document's own* pre-read moment, not a `stat` taken only after the
    /// entire corpus has already been read. `load()` reads slugs in sorted
    /// order (`"a"` before `"z"`), so the injected hook fires right after
    /// `"a"` has already been read/stamped but *while `load()` is still
    /// running* (about to process `"z"`) — an external write landing here is
    /// exactly the race a post-corpus-read `stat` would silently absorb into
    /// `"a"`'s snapshot, masking the very external write `flush()` exists to
    /// detect (a lost update, not merely a stale read).
    #[test]
    fn load_snapshots_each_document_at_its_own_pre_read_stamp_not_after_the_whole_corpus_scan() {
        let tmp = TempDir::new().unwrap();
        let h = handoff(&tmp);
        storage_write_doc(&h, &sample_doc("doc-a", "a")).unwrap();
        storage_write_doc(&h, &sample_doc("doc-z", "z")).unwrap();

        let h_for_hook = h.clone();
        test_hooks::set(move |slug| {
            if slug == "z" {
                // "a" (sorted first) has already been read/stamped by this
                // point in `load()`'s scan; race in an external write to it
                // now, before `load()` itself returns.
                let mut external = sample_doc("doc-a", "a");
                external
                    .tags
                    .push("from-external-writer-mid-load".to_string());
                storage_write_doc(&h_for_hook, &external).unwrap();
            }
        });
        let loaded = DocSet::load(&h);
        test_hooks::clear();
        let mut set = loaded.unwrap();

        // `load()` must not have observed the mid-scan external write in its
        // own in-memory copy — it was read before that write happened.
        assert!(
            set.get("doc-a").unwrap().tags.is_empty(),
            "load()'s in-memory doc-a must be the pre-race content"
        );

        // An unrelated in-memory change to doc-a, then flush(): a snapshot
        // taken only after the whole corpus scan finished would already
        // match the external writer's on-disk state here (nothing changed
        // between that stat and this flush), so flush() would silently
        // overwrite the external write. The per-document pre-read stamp
        // must instead still show a mismatch.
        set.get_mut("doc-a")
            .unwrap()
            .tags
            .push("from-docset".to_string());
        set.mark_dirty("doc-a");
        let err = set.flush().expect_err(
            "a pre-read (not post-corpus-scan) snapshot must detect the write that landed \
             during load(), not just ones after load() returned",
        );
        let conflict = err
            .downcast_ref::<DocSetConflict>()
            .expect("flush() must report a DocSetConflict, not silently overwrite");
        assert_eq!(conflict.doc_ids, vec!["doc-a".to_string()]);

        let on_disk = read_doc(&h, "a").unwrap().unwrap();
        assert_eq!(
            on_disk.tags,
            vec!["from-external-writer-mid-load".to_string()],
            "the external writer's mid-load change must survive untouched"
        );
    }
}
