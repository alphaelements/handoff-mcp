//! Per-document search index of `doc_query`, kept in memory and on disk.
//!
//! Everything `doc_query` derives from a section is a pure function of the
//! section and its document's title and tags: the content hash, the weighted
//! BM25 tokens and the semantic embedding. Together they cost around 1.5 s of
//! CPU time per MB of documents. Keeping them only in memory meant paying for
//! the whole corpus in the first query of every process, and again after any
//! edit, which exceeds the 30 s a hook may take once a project holds a few MB.
//!
//! So each document gets one file,
//! `.handoff/docs/index_cache/<engine>/_doc.<slug>.idx`, whose entries are addressed by a SHA-256 key of their inputs. A stale entry
//! is therefore never used: an edited section simply has another key, and only
//! that section is computed again. The files are a cache in the strict sense:
//! a missing, damaged or foreign one is recomputed, and one that cannot be
//! written costs time, not correctness.
//!
//! Documents are computed on a few background threads, each saved as soon as it
//! is done. The MCP server waits for them no longer than its response budget
//! ([`set_query_limits`]) and answers from the documents that are ready;
//! the threads carry on, so the next query finds more.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use anyhow::Result;
use lexsim::WeightedToken;
use sha2::{Digest, Sha256};

use crate::semantic::semantic_model;
use crate::storage::docs::model::DocMetadata;
use crate::storage::docs::reassemble::extract_section_trusted;
use crate::storage::docs::split::{compose_doc_hash, hash_section_body, split};
use crate::storage::docs::{docs_dir, list_doc_slugs, read_doc_with_body};
use crate::storage::gitignore::{ensure_gitignore_entry, DOCS_INDEX_CACHE};

/// Minimum number of prose tokens ([`body_prose_token_count`]) a fragment needs
/// to be **eligible** for semantic ranking at all.
///
/// A floor on the semantic score alone cannot separate signal from noise on a
/// realistic corpus: against a copy of this repository's own documents, wholly
/// unrelated queries ("レシピ: カレーの作り方") each returned fragments scoring
/// above the floor, and every one of them was a preamble with an empty body or
/// a section consisting of its own heading. Neither carries content to be
/// semantically *about*. `5` excludes both shapes while sitting well below the
/// shortest genuine cross-lingual fixture (~19 tokens).
///
/// An ineligible fragment gets no embedding, which ranks as cosine 0: no bonus,
/// whatever the query.
pub(crate) const DOC_SEMANTIC_PROSE_MIN_TOKENS: usize = 5;

/// Bump when the file layout or the way an entry is derived changes.
const FORMAT_VERSION: u32 = 1;
const MAGIC: &[u8; 4] = b"HDIX";
const FILE_PREFIX: &str = "_doc.";
const FILE_SUFFIX: &str = ".idx";
/// The `lexsim` release this crate is developed with (a test compares it with
/// `Cargo.lock`), so that an update retires the index files.
const LEXSIM_VERSION: &str = "0.8.0";
/// Files of other engines, and temporary files, are removed at this age.
const OTHER_ENGINE_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const TEMP_FILE_MAX_AGE: Duration = Duration::from_secs(60 * 60);
const DIGEST_LEN: usize = 16;

/// Threads reading documents and index files (I/O bound).
const MAX_READERS: usize = 8;
/// Threads computing entries. Bounded so that indexing does not take over a
/// machine that is busy with something else.
const MAX_BUILDERS: usize = 6;
/// How often one call hands the same document to a builder. More than once is
/// needed when a build that was already running saw an older revision.
const MAX_ATTEMPTS: usize = 3;

type Digest16 = [u8; DIGEST_LEN];

// -- Fragment text -----------------------------------------------------------

/// Count of "prose" tokens in a fragment `body`: every ATX heading line is
/// stripped and the rest is tokenized line by line. A fragment whose only
/// content is its own heading has none.
pub(crate) fn body_prose_token_count(body: &str) -> usize {
    prose_lines(body).map(lexsim::estimate_tokens).sum()
}

