//! A long-lived server must not keep the memory of search indexes it replaced:
//! `handoff_doc_query` rebuilds the index after every edited document.

use serde_json::json;

use crate::support::onboarding_e2e::{Sandbox, Server};

const DOCUMENTS: usize = 25;
const SECTIONS: usize = 10;
const WORDS: usize = 120;
const EDITS: usize = 6;

/// Text of made-up words, all different, which make the largest index.
fn body(next_word: &mut u64) -> String {
    let mut text = String::from("# D\n");
    for section in 0..SECTIONS {
        text.push_str(&format!("\n## S{section}\n\n"));
        for _ in 0..WORDS {
            // Spread out, so that the words share no beginning.
            *next_word += 1;
            let mut rest = next_word.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            for _ in 0..7 {
                text.push(char::from(b'a' + (rest % 26) as u8));
                rest /= 26;
            }
            text.push(' ');
        }
        text.push('\n');
    }
    text
}

fn resident_kb(server: &Server) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{}/status", server.pid())).unwrap();
    let line = status.lines().find(|l| l.starts_with("VmRSS:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[test]
fn searching_after_each_edit_does_not_pile_up_memory() {
    let sandbox = Sandbox::initialized("");
    let mut server = sandbox.server();
    let mut word = 0;
    let mut edited = json!(null);
    for n in 0..DOCUMENTS {
        let slug = format!("d{n}");
        let args = json!({ "slug": slug, "title": slug, "body": body(&mut word) });
        edited = server.call("handoff_doc_save", args)["doc_id"].clone();
    }
    let search = |server: &mut Server| {
        server.ok("handoff_doc_query", json!({ "text": "S1" }));
    };
    search(&mut server);
    let first = resident_kb(&server);

    let mut highest = 0;
    for _ in 0..EDITS {
        let args = json!({ "doc_id": edited, "body": body(&mut word) });
        server.ok("handoff_doc_save", args);
        search(&mut server);
        highest = highest.max(resident_kb(&server));
    }
    // One index more or less the same size as the first: it was 1.9 times the
    // first when the replaced ones stayed, and is 1.1 times now.
    assert!(
        highest * 10 < first * 14,
        "{first} kB after the first search, up to {highest} kB after {EDITS} edits"
    );
}
