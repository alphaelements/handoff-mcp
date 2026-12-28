use super::*;
use crate::context::CorpusCache;
use crate::storage::docs::read_doc_hashed;
use tempfile::TempDir;

const RESTART: &str = "# Restart\n\nPlease restart the development server after changing it.\n\n## Logs\n\nThen check the logs for errors.\n";
const BACKUP: &str = "# 手順\n\nデータベースのバックアップは毎晩実行します。\n";

fn write(handoff: &Path, slug: &str, title: &str, body: &str) {
    std::fs::create_dir_all(docs_dir(handoff)).unwrap();
    std::fs::write(
        docs_dir(handoff).join(format!("_doc.{slug}.md")),
        format!("---\nid: id-{slug}\ntitle: {title}\ndoc_type: spec\n---\n{body}"),
    )
    .unwrap();
}

fn project() -> (TempDir, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let handoff = tmp.path().join(".handoff");
    write(&handoff, "restart", "Dev Server", RESTART);
    write(&handoff, "backup", "バックアップ", BACKUP);
    (tmp, handoff)
}

/// What a new process starts with.
fn forget(handoff: &Path) {
    lock(&project_index(handoff).ready).clear();
}

fn all(handoff: &Path) -> IndexedDocs {
    let docs = indexed_docs(handoff, None).unwrap();
    assert_eq!(docs.pending, 0);
    docs
}

fn section_count(docs: &IndexedDocs) -> usize {
    docs.docs.iter().map(|d| d.doc.sections.len()).sum()
}

#[test]
fn a_new_process_computes_nothing_that_is_on_disk() {
    let (_tmp, handoff) = project();
    let first = all(&handoff);
    assert_eq!(first.computed, section_count(&first));
    assert_eq!(all(&handoff).computed, 0, "same process");

    forget(&handoff);
    let second = all(&handoff);
    assert_eq!(second.computed, 0, "new process");
    for (a, b) in first.docs.iter().zip(&second.docs) {
        assert_eq!(a.doc.content_hash, b.doc.content_hash);
    }
}

#[test]
fn an_edit_computes_only_the_changed_section() {
    let (_tmp, handoff) = project();
    all(&handoff);
    for (n, fresh_process) in [false, true].into_iter().enumerate() {
        if fresh_process {
            forget(&handoff);
        }
        let body = RESTART.replace("errors", &format!("warnings {n}"));
        write(&handoff, "restart", "Dev Server", &body);
        assert_eq!(all(&handoff).computed, 1);
    }
}

#[test]
fn a_new_title_computes_every_section_of_its_document() {
    let (_tmp, handoff) = project();
    all(&handoff);
    write(&handoff, "restart", "Server", RESTART);
    let docs = all(&handoff);
    let restart = docs.docs.iter().find(|d| d.doc.slug == "restart").unwrap();
    assert_eq!(docs.computed, restart.doc.sections.len());
}

#[test]
fn hashes_are_those_of_the_document_store() {
    let (_tmp, handoff) = project();
    write(
        &handoff,
        "mixed",
        "Mixed",
        "# A\r\n\r\none\n\n## B\n\ntwo\r\n",
    );
    write(&handoff, "empty", "Empty", "");
    for round in 0..2 {
        let docs = all(&handoff);
        assert_eq!(docs.docs.len(), 4);
        for d in &docs.docs {
            let expected = read_doc_hashed(&handoff, &d.doc.slug).unwrap().unwrap();
            assert_eq!(d.doc.content_hash, expected.content_hash, "{round}");
            assert_eq!(d.doc.sections, expected.sections, "{round}");
        }
        forget(&handoff);
    }
}