/// Non-empty, non-heading lines of a fragment `body`, trimmed.
fn prose_lines(body: &str) -> impl Iterator<Item = &str> {
    body.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

/// The text a fragment is **semantically embedded** from (t230.6): its prose
/// lines only, without the document title, tags or heading.
///
/// The lexical text ([`lexical_text`]) folds those in so that a query for a
/// title hits, but for the embedding they are noise: they repeat across a
/// document's fragments and share filler wording across documents, pulling
/// every vector toward the same cluster. On the 20-filler corpus in
/// `tests/integration/tool_docs_query.rs` the genuine fragment scored 0.857
/// with the prefixes and 0.909 without, while the best unrelated one went from
/// 0.886 to 0.867.
pub(crate) fn body_prose_text(body: &str) -> String {
    prose_lines(body).collect::<Vec<_>>().join("\n")
}

/// The text a fragment is indexed from for BM25: heading and body, with the
/// document's title and tags folded in.
fn lexical_text(title: &str, tags: &str, heading: &str, body: &str) -> String {
    let mut text = format!("{title} {tags} ");
    if !heading.is_empty() {
        text.push_str(heading);
        text.push(' ');
    }
    text.push_str(body);
    text
}

// -- Entries -----------------------------------------------------------------

/// What is derived from one section.
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    key: Digest16,
    content_hash: String,
    /// Empty when the section is not eligible for semantic ranking.
    embedding: Vec<f32>,
    /// Indexes into [`DocIndex::tokens`], in text order.
    token_ids: Vec<u32>,
}

/// The index of one document: one entry per section, in section order. A
/// document that cannot be split into sections has a single entry that carries
/// nothing but the hash of its whole body.
#[derive(Debug, Default, PartialEq)]
struct DocIndex {
    /// Distinct `(token, weight)` pairs of the document.
    tokens: Vec<(String, f64)>,
    entries: Vec<Entry>,
}

impl DocIndex {
    fn matches(&self, keys: &[Digest16]) -> bool {
        self.entries.len() == keys.len() && self.entries.iter().zip(keys).all(|(e, k)| e.key == *k)
    }

    fn weighted_tokens(&self, entry: &Entry) -> Vec<WeightedToken> {
        entry
            .token_ids
            .iter()
            .map(|id| {
                let (token, weight) = &self.tokens[*id as usize];
                WeightedToken {
                    token: token.clone(),
                    weight: *weight,
                }
            })
            .collect()
    }
}

/// Collects the distinct tokens of a document while its entries are built.
#[derive(Default)]
struct Interner {
    ids: HashMap<(String, u64), u32>,
    tokens: Vec<(String, f64)>,
}

impl Interner {
    fn intern(&mut self, token: &str, weight: f64) -> u32 {
        let next = self.tokens.len() as u32;
        let id = *self
            .ids
            .entry((token.to_string(), weight.to_bits()))
            .or_insert(next);
        if id == next {
            self.tokens.push((token.to_string(), weight));
        }
        id
    }
}

fn digest16(hasher: Sha256) -> Digest16 {
    let full = hasher.finalize();
    let mut out = [0u8; DIGEST_LEN];
    out.copy_from_slice(&full[..DIGEST_LEN]);
    out
}

fn key_of(parts: &[&str]) -> Digest16 {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    digest16(hasher)
}

/// A document as read, with the keys its index must have.
struct Source {
    doc: DocMetadata,
    body: String,
    keys: Vec<Digest16>,
    /// The body could not be split, so it is hashed as a whole.
    unsplit: bool,
}

impl Source {
    fn new(doc: DocMetadata, body: String) -> Self {
        let unsplit = doc.sections.is_empty() && split(&body, doc.split_level).is_err();
        let keys = if unsplit {
            vec![key_of(&["unsplit", &body])]
        } else {
            let tags = doc.tags.join(" ");
            (0..doc.sections.len())
                .map(|i| {
                    let (heading, text) = section_text(&doc, &body, i);
                    key_of(&["section", &doc.title, &tags, heading, text])
                })
                .collect()
        };
        Source {
            doc,
            body,
            keys,
            unsplit,
        }
    }

    /// Builds the index, taking every entry `known` already has. Returns it
    /// with the number of entries that had to be computed.
    fn build(&self, known: &[Arc<DocIndex>]) -> (DocIndex, usize) {
        let mut reusable: HashMap<Digest16, (&DocIndex, &Entry)> = HashMap::new();
        for index in known {
            for entry in &index.entries {
                reusable.entry(entry.key).or_insert((index, entry));
            }
        }
        let tags = self.doc.tags.join(" ");
        let mut interner = Interner::default();
        let mut entries = Vec::with_capacity(self.keys.len());
        let mut computed = 0;
        for (i, key) in self.keys.iter().enumerate() {
            if let Some((index, entry)) = reusable.get(key) {
                let token_ids = entry
                    .token_ids
                    .iter()
                    .map(|id| {
                        let (token, weight) = &index.tokens[*id as usize];
                        interner.intern(token, *weight)
                    })
                    .collect();
                entries.push(Entry {
                    token_ids,
                    ..(*entry).clone()
                });
                continue;
            }
            computed += 1;
            if self.unsplit {
                entries.push(Entry {
                    key: *key,
                    content_hash: lexsim::content_hash(&self.body),
                    embedding: Vec::new(),
                    token_ids: Vec::new(),
                });
                continue;
            }
            let (heading, text) = section_text(&self.doc, &self.body, i);
            let embedding = if body_prose_token_count(text) >= DOC_SEMANTIC_PROSE_MIN_TOKENS {
                semantic_model()
                    .embed(&body_prose_text(text))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let token_ids =
                lexsim::tokenize_weighted(&lexical_text(&self.doc.title, &tags, heading, text))
                    .iter()
                    // The corpus ignores the others.
                    .filter(|t| t.weight.is_finite() && t.weight > 0.0)
                    .map(|t| interner.intern(&t.token, t.weight))
                    .collect();
            entries.push(Entry {
                key: *key,
                content_hash: hash_section_body(text),
                embedding,
                token_ids,
            });
        }
        let index = DocIndex {
            tokens: interner.tokens,
            entries,
        };
        (index, computed)
    }
}

/// Heading and text of section `i`. A section whose byte range does not fit the
/// body (a bug: both come from one read) counts as empty instead of failing the
/// query for every other document.
fn section_text<'a>(doc: &'a DocMetadata, body: &'a str, i: usize) -> (&'a str, &'a str) {
    let section = &doc.sections[i];
    (
        &section.heading,
        extract_section_trusted(body, section).unwrap_or(""),
    )
}

// -- File format -------------------------------------------------------------
//
// magic, format version, engine fingerprint, tokens, entries, checksum of all
// of it. Integers are LEB128, floats little-endian.

/// Identifies what entries are derived with: the `lexsim` release, the model,
/// and what they make of a sample text, which also covers most of the changes
/// in a newer `lexsim` this crate may be built against. Embeddings are rounded:
/// their last bits depend on the platform's math library, and a macOS host and
/// a Linux container sharing a project should share its index.
fn engine_fingerprint() -> &'static Digest16 {
    static FINGERPRINT: OnceLock<Digest16> = OnceLock::new();
    FINGERPRINT.get_or_init(|| {
        const SAMPLE: &str = "設定ファイルを変更したら、開発サーバーを再起動してください。\
             The quick brown fox restarts the development server; \
             データベースのバックアップは毎晩 02:00 に実行する (see docs/backup.md).";
        let mut hasher = Sha256::new();
        hasher.update(LEXSIM_VERSION.as_bytes());
        hasher.update(crate::semantic::MODEL_BYTES);
        for token in lexsim::tokenize_weighted(SAMPLE) {
            hasher.update(token.token.as_bytes());
            hasher.update([0]);
            hasher.update(token.weight.to_le_bytes());
        }
        hasher.update(lexsim::content_hash(SAMPLE).as_bytes());
        for x in semantic_model().embed(SAMPLE).unwrap_or_default() {
            hasher.update(((x * 1000.0).round() as i32).to_le_bytes());
        }
        hasher.update((lexsim::estimate_tokens(SAMPLE) as u64).to_le_bytes());
        hasher.update((DOC_SEMANTIC_PROSE_MIN_TOKENS as u64).to_le_bytes());
        digest16(hasher)
    })
}