#[test]
fn the_corpus_equals_one_built_from_the_texts() {
    let (_tmp, handoff) = project();
    all(&handoff);
    forget(&handoff);
    let docs = all(&handoff);
    let mut sections = Vec::new();
    let mut texts = Vec::new();
    for d in &docs.docs {
        for i in 0..d.doc.sections.len() {
            let (heading, text) = section_text(&d.doc, &d.body, i);
            texts.push(lexical_text(&d.doc.title, "", heading, text));
            sections.push(d.sections[i].clone().unwrap());
        }
    }
    for (section, text) in sections.iter().zip(&texts) {
        let mut tokens = lexsim::tokenize_weighted(text);
        tokens.retain(|t| t.weight > 0.0);
        assert_eq!(section.weighted_tokens(), tokens);
    }

    let expected = lexsim::Corpus::build_weighted(&texts);
    let mut cache = CorpusCache::default();
    let (corpus, embeddings) = cache.get_or_build_from_sections(&sections);
    assert_eq!(embeddings.len(), texts.len());
    for query in ["restart the server", "バックアップ 毎晩", "logs"] {
        // lexsim adds the terms up in hash order, so the last digit varies.
        let scores = corpus.bm25_scores_weighted(query);
        for (a, b) in scores.iter().zip(expected.bm25_scores_weighted(query)) {
            assert!((a - b).abs() < 1e-9, "{query}: {a} != {b}");
        }
    }
}

#[test]
fn a_query_without_time_reports_what_is_pending_and_the_rest_is_finished_later() {
    let (_tmp, handoff) = project();
    let hurried = indexed_docs(&handoff, Some(Duration::ZERO)).unwrap();
    assert_eq!(hurried.docs.len(), 2);
    for d in &hurried.docs {
        let complete = d.sections.iter().all(Option::is_some);
        assert_eq!(d.doc.content_hash.is_some(), complete);
    }

    // The builders of the first call finish by themselves: this one waits for
    // them and computes nothing twice.
    let patient = all(&handoff);
    assert_eq!(patient.docs.len(), 2);
    assert_eq!(patient.computed, 0);
}

#[test]
fn a_file_this_build_did_not_write_is_not_used() {
    let (_tmp, handoff) = project();
    let docs = all(&handoff);
    let index = &docs.docs[0].sections[0].as_ref().unwrap().index;
    let good = encode(index);
    assert_eq!(decode(&good).as_ref(), Some(&**index));

    for n in 0..good.len() {
        assert!(decode(&good[..n]).is_none(), "cut at {n}");
        let mut flipped = good.clone();
        flipped[n] ^= 1;
        assert!(decode(&flipped).is_none(), "flipped at {n}");
    }

    // An intact file of another engine or format: only the header differs.
    for at in [MAGIC.len(), MAGIC.len() + 4] {
        let mut other = good[..good.len() - DIGEST_LEN].to_vec();
        other[at] ^= 1;
        let checksum = digest16(Sha256::new_with_prefix(&other));
        other.extend_from_slice(&checksum);
        assert!(decode(&other).is_none(), "header byte {at}");
    }
}

#[test]
fn a_length_beyond_the_file_is_refused_without_allocating_it() {
    let mut file = Vec::new();
    file.extend_from_slice(MAGIC);
    file.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    file.extend_from_slice(engine_fingerprint());
    put_len(&mut file, 1);
    put_len(&mut file, usize::MAX >> 1);
    let checksum = digest16(Sha256::new_with_prefix(&file));
    file.extend_from_slice(&checksum);
    assert!(decode(&file).is_none());
}

/// While a changed document is being indexed, its other sections are found.
#[test]
fn unchanged_sections_of_a_pending_document_stay_available() {
    let (_tmp, handoff) = project();
    all(&handoff);
    let body = RESTART.replace("errors", "warnings");
    write(&handoff, "restart", "Dev Server", &body);
    // Someone else is building it and does not get done in time.
    let project = project_index(&handoff);
    lock(&project.building).insert("restart".to_string());

    let docs = indexed_docs(&handoff, Some(Duration::ZERO)).unwrap();
    assert_eq!(docs.pending, 1);
    let restart = docs.docs.iter().find(|d| d.doc.slug == "restart").unwrap();
    assert_eq!(restart.doc.content_hash, None);
    let missing: Vec<&str> = (restart.sections.iter().zip(&restart.doc.sections))
        .filter(|(index, _)| index.is_none())
        .map(|(_, section)| section.heading.as_str())
        .collect();
    assert_eq!(missing, ["Logs"]);

    drop(Building(Arc::clone(&project), "restart".to_string()));
    assert_eq!(all(&handoff).computed, 1);
}