fn put_len(out: &mut Vec<u8>, mut n: usize) {
    while n >= 0x80 {
        out.push((n as u8) | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_len(out, s.len());
    out.extend_from_slice(s.as_bytes());
}

fn encode(index: &DocIndex) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    out.extend_from_slice(engine_fingerprint());
    put_len(&mut out, index.tokens.len());
    for (token, weight) in &index.tokens {
        put_str(&mut out, token);
        out.extend_from_slice(&weight.to_le_bytes());
    }
    put_len(&mut out, index.entries.len());
    for entry in &index.entries {
        out.extend_from_slice(&entry.key);
        put_str(&mut out, &entry.content_hash);
        put_len(&mut out, entry.embedding.len());
        for x in &entry.embedding {
            out.extend_from_slice(&x.to_le_bytes());
        }
        put_len(&mut out, entry.token_ids.len());
        for id in &entry.token_ids {
            put_len(&mut out, *id as usize);
        }
    }
    let checksum = digest16(Sha256::new_with_prefix(&out));
    out.extend_from_slice(&checksum);
    out
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(n)?;
        self.0 = tail;
        Some(head)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn len(&mut self) -> Option<usize> {
        let mut n = 0u64;
        for shift in (0..63).step_by(7) {
            let [byte] = self.array()?;
            n |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return usize::try_from(n).ok();
            }
        }
        None
    }

    fn str(&mut self) -> Option<String> {
        let n = self.len()?;
        String::from_utf8(self.take(n)?.to_vec()).ok()
    }
}

/// `None` for anything [`encode`] of this build would not have written.
fn decode(bytes: &[u8]) -> Option<DocIndex> {
    let (content, checksum) = bytes.split_at_checked(bytes.len().checked_sub(DIGEST_LEN)?)?;
    let mut r = Reader(content);
    if r.take(MAGIC.len())? != MAGIC
        || r.array()? != FORMAT_VERSION.to_le_bytes()
        || r.array::<DIGEST_LEN>()? != *engine_fingerprint()
        || digest16(Sha256::new_with_prefix(content)) != checksum
    {
        return None;
    }
    let mut index = DocIndex::default();
    for _ in 0..r.len()? {
        index
            .tokens
            .push((r.str()?, f64::from_le_bytes(r.array()?)));
    }
    let dimension = semantic_model().dimension();
    for _ in 0..r.len()? {
        let key = r.array()?;
        let content_hash = r.str()?;
        let n = r.len()?;
        if n != 0 && n != dimension {
            return None;
        }
        let embedding = r
            .take(n * 4)?
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        let mut token_ids = Vec::new();
        for _ in 0..r.len()? {
            let id = r.len()?;
            if id >= index.tokens.len() {
                return None;
            }
            token_ids.push(id as u32);
        }
        index.entries.push(Entry {
            key,
            content_hash,
            embedding,
            token_ids,
        });
    }
    r.0.is_empty().then_some(index)
}

// -- Index files -------------------------------------------------------------

fn cache_root(handoff: &Path) -> PathBuf {
    docs_dir(handoff).join("index_cache")
}