fn source(handoff: &Path, slug: &str) -> Source {
    let (doc, body) = read_doc_with_body(handoff, slug).unwrap().unwrap();
    Source::new(doc, body)
}

/// A builder that finishes after the wait has given up, but before the answer
/// is put together: the wait ends with nothing, the index is there.
#[test]
fn a_document_whose_build_finishes_after_the_wait_is_complete() {
    let (_tmp, handoff) = project();
    let expected = all(&handoff);
    let project = project_index(&handoff);
    for expected in &expected.docs {
        let (doc, pending) = assemble(&project, &source(&handoff, &expected.doc.slug), None);
        assert!(doc.sections.iter().all(Option::is_some));
        assert_eq!(doc.doc.content_hash, expected.doc.content_hash);
        assert_eq!(doc.doc.sections, expected.doc.sections);
        assert!(!pending);
    }
}

/// An index of an older revision that still covers every section of the
/// current one leaves nothing out, so the document is not pending either.
#[test]
fn a_document_whose_sections_are_all_covered_by_an_older_index_is_complete() {
    let (_tmp, handoff) = project();
    all(&handoff);
    let shorter = &RESTART[..RESTART.find("## Logs").unwrap()];
    write(&handoff, "restart", "Dev Server", shorter);
    let project = project_index(&handoff);
    let source = source(&handoff, "restart");
    assert!(project.ready(&source).is_none(), "the index is behind");

    let (doc, pending) = assemble(&project, &source, None);
    assert!(doc.sections.iter().all(Option::is_some));
    let expected = read_doc_hashed(&handoff, "restart").unwrap().unwrap();
    assert_eq!(doc.doc.content_hash, expected.content_hash);
    assert!(!pending);
}

/// What happens to the queue when no thread can be started.
#[test]
fn jobs_that_are_dropped_are_no_longer_being_built() {
    let project = Arc::new(ProjectIndex::default());
    lock(&project.building).insert("a".to_string());
    drop(VecDeque::from([Building(
        Arc::clone(&project),
        "a".to_string(),
    )]));
    assert!(lock(&project.building).is_empty());
}

#[test]
fn files_of_another_engine_are_kept_until_they_are_old() {
    let (_tmp, handoff) = project();
    let other = cache_root(&handoff).join("v0-0000000000000000");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("_doc.restart.idx"), "theirs").unwrap();
    all(&handoff);
    assert!(other.join("_doc.restart.idx").exists());
    assert!(cache_path(&handoff, "restart").exists());
}

#[test]
fn the_lexsim_version_is_the_locked_one() {
    let lock_file = include_str!("../../Cargo.lock");
    let locked = lock_file
        .split("[[package]]")
        .find(|p| p.contains("name = \"lexsim\""))
        .unwrap();
    assert!(
        locked.contains(&format!("version = \"{LEXSIM_VERSION}\"")),
        "update LEXSIM_VERSION: {locked}"
    );
}

#[test]
fn body_prose_token_count_is_zero_for_empty_body() {
    assert_eq!(body_prose_token_count(""), 0);
}

#[test]
fn body_prose_token_count_is_zero_for_heading_only_body() {
    // Mirrors the real preamble ("# Title\n") and heading-only-section
    // ("## Some Heading\n") shapes the reviewer found scoring as noise.
    assert_eq!(body_prose_token_count("# Some Document Title\n"), 0);
    assert_eq!(body_prose_token_count("## Some Heading\n\n"), 0);
}

#[test]
fn body_prose_token_count_counts_content_beyond_the_heading_line() {
    let body = "# Restart\n\nPlease restart the development server after changing the configuration file.\n";
    assert!(
        body_prose_token_count(body) >= DOC_SEMANTIC_PROSE_MIN_TOKENS,
        "a real content section must clear the eligibility threshold"
    );
}

#[test]
fn body_prose_text_drops_headings_and_blank_lines_but_keeps_prose() {
    let body = "# Restart\n\nPlease restart the server.\n\n## Sub\n  Then check the logs.  \n";
    assert_eq!(
        body_prose_text(body),
        "Please restart the server.\nThen check the logs."
    );
    assert_eq!(body_prose_text("# Only A Heading\n"), "");
}