/// One directory per engine: two versions of this program used on one project
/// would otherwise keep replacing each other's files.
fn cache_dir(handoff: &Path) -> PathBuf {
    static NAME: OnceLock<String> = OnceLock::new();
    cache_root(handoff).join(NAME.get_or_init(|| {
        let engine: String = engine_fingerprint()[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        format!("v{FORMAT_VERSION}-{engine}")
    }))
}

/// The prefix keeps slugs such as `con` from naming a device on Windows.
fn cache_path(handoff: &Path, slug: &str) -> PathBuf {
    cache_dir(handoff).join(format!("{FILE_PREFIX}{slug}{FILE_SUFFIX}"))
}

fn load(handoff: &Path, slug: &str) -> Option<DocIndex> {
    decode(&std::fs::read(cache_path(handoff, slug)).ok()?)
}

/// Best effort: a project that cannot be written to is still searchable.
fn save(handoff: &Path, slug: &str, index: &DocIndex) {
    static WARNED: OnceLock<()> = OnceLock::new();
    if let Err(error) = crate::storage::atomic_write(cache_path(handoff, slug), &encode(index)) {
        if WARNED.set(()).is_ok() {
            eprintln!("warning: could not save the document search index: {error:#}");
        }
    }
}

/// Creates the directory, keeps it out of Git and drops what is no longer
/// needed: files of removed documents, leftovers of killed processes, and the
/// files of engines nobody has used for a while. Runs before anything is
/// written, not on every query.
fn prepare_cache_dir(handoff: &Path, slugs: &[String]) {
    let _ = ensure_gitignore_entry(handoff, DOCS_INDEX_CACHE);
    let dir = cache_dir(handoff);
    if std::fs::create_dir_all(&dir).is_err() {
        return; // `save` reports it.
    }
    let older_than = |entry: &std::fs::DirEntry, age: Duration| {
        entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|elapsed| elapsed > age))
    };
    let entries = |dir: &Path| std::fs::read_dir(dir).into_iter().flatten().flatten();

    let slugs: HashSet<&str> = slugs.iter().map(String::as_str).collect();
    for entry in entries(&dir) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let orphan = name
            .strip_prefix(FILE_PREFIX)
            .and_then(|n| n.strip_suffix(FILE_SUFFIX))
            .is_some_and(|slug| !slugs.contains(slug));
        let leftover = name.contains(".idx.tmp.") && older_than(&entry, TEMP_FILE_MAX_AGE);
        if orphan || leftover {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    for entry in entries(&cache_root(handoff)) {
        // Every save renames a file into its directory, which updates the time.
        if entry.path() != dir && older_than(&entry, OTHER_ENGINE_MAX_AGE) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

// -- Building ----------------------------------------------------------------

/// A mutex here only guards maps that are valid after every single operation,
/// so a panic elsewhere is no reason to stop answering queries.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The index of one project in this process.
#[derive(Default)]
struct ProjectIndex {
    /// The latest index of each document. It may be behind the document, so
    /// use [`Self::ready`] to get one that is not.
    ready: Mutex<HashMap<String, Arc<DocIndex>>>,
    /// Slugs queued or being computed.
    building: Mutex<HashSet<String>>,
    built: Condvar,
}

fn project_index(handoff: &Path) -> Arc<ProjectIndex> {
    static PROJECTS: OnceLock<Mutex<HashMap<PathBuf, Arc<ProjectIndex>>>> = OnceLock::new();
    lock(PROJECTS.get_or_init(Default::default))
        .entry(handoff.to_path_buf())
        .or_default()
        .clone()
}

impl ProjectIndex {
    fn ready(&self, source: &Source) -> Option<Arc<DocIndex>> {
        lock(&self.ready)
            .get(&source.doc.slug)
            .filter(|index| index.matches(&source.keys))
            .cloned()
    }

    fn set_ready(&self, slug: &str, index: Arc<DocIndex>) {
        lock(&self.ready).insert(slug.to_string(), index);
    }
}

/// Takes a slug off [`ProjectIndex::building`] whatever happens to its build
/// (a panic, a thread that could not be started), so that no query waits for a
/// document nobody works on.
struct Building(Arc<ProjectIndex>, String);

impl Drop for Building {
    fn drop(&mut self) {
        lock(&self.0.building).remove(&self.1);
        self.0.built.notify_all();
    }
}

fn thread_count(max: usize, jobs: usize) -> usize {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    cores.div_ceil(2).min(max).min(jobs).max(1)
}

/// Computes `jobs` on background threads that outlive the calling query.
fn spawn_builders(
    handoff: &Path,
    project: &Arc<ProjectIndex>,
    jobs: Vec<(Arc<Source>, Building)>,
    computed: &Arc<AtomicUsize>,
) {
    let threads = thread_count(MAX_BUILDERS, jobs.len());
    let queue = Arc::new(Mutex::new(VecDeque::from(jobs)));
    for _ in 0..threads {
        let (handoff, project) = (handoff.to_path_buf(), Arc::clone(project));
        let (queue, computed) = (Arc::clone(&queue), Arc::clone(computed));
        let work = move || loop {
            let Some((source, _building)) = lock(&queue).pop_front() else {
                break;
            };
            let slug = source.doc.slug.as_str();
            // A panic costs this document, not the ones queued behind it.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let in_memory = lock(&project.ready).get(slug).cloned();
                let known: Vec<_> = in_memory
                    .into_iter()
                    .chain(load(&handoff, slug).map(Arc::new))
                    .collect();
                let (index, n) = source.build(&known);
                computed.fetch_add(n, Ordering::Relaxed);
                let index = Arc::new(index);
                project.set_ready(slug, Arc::clone(&index));
                save(&handoff, slug, &index);
            }));
        };
        // Without any thread the queue is dropped here, and with it every
        // `Building`: the documents are pending, and the next query tries again.
        let _ = std::thread::Builder::new()
            .name("doc-index".to_string())
            .spawn(work);
    }
}

/// Runs `f` over `items` on this thread and a few others, keeping their order.
fn parallel_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let work = || {
        let mut out = Vec::new();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(i) else {
                break out;
            };
            out.push((i, f(item)));
        }
    };
    let mut results: Vec<(usize, R)> = std::thread::scope(|scope| {
        let others: Vec<_> = (1..thread_count(MAX_READERS, items.len()))
            .filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, work).ok())
            .collect();
        let mut results = work();
        for other in others {
            results.extend(
                other
                    .join()
                    .unwrap_or_else(|e| std::panic::resume_unwind(e)),
            );
        }
        results
    });
    results.sort_by_key(|(i, _)| *i);
    results.into_iter().map(|(_, r)| r).collect()
}

// -- Queries -----------------------------------------------------------------

/// Time limits of a query, for the MCP server: its threads go on after the
/// answer. A one-shot CLI process would take them down with it, so it sets no
/// limits and waits.
#[derive(Debug, Clone, Copy)]
pub struct QueryLimits {
    /// Wait for documents that are not indexed yet.
    pub index: Duration,
    /// The whole answer, whatever takes the time: a slow disk, a busy machine.
    pub total: Duration,
}

static QUERY_LIMITS: OnceLock<QueryLimits> = OnceLock::new();

pub fn set_query_limits(limits: QueryLimits) {
    let _ = QUERY_LIMITS.set(limits);
}

pub(crate) fn query_limits() -> Option<QueryLimits> {
    QUERY_LIMITS.get().copied()
}

/// A document with its index.
pub(crate) struct IndexedDoc {
    /// `content_hash` is set on every section the index covers, and on the
    /// document when it covers them all. A document without it is pending.
    pub doc: DocMetadata,
    pub body: String,
    /// One per section; `None` when it is not indexed yet.
    pub sections: Vec<Option<IndexedSection>>,
}

/// One section of an [`IndexedDoc`], as the ranking needs it.
#[derive(Clone)]
pub struct IndexedSection {
    index: Arc<DocIndex>,
    entry: usize,
}

impl IndexedSection {
    pub(crate) fn content_hash(&self) -> &str {
        &self.index.entries[self.entry].content_hash
    }

    pub(super) fn key(&self) -> Digest16 {
        self.index.entries[self.entry].key
    }

    pub(super) fn weighted_tokens(&self) -> Vec<WeightedToken> {
        self.index.weighted_tokens(&self.index.entries[self.entry])
    }

    /// All zeros, which ranks as "no semantic bonus", when not eligible.
    pub(super) fn embedding(&self, dimension: usize) -> Vec<f32> {
        let embedding = &self.index.entries[self.entry].embedding;
        if embedding.is_empty() {
            vec![0.0; dimension]
        } else {
            embedding.clone()
        }
    }
}

pub(crate) struct IndexedDocs {
    /// In slug order.
    pub docs: Vec<IndexedDoc>,
    /// Documents that were not ready in time. Those sections that an earlier
    /// index covers are there all the same.
    pub pending: usize,
    /// Sections computed for this call, as opposed to reused.
    #[cfg_attr(not(test), allow(dead_code))]
    pub computed: usize,
}

/// Reads every document with its index, computing what is missing. Waits for
/// that no longer than `budget`; `None` waits until everything is ready.
/// Unreadable documents are left out.
pub(crate) fn indexed_docs(handoff: &Path, budget: Option<Duration>) -> Result<IndexedDocs> {
    let deadline = budget.map(|b| Instant::now() + b);
    let project = project_index(handoff);
    let slugs = list_doc_slugs(handoff)?;

    let sources: Vec<Arc<Source>> = parallel_map(&slugs, |slug| {
        let (doc, body) = read_doc_with_body(handoff, slug).ok()??;
        let source = Source::new(doc, body);
        if project.ready(&source).is_none() {
            if let Some(index) = load(handoff, slug) {
                let mut ready = lock(&project.ready);
                // An index that is behind is still good for its other sections,
                // but must not replace one a builder has just finished.
                if index.matches(&source.keys) || !ready.contains_key(slug) {
                    ready.insert(slug.clone(), Arc::new(index));
                }
            }
        }
        Some(Arc::new(source))
    })
    .into_iter()
    .flatten()
    .collect();
    {
        let current: HashSet<&str> = slugs.iter().map(String::as_str).collect();
        lock(&project.ready).retain(|slug, _| current.contains(slug.as_str()));
    }

    let mut indexes: Vec<Option<Arc<DocIndex>>> =
        sources.iter().map(|s| project.ready(s)).collect();
    let computed = Arc::new(AtomicUsize::new(0));
    let mut attempts: HashMap<&str, usize> = HashMap::new();
    loop {
        let mut missing: Vec<&Arc<Source>> = sources
            .iter()
            .zip(&indexes)
            .filter(|(s, index)| {
                index.is_none()
                    && attempts.get(s.doc.slug.as_str()).copied().unwrap_or(0) < MAX_ATTEMPTS
            })
            .map(|(s, _)| s)
            .collect();
        if missing.is_empty() {
            break;
        }
        // The documents someone is working on are worth having first.
        missing.sort_by(|a, b| b.doc.updated_at.cmp(&a.doc.updated_at));

        let mut building = lock(&project.building);
        let jobs: Vec<(Arc<Source>, Building)> = missing
            .iter()
            .filter(|s| building.insert(s.doc.slug.clone()))
            .map(|s| {
                let guard = Building(Arc::clone(&project), s.doc.slug.clone());
                (Arc::clone(s), guard)
            })
            .collect();
        if !jobs.is_empty() {
            drop(building);
            for (job, _) in &jobs {
                if let Some(source) = sources.iter().find(|s| Arc::ptr_eq(s, job)) {
                    *attempts.entry(&source.doc.slug).or_default() += 1;
                }
            }
            prepare_cache_dir(handoff, &slugs);
            spawn_builders(handoff, &project, jobs, &computed);
            building = lock(&project.building);
        }
        let mut expired = false;
        while !expired && missing.iter().any(|s| building.contains(&s.doc.slug)) {
            building = match deadline {
                None => project
                    .built
                    .wait(building)
                    .unwrap_or_else(|e| e.into_inner()),
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    expired = left.is_zero();
                    project
                        .built
                        .wait_timeout(building, left)
                        .unwrap_or_else(|e| e.into_inner())
                        .0
                }
            };
        }
        drop(building);
        for (source, index) in sources.iter().zip(&mut indexes) {
            if index.is_none() {
                *index = project.ready(source);
            }
        }
        if expired {
            break;
        }
    }
    drop(attempts);

    let mut result = IndexedDocs {
        docs: Vec::with_capacity(sources.len()),
        pending: 0,
        computed: computed.load(Ordering::Relaxed),
    };
    for (source, index) in sources.into_iter().zip(indexes) {
        let (doc, pending) = assemble(&project, &source, index);
        result.pending += usize::from(pending);
        result.docs.push(doc);
    }
    Ok(result)
}

/// One document of the answer, from what the wait ended with. `true` when it is
/// pending: some of it is in no index yet.
///
/// Builders may finish at any moment, so the index is picked once and
/// everything, the document hash and the pending state included, follows from
/// that one.
fn assemble(
    project: &ProjectIndex,
    source: &Source,
    found: Option<Arc<DocIndex>>,
) -> (IndexedDoc, bool) {
    // Without a matching index, an older or a just finished one will do.
    let index = found.or_else(|| lock(&project.ready).get(&source.doc.slug).cloned());
    let mut doc = source.doc.clone();
    let mut sections = vec![None; doc.sections.len()];
    let mut complete = false;
    if let Some(index) = index {
        let by_key: HashMap<Digest16, usize> = index
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.key, i))
            .collect();
        complete = source.keys.iter().all(|key| by_key.contains_key(key));
        if !source.unsplit {
            for (section, key) in sections.iter_mut().zip(&source.keys) {
                *section = by_key.get(key).map(|entry| IndexedSection {
                    index: Arc::clone(&index),
                    entry: *entry,
                });
            }
        }
        for (section, indexed) in doc.sections.iter_mut().zip(&sections) {
            section.content_hash = indexed.as_ref().map(|s| s.content_hash().to_string());
        }
        doc.content_hash = complete.then(|| {
            if source.unsplit {
                index.entries[by_key[&source.keys[0]]].content_hash.clone()
            } else {
                compose_doc_hash(&doc.sections)
            }
        });
    }
    if !complete {
        doc.content_hash = None;
    }
    let doc = IndexedDoc {
        doc,
        body: source.body.clone(),
        sections,
    };
    (doc, !complete)
}

#[cfg(test)]
#[path = "doc_index_tests.rs"]
mod tests;
