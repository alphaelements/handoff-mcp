//! Layer-document body parser (wiki/220-vmodel-integration-design.md §2.2,
//! M1 t360.5): a **pure function** that turns a layer document's Markdown
//! body into item definitions (per-heading ID, title, attributes, body text,
//! `body_hash`) plus warnings. No file I/O.
//!
//! Wiring this into `doc_save` / `doc_update_section` / `sync_layer_items`
//! and writing results into `SubItem` (matrix rebuild, legacy-field
//! preservation, the body-owned write guard) is t360.6's scope — this module
//! only decides *what* a body means, in a shape (`ParsedItem` with line
//! range / heading level / attrs / `body_hash` / warnings) t360.6 can
//! consume directly.

use std::collections::{BTreeMap, HashMap, HashSet};

use pulldown_cmark::{Event, Parser as MdParser, Tag, TagEnd};
use unicode_normalization::UnicodeNormalization;

use super::layer::LayerRegistry;
use super::model::{AcRef, TreeKindDecl, Waiver};
use super::split::collect_all_heading_bounds;

/// One item's known **M1** attribute-line values (§2.2's original
/// vocabulary: `refines`, `verifies`, `layer`, `priority`, `method`,
/// `test`). Unknown keys, and any bullet-list block after the first one
/// immediately following the heading, are left untouched in the item's
/// `statement` (§2.2: "未知キーの行と2つ目以降の箇条書きブロックは本文扱い").
///
/// **Frozen at the M1 key set (E14, wiki/260-vmodel-m2-design.md §2.2):**
/// this struct — and the `statement` it is parsed alongside — deliberately
/// do *not* grow the M2 keys (`rationale`/`derived`/`waive-*`/`from`/
/// reserved). Those are recognized separately, into [`ExtAttrs`], so
/// `body_hash` (computed from *this* struct + `statement`) stays
/// byte-identical to M1 even for a document that already had e.g. a literal
/// `- rationale: …` line before M2 existed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemAttrs {
    /// `- layer: <id>` — per-item layer override (§2.3).
    pub layer: Option<String>,
    /// `- refines: <id>[,<id>...]`, in source order.
    pub refines: Vec<String>,
    /// `- verifies: <id>[,<id>...]`, in source order.
    pub verifies: Vec<String>,
    /// `- priority: <value>` (expected `P0`-`P3`; stored as authored,
    /// unvalidated — validation is a tool-side concern, not the parser's).
    pub priority: Option<String>,
    /// `- method: <value>` (expected `manual`|`auto`|`visual`|`review`;
    /// stored as authored, unvalidated).
    pub method: Option<String>,
    /// Raw `path::name` values from `- test: <value>` lines, in source
    /// order. Multiple lines are allowed (§2.2 "複数行可"). Mapping these
    /// into `SubItem.test_refs: Vec<CodeRef>` is t360.6's concern.
    pub test_refs: Vec<String>,
}

/// One item's **M2** attribute-line values (wiki/260-vmodel-m2-design.md
/// §2.2): `rationale`, `derived`, `waive-verify`/`waive-refine`, `from`, and
/// the `assignee`/`needs` keys (both promoted to their own fields in M3 —
/// wiki/270-vmodel-m3-design.md §2.1/§2.2). Parsed independently of
/// [`ItemAttrs`] (see its doc comment for why) but from the same leading
/// bullet-list block.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtAttrs {
    /// `- rationale: <text>`.
    pub rationale: Option<String>,
    /// `- derived: <reason>`. `None` when absent *or* when authored with an
    /// empty reason (a parse warning covers the latter — §2.2: "理由が空の
    /// derived / waive-* は warning を出し、その属性を無効にする").
    pub derived: Option<String>,
    /// `- waive-verify: <reason>` / `- waive-refine: <reason>`, in source
    /// order. Same empty-reason-drops-the-attribute rule as `derived`.
    pub waivers: Vec<Waiver>,
    /// `- from: <id>`.
    pub from: Option<String>,
    /// M3 (wiki/270-vmodel-m3-design.md §2.2, FR-307): `- assignee: <key>` —
    /// promoted out of [`Self::reserved`] into its own field. Stored
    /// verbatim (roster-key validation against `config.toml`'s
    /// `[assignees.<key>]` is a tool-side concern — this pure parser has no
    /// config access — t360.40.02's `layer_sync`/`docs.rs` wiring does that),
    /// last-line-wins on repetition (same convention as `layer`/`priority` in
    /// [`ItemAttrs`]).
    pub assignee: Option<String>,
    /// REQ-MS-ITEM-001: `- milestone: <name>` — the milestone this item is
    /// planned for. Stored verbatim, trimmed, last-line-wins on repetition;
    /// an empty value is "unset" (`None`). Validation against `config.toml`'s
    /// `[milestones.<name>]` is a tool-side concern (this pure parser has no
    /// config access — `docs.rs`'s layer-sync caller warns), mirroring
    /// `assignee`.
    pub milestone: Option<String>,
    /// `- covers: <id>[,<id>...]` of a plan item, repeatable. Does not change
    /// `def_hash`.
    pub covers: Vec<String>,
    /// REQ-GUI-REQ-001: `- mock: <path>` — the HTML mock a GUI requirement is
    /// verified against. Stored verbatim, trimmed, last-line-wins; an empty
    /// value is "unset" (`None`).
    pub mock: Option<String>,
    /// REQ-GUI-REQ-001: `- golden: <path>` — the golden screenshot. Same
    /// conventions as [`Self::mock`].
    pub golden: Option<String>,
    /// REQ-GUI-REQ-001: `- viewport: <W>x<H>` — kept as an authored string
    /// (e.g. `1280x800`); the format is not validated here.
    pub viewport: Option<String>,
    /// REQ-GUI-REQ-001: `- capture_method: <name>` — a free string naming how
    /// to capture the GUI (e.g. `playwright`). The `[gui]
    /// default_capture_method` fallback is applied by the reader, never here.
    pub capture_method: Option<String>,
    /// ISO 29119 test environment: `- environment: <text>` — free text
    /// describing where a verification item is executed (e.g. `staging`).
    /// Trimmed, last-line-wins; an empty value is "unset" (`None`).
    pub environment: Option<String>,
    /// M3 (wiki/270-vmodel-m3-design.md §2.1, FR-202): `- needs:
    /// <id>[,<id>...]` — promoted out of [`Self::reserved`] into its own
    /// field, parsed as a comma-separated list of layer ids (E16: a single
    /// line, no multi-line list notation). Trimmed, empty entries dropped
    /// (e.g. a trailing comma or double comma does not produce a `""`
    /// entry). Last-line-wins on repetition (same convention as
    /// `layer`/`priority` in [`ItemAttrs`]) — a repeated `- needs:` line
    /// replaces, not appends to, the previous one.
    ///
    /// `Some(vec![])` is reachable here (an authored `- needs:` line with an
    /// empty — or comma/whitespace-only — value): this pure parser does not
    /// itself distinguish "explicitly no coverage" from "nothing after the
    /// colon by mistake"; `SubItem.needs`'s 3-state semantics (§2.1) treats
    /// both the same way, as an explicit empty list. Unknown layer ids are
    /// *not* filtered here (this module has no [`super::layer::LayerRegistry`]
    /// access) — that validation, and the resulting warning, is
    /// `layer_sync.rs`'s/the `docs.rs` caller's job (same pattern as
    /// `assignee`'s roster check).
    pub needs: Option<Vec<String>>,
    /// Any other reserved/unrecognized-but-tracked key. Currently empty —
    /// `assignee`/`needs` were the last M2-reserved keys, both now promoted
    /// to their own fields above. Kept for forward compatibility (a future
    /// milestone's new reserved key lands here first, mirroring how
    /// `assignee`/`needs` themselves started).
    pub reserved: BTreeMap<String, String>,
    /// Requirement tree (wiki/300-requirement-tree-design.md, SPEC-TREE-001):
    /// `- parent: <id>[, <id>...]` — comma-separated stable_ids, each trimmed,
    /// empty entries ignored, repeated `parent` lines merged (first occurrence
    /// order kept, duplicates dropped). Declared values only — whether a
    /// parent exists / is on the same layer / forms a cycle is decided by the
    /// tree index and `tree_validate`, never here.
    pub tree_parents: Vec<String>,
    /// `- order: <n>` — `None` when absent or not a `u32` (a
    /// [`ParseWarningKind::InvalidOrder`] warning covers the latter).
    /// Last-line-wins on repetition.
    pub tree_order: Option<u32>,
    /// `- order@<parent_id>: <n>` — per-parent sibling order. An unparsable
    /// value is dropped with an [`ParseWarningKind::InvalidOrder`] warning.
    pub tree_order_per_parent: BTreeMap<String, u32>,
    /// `- kind: leaf|group|decision|select` — `None` when absent or any other
    /// value (a [`ParseWarningKind::InvalidKind`] warning covers the latter).
    pub tree_kind_decl: Option<TreeKindDecl>,
    /// `- condition: <label>` — the branch label applied under every parent
    /// without an entry in [`Self::tree_condition_per_parent`]; trimmed,
    /// last-line-wins. An empty value is dropped with a
    /// [`ParseWarningKind::EmptyCondition`] warning. Whether the parent is a
    /// branch node is the tree index's concern, never here.
    pub tree_condition: Option<String>,
    /// `- condition@<parent_id>: <label>` — per-parent branch label.
    pub tree_condition_per_parent: BTreeMap<String, String>,
}

/// One parsed acceptance-criteria bullet (§2.2), before it is turned into a
/// storage-facing [`AcRef`] (which keeps `text` so consumers such as
/// `trace_tasks` can read the criterion without re-parsing the body).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAc {
    pub label: String,
    /// `"gwt"` | `"ears"` | `"text"` (§2.2's classification).
    pub kind: &'static str,
    /// The bullet's own text (label prefix stripped), continuation lines
    /// joined with a single space.
    pub text: String,
    /// `ac_hash(item, label)` (§2.4): FNV-1a of the item's normalized
    /// `title + statement-minus-acceptance-block` combined with this AC's
    /// own normalized text.
    pub ac_hash: String,
}

impl From<&ParsedAc> for AcRef {
    fn from(ac: &ParsedAc) -> Self {
        AcRef {
            label: ac.label.clone(),
            kind: ac.kind.to_string(),
            ac_hash: Some(ac.ac_hash.clone()),
            text: Some(ac.text.clone()),
        }
    }
}

/// One parsed layer item (a single §2.2 item heading).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedItem {
    /// The author-written ID, unchanged (D1/D4 — wiki/220 §1: "作者が見出し
    /// に書いた ID をそのまま stable_id"とする).
    pub id: String,
    /// Heading text after the ID and its `:`/`.` separator (if any), trimmed.
    pub title: String,
    /// ATX heading level (1-6) of this item's own heading.
    pub heading_level: u8,
    /// 1-based line number of this item's heading line.
    pub start_line: usize,
    /// 1-based line number of the last line covered by this item's body
    /// (inclusive) — the line just before the terminating heading, or the
    /// document's last line.
    pub end_line: usize,
    pub attrs: ItemAttrs,
    /// Item body ("statement"): **M1** attribute lines removed,
    /// leading/trailing whitespace trimmed, internal formatting kept as
    /// authored. Feeds `body_hash` only (E14) — still includes the
    /// acceptance-criteria block and every M2 attribute line verbatim.
    pub statement: String,
    /// [`Self::statement`] without the acceptance-criteria block (the text
    /// `def_hash` covers): attribute lines and acceptance bullets removed.
    pub def_statement: String,
    /// `attrs.layer.or(doc_layer)` (§2.3) — the effective layer this item
    /// lives on, computed here so t360.6 does not have to repeat the rule.
    pub effective_layer: Option<String>,
    /// FNV-1a hex of the normalized `title` + `statement` + `attrs` (§2.3,
    /// M1 key set only — E14, see [`ItemAttrs`]'s doc comment).
    pub body_hash: String,

    /// M2 (wiki/260-vmodel-m2-design.md §2.2): this item's parsed extended
    /// attributes (`rationale`/`derived`/`waive-*`/`from`/reserved).
    pub ext_attrs: ExtAttrs,
    /// M2 §2.2: this item's parsed acceptance-criteria bullets, in source
    /// (accepted) order.
    pub acceptance: Vec<ParsedAc>,
    /// M2 §2.4: FNV-1a hex of the normalized `{title,
    /// statement-minus-acceptance-block, acceptance list (label:text, label
    /// order)}` — attributes (M1 and M2 alike) excluded from the input.
    pub def_hash: String,
}

/// The kind of a [`ParseWarning`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseWarningKind {
    /// A heading looks ID-like (`[A-Z]{2,}[A-Z0-9]*-\d+...`) but its prefix
    /// ([`id_prefix_of`]) is not an allowed one (§2.2, e.g. `HTTP-2`,
    /// `UTF-8`, `ISO-26262`, or `RB2-001` when only `RB` is registered). The
    /// heading is treated as an ordinary (non-item) heading.
    IdLikeHeadingIgnored,
    /// The same ID appears twice in one document; the 2nd (and later)
    /// occurrence is ignored (§2.2).
    DuplicateId,
    /// M2 §2.2: an acceptance-criteria bullet had no `AC<n>:` label, so a
    /// position-based one was assigned — reordering the bullets would then
    /// change which label this AC gets.
    AcLabelPositional,
    /// M2 §2.2: an acceptance-criteria bullet's label duplicated an earlier
    /// one in the same item; the 2nd (and later) occurrence is ignored.
    AcDuplicateLabel,
    /// M2 §2.2: a `- derived: <reason>` / `- waive-verify: <reason>` /
    /// `- waive-refine: <reason>` line had an empty reason; the attribute is
    /// dropped rather than stored with no explanation.
    EmptyReason,
    /// M3 (t377.5): a bullet line shaped like a known attribute (e.g.
    /// `- priority: P1`, `- assignee: alice`) appears outside the item's
    /// leading attribute block — i.e. after body prose has already started,
    /// or after a blank line broke the contiguous bullet run right after
    /// the heading (§2.2: "見出し直後の最初の bullet block" only). It is
    /// never parsed as an attribute; it is silently left as body text. This
    /// warning surfaces that so the author can move the line back to right
    /// after the heading instead of losing the attribute unnoticed.
    AttributeAfterBody,
    /// Requirement tree (SPEC-TREE-001): an `- order:` / `- order@<parent>:`
    /// value is not a non-negative integer; the order is treated as
    /// unspecified. `detail` is the offending attribute text (`key: value`).
    InvalidOrder,
    /// Requirement tree (SPEC-TREE-001): a `- kind:` value is not one of
    /// `leaf` / `group` / `decision` / `select`; the declaration is ignored.
    /// `detail` is the offending value.
    InvalidKind,
    /// Requirement tree (§2.1.1): a `- condition:` / `- condition@<parent>:`
    /// line has no label; the declaration is ignored. `detail` is the key.
    EmptyCondition,
    /// An item's heading uses an id prefix that belongs to a different layer
    /// than the document's, with no `- layer:` attribute to say the item
    /// really lives there. The item is still created on the document's layer
    /// (so its place in the V-model is probably not what the author meant);
    /// `detail` is `<prefix>|<prefix's layer(s)>|<document layer>`.
    LayerPrefixMismatch,
    /// Requirement tree: an `- order@<parent>:` / `- condition@<parent>:` line
    /// names a parent that is not in the item's `- parent:` list, so the value
    /// is never used. `detail` is the offending key (`order@X`).
    AttrUnknownParent,
}

/// A non-fatal issue found while parsing (§2.2/§2.3). Parsing never fails
/// outright — every warning corresponds to a heading that is simply not
/// turned into an item (or, for a duplicate, not turned into a *second*
/// item).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseWarning {
    pub kind: ParseWarningKind,
    /// 1-based line number of the offending heading (or, for an
    /// item-interior warning — `AcLabelPositional`/`AcDuplicateLabel`/
    /// `EmptyReason` — the item's own heading line: pinpointing the exact
    /// interior line is not worth a second line-number pass for a
    /// non-fatal warning).
    pub line: usize,
    /// The heading's full trimmed text, for the caller to build a message.
    pub heading: String,
    /// For [`ParseWarningKind::DuplicateId`], the id that was duplicated.
    /// For an item-interior M2 warning, the owning item's id. `None` for
    /// [`ParseWarningKind::IdLikeHeadingIgnored`].
    pub id: Option<String>,
    /// Extra context for an M2 item-interior warning: the assigned/
    /// duplicated AC label (`AcLabelPositional`/`AcDuplicateLabel`), the
    /// empty attribute's key (`EmptyReason`, e.g. `"derived"` /
    /// `"waive-verify"`), or the misplaced attribute's key
    /// (`AttributeAfterBody`, e.g. `"priority"` / `"assignee"`). `None` for
    /// the M1 warning kinds.
    pub detail: Option<String>,
}

impl std::fmt::Display for ParseWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.kind {
            ParseWarningKind::IdLikeHeadingIgnored => write!(
                f,
                "line {}: ID-like heading ignored: \"{}\"",
                self.line, self.heading
            ),
            ParseWarningKind::DuplicateId => write!(
                f,
                "line {}: duplicate id \"{}\" ignored: \"{}\"",
                self.line,
                self.id.as_deref().unwrap_or(""),
                self.heading
            ),
            ParseWarningKind::AcLabelPositional => write!(
                f,
                "line {}: item \"{}\" acceptance bullet has no label, assigned \"{}\" by position",
                self.line,
                self.id.as_deref().unwrap_or(""),
                self.detail.as_deref().unwrap_or("")
            ),
            ParseWarningKind::AcDuplicateLabel => write!(
                f,
                "line {}: item \"{}\" duplicate acceptance label \"{}\" ignored",
                self.line,
                self.id.as_deref().unwrap_or(""),
                self.detail.as_deref().unwrap_or("")
            ),
            ParseWarningKind::EmptyReason => write!(
                f,
                "line {}: item \"{}\" attribute \"{}\" has an empty reason, ignored",
                self.line,
                self.id.as_deref().unwrap_or(""),
                self.detail.as_deref().unwrap_or("")
            ),
            ParseWarningKind::AttributeAfterBody => write!(
                f,
                "line {}: item \"{}\" attribute line \"{}\" appears after body text and is \
                 ignored (attribute lines must be in the first bullet block right after the \
                 heading)",
                self.line,
                self.id.as_deref().unwrap_or(""),
                self.detail.as_deref().unwrap_or("")
            ),
            ParseWarningKind::InvalidOrder => write!(
                f,
                "line {}: item \"{}\" has an invalid order ({}), treated as unspecified \
                 (expected a non-negative integer)",
                self.line,
                self.id.as_deref().unwrap_or(""),
                self.detail.as_deref().unwrap_or("")
            ),
            ParseWarningKind::InvalidKind => write!(
                f,
                "line {}: item \"{}\" has an invalid kind \"{}\", ignored (expected \
                 leaf, group, decision or select)",
                self.line,
                self.id.as_deref().unwrap_or(""),
                self.detail.as_deref().unwrap_or("")
            ),
            ParseWarningKind::EmptyCondition => write!(
                f,
                "line {}: item \"{}\" has an empty condition (\"{}\"), ignored",
                self.line,
                self.id.as_deref().unwrap_or(""),
                self.detail.as_deref().unwrap_or("")
            ),
            ParseWarningKind::LayerPrefixMismatch => {
                let detail = self.detail.as_deref().unwrap_or("");
                let mut parts = detail.splitn(3, '|');
                let prefix = parts.next().unwrap_or("");
                let prefix_layers = parts.next().unwrap_or("");
                let doc_layer = parts.next().unwrap_or("");
                write!(
                    f,
                    "line {}: item \"{}\" uses the {} prefix \"{}\" but this document is layer \
                     \"{}\"; it is created on \"{}\". Add `- layer: {}` to place it on its own \
                     layer, or use a prefix of \"{}\"",
                    self.line,
                    self.id.as_deref().unwrap_or(""),
                    prefix_layers,
                    prefix,
                    doc_layer,
                    doc_layer,
                    prefix_layers.split(',').next().unwrap_or(""),
                    doc_layer
                )
            }
            ParseWarningKind::AttrUnknownParent => write!(
                f,
                "line {}: item \"{}\" has \"{}\" but its target is not in its `- parent:` list, \
                 so it is never used (add the target to `- parent:` or remove the line)",
                self.line,
                self.id.as_deref().unwrap_or(""),
                self.detail.as_deref().unwrap_or("")
            ),
        }
    }
}

/// [`parse_layer_body`]'s result: the parsed items (in document order) plus
/// warnings (in document order).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LayerParseResult {
    pub items: Vec<ParsedItem>,
    pub warnings: Vec<ParseWarning>,
}

/// Parses `body` (a layer document's Markdown body, already stripped of any
/// YAML frontmatter — e.g. via [`super::split::split`]) into item
/// definitions.
///
/// `doc_layer` is the document's own `layer` (frontmatter `layer: <id>`), used
/// only to fill each item's `effective_layer` when it has no `- layer:`
/// override of its own (§2.3: `sub.layer.or(doc.layer)`).
///
/// `prefix_table` is the effective ID-prefix allow-list per layer id (see
/// [`default_prefix_table`], built from [`super::layer::id_prefixes_for`]).
/// Recognition matches a heading's leading ID against the **union** of every
/// layer's prefixes in `prefix_table`, not just `doc_layer`'s own list: a
/// single document may mix items from paired layers via `- layer:`
/// overrides (§2.2's worked example puts a `basic_spec`-prefixed `SPEC-012`
/// and a `system_test`-prefixed `ST-040` item in the same body).
pub fn parse_layer_body(
    body: &str,
    doc_layer: Option<&str>,
    prefix_table: &HashMap<String, Vec<String>>,
) -> LayerParseResult {
    let allowed: HashSet<&str> = prefix_table
        .values()
        .flat_map(|prefixes| prefixes.iter().map(String::as_str))
        .collect();

    let headings = collect_all_heading_bounds(body);
    let id_matches: Vec<Option<IdMatch>> = headings
        .iter()
        .map(|h| match_item_id(&h.text, &allowed))
        .collect();

    let line_starts = compute_line_starts(body);

    let mut items = Vec::new();
    let mut warnings = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    for (i, heading) in headings.iter().enumerate() {
        let Some(id_match) = &id_matches[i] else {
            if is_id_like_but_disallowed(&heading.text, &allowed) {
                warnings.push(ParseWarning {
                    kind: ParseWarningKind::IdLikeHeadingIgnored,
                    line: line_number(&line_starts, heading.start),
                    heading: heading.text.clone(),
                    id: None,
                    detail: None,
                });
            }
            continue;
        };

        let start_line = line_number(&line_starts, heading.start);

        if !seen_ids.insert(id_match.id.clone()) {
            warnings.push(ParseWarning {
                kind: ParseWarningKind::DuplicateId,
                line: start_line,
                heading: heading.text.clone(),
                id: Some(id_match.id.clone()),
                detail: None,
            });
            continue;
        }

        // Body ends at the next heading that is itself an item (any level —
        // items never implicitly nest), or a non-item heading whose level is
        // <= this item's own level (§2.2).
        let end_byte = headings[i + 1..]
            .iter()
            .zip(id_matches[i + 1..].iter())
            .find(|(h, m)| m.is_some() || h.level <= heading.level)
            .map(|(h, _)| h.start)
            .unwrap_or(body.len());

        let heading_line_end = find_heading_line_end(body, heading.start).min(end_byte);
        let fragment = &body[heading_line_end..end_byte];
        let mut parsed_fragment = parse_item_body_full(fragment);
        let def_statement_for_ac = hashed_def_statement(&parsed_fragment);
        for ac in &mut parsed_fragment.acceptance {
            ac.ac_hash = compute_ac_hash(&id_match.title, &def_statement_for_ac, &ac.text);
        }

        for w in &parsed_fragment.item_warnings {
            warnings.push(ParseWarning {
                kind: w.kind,
                line: start_line,
                heading: heading.text.clone(),
                id: Some(id_match.id.clone()),
                detail: w.detail.clone(),
            });
        }

        for key in unknown_parent_attr_keys(&parsed_fragment.ext) {
            warnings.push(ParseWarning {
                kind: ParseWarningKind::AttrUnknownParent,
                line: start_line,
                heading: heading.text.clone(),
                id: Some(id_match.id.clone()),
                detail: Some(key),
            });
        }

        let end_line = if end_byte > 0 {
            line_number(&line_starts, end_byte - 1)
        } else {
            start_line
        };

        let effective_layer = parsed_fragment
            .attrs
            .layer
            .clone()
            .or_else(|| doc_layer.map(str::to_string));

        if parsed_fragment.attrs.layer.is_none() {
            if let Some(doc_layer) = doc_layer {
                if let Some(detail) = prefix_layer_mismatch(&id_match.id, doc_layer, prefix_table) {
                    warnings.push(ParseWarning {
                        kind: ParseWarningKind::LayerPrefixMismatch,
                        line: start_line,
                        heading: heading.text.clone(),
                        id: Some(id_match.id.clone()),
                        detail: Some(detail),
                    });
                }
            }
        }

        let body_hash = compute_body_hash(
            &id_match.title,
            &parsed_fragment.statement,
            &parsed_fragment.attrs,
        );
        let def_hash = compute_def_hash(
            &id_match.title,
            &def_statement_for_ac,
            &parsed_fragment.acceptance,
        );

        items.push(ParsedItem {
            id: id_match.id.clone(),
            title: id_match.title.clone(),
            heading_level: heading.level,
            start_line,
            end_line,
            attrs: parsed_fragment.attrs,
            statement: parsed_fragment.statement,
            def_statement: parsed_fragment.def_statement,
            effective_layer,
            body_hash,
            ext_attrs: parsed_fragment.ext,
            acceptance: parsed_fragment.acceptance,
            def_hash,
        });
    }

    LayerParseResult { items, warnings }
}

/// `Some("<prefix>|<layers>|<doc layer>")` when `id`'s prefix is not one of
/// `doc_layer`'s own prefixes although it is another layer's. `None` when the
/// prefix is the document layer's, or when `doc_layer` has no prefix list
/// (an unknown layer id: there is nothing to compare against).
fn prefix_layer_mismatch(
    id: &str,
    doc_layer: &str,
    prefix_table: &HashMap<String, Vec<String>>,
) -> Option<String> {
    let own = prefix_table.get(doc_layer)?;
    let prefix = id_prefix_of(id);
    if own.iter().any(|p| p == prefix) {
        return None;
    }
    let mut owners: Vec<&str> = prefix_table
        .iter()
        .filter(|(_, prefixes)| prefixes.iter().any(|p| p == prefix))
        .map(|(layer, _)| layer.as_str())
        .collect();
    if owners.is_empty() {
        return None;
    }
    owners.sort_unstable();
    Some(format!("{prefix}|{}|{doc_layer}", owners.join(",")))
}

/// `order@X` / `condition@X` keys whose `X` is not in the item's declared
/// `- parent:` list, sorted.
fn unknown_parent_attr_keys(ext: &ExtAttrs) -> Vec<String> {
    let mut keys: Vec<String> = ext
        .tree_order_per_parent
        .keys()
        .map(|p| ("order", p))
        .chain(
            ext.tree_condition_per_parent
                .keys()
                .map(|p| ("condition", p)),
        )
        .filter(|(_, target)| !ext.tree_parents.iter().any(|p| p == *target))
        .map(|(kind, target)| format!("{kind}@{target}"))
        .collect();
    keys.sort();
    keys
}

/// Sets `covers` of the items of a plan from its body (see
/// [`SubItem::covers`](super::SubItem)). The items are known by now, so the
/// prefixes of their ids are the ones to look for.
pub(super) fn read_covers(doc: &mut super::DocMetadata, body: &str) {
    if doc.doc_type != crate::storage::plan_links::PLAN_DOC_TYPE || !body.contains("covers") {
        return;
    }
    let items = || doc.verification.iter().flat_map(|v| &v.items);
    let prefixes: Vec<String> = items()
        .flat_map(|item| &item.sub_items)
        .filter_map(|sub| Some(id_prefix_of(sub.stable_id.as_deref()?).to_string()))
        .collect();
    let table = HashMap::from([(String::new(), prefixes)]);
    let mut covers: HashMap<String, Vec<String>> = HashMap::new();
    for item in parse_layer_body(body, doc.layer.as_deref(), &table).items {
        covers.entry(item.id).or_insert(item.ext_attrs.covers);
    }
    let subs = doc
        .verification
        .iter_mut()
        .flat_map(|v| &mut v.items)
        .flat_map(|item| &mut item.sub_items);
    for sub in subs {
        let id = sub.stable_id.as_deref().unwrap_or_default();
        sub.covers = covers.get(id).cloned().unwrap_or_default();
    }
}

/// Convenience: the effective ID-prefix table for every layer in `registry`
/// (built-ins + valid `[[trace.layer]]` declarations, wiki/260 §2.1,
/// M2-01), merged with `config_id_prefixes` (`[trace.id_prefixes]`) via
/// [`LayerRegistry::id_prefixes_for`]. This is what [`parse_layer_body`]
/// expects.
pub fn default_prefix_table(
    registry: &LayerRegistry,
    config_id_prefixes: &HashMap<String, Vec<String>>,
) -> HashMap<String, Vec<String>> {
    registry
        .all()
        .iter()
        .map(|l| {
            (
                l.id.clone(),
                registry.id_prefixes_for(&l.id, config_id_prefixes),
            )
        })
        .collect()
}

// -- ID matching (§2.2) --

/// The ID prefix at the very start of `text`: the longest run of ASCII
/// uppercase letters and digits that begins with a letter (`RB2` in
/// `RB2-001`, `FR` in `FR-LOGIN-01`). Empty when `text` does not start with
/// an ASCII uppercase letter.
///
/// This is the one definition of the prefix grammar: heading recognition,
/// the ID-like warning, the layer-prefix check and the config validation of
/// `[trace.id_prefixes]` all go through it, so a prefix that can be
/// registered is a prefix that is recognized.
pub fn id_prefix_of(text: &str) -> &str {
    let bytes = text.as_bytes();
    if !bytes.first().is_some_and(u8::is_ascii_uppercase) {
        return "";
    }
    let len = bytes
        .iter()
        .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        .count();
    &text[..len]
}

/// Whether `prefix` is one a heading can be matched against: non-empty and
/// made up entirely of the [`id_prefix_of`] grammar. Anything else (lowercase,
/// a leading digit, `-`/`_`/space, non-ASCII) can be written to
/// `[trace.id_prefixes]` but never matches a heading.
pub fn is_parseable_id_prefix(prefix: &str) -> bool {
    !prefix.is_empty() && id_prefix_of(prefix) == prefix
}

struct IdMatch {
    id: String,
    title: String,
}

/// Matches an item ID at the very start of `heading_text`. Grammar (§2.2):
/// `<allowed-prefix>-<digits>[a-z]?` or
/// `<allowed-prefix>-<alnum>-...-<digits>[a-z]?` — i.e. prefix, then one or
/// more `-`-separated alphanumeric segments, where the *last* segment must be
/// digits with an optional single trailing lowercase letter. Returns `None`
/// (no item) when the prefix is not in `allowed`, or the grammar does not
/// match at all (the heading is then either ordinary or, per
/// [`is_id_like_but_disallowed`], warned about as ID-like).
///
/// The prefix is [`id_prefix_of`] the heading — everything up to the first
/// character that is not an uppercase letter or a digit — so it may contain
/// digits (`RB2-001` under a registered `RB2`). That run is the longest
/// candidate there is, and the only one: a prefix must be followed by `-`,
/// which no shorter cut of the run is (`RB2-001` is never `RB` + `2-001`).
/// With both `RB` and `RB2` registered each heading therefore resolves to
/// the longer prefix whenever it is the one written.
fn match_item_id(heading_text: &str, allowed: &HashSet<&str>) -> Option<IdMatch> {
    let prefix = id_prefix_of(heading_text);
    if prefix.is_empty() || !allowed.contains(prefix) {
        return None;
    }
    let rest = &heading_text[prefix.len()..];
    let after_dash = rest.strip_prefix('-')?;

    let bytes = after_dash.as_bytes();
    let mut pos = 0usize;
    let mut last_seg_start;
    let mut last_seg_end;
    loop {
        let seg_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_alphanumeric() {
            pos += 1;
        }
        if pos == seg_start {
            // Empty segment (e.g. a bare trailing '-' with no alnum after
            // it) — not a valid ID.
            return None;
        }
        last_seg_start = seg_start;
        last_seg_end = pos;

        let next_starts_another_segment = pos < bytes.len()
            && bytes[pos] == b'-'
            && pos + 1 < bytes.len()
            && bytes[pos + 1].is_ascii_alphanumeric();
        if next_starts_another_segment {
            pos += 1; // consume '-', loop again for the next segment
            continue;
        }
        break;
    }

    let last_seg = &after_dash[last_seg_start..last_seg_end];
    if !is_final_id_segment(last_seg) {
        return None;
    }

    let id_end_in_rest = 1 + pos; // the leading '-' plus every consumed segment
    let id = format!("{prefix}{}", &rest[..id_end_in_rest]);
    let mut remainder = &rest[id_end_in_rest..];
    // ID 直後の ':' '.' は区切りとして許容する (§2.2).
    if let Some(r) = remainder
        .strip_prefix(':')
        .or_else(|| remainder.strip_prefix('.'))
    {
        remainder = r;
    }
    Some(IdMatch {
        id,
        title: remainder.trim().to_string(),
    })
}

/// The final `-`-separated segment of a candidate ID must be digits with an
/// optional single trailing lowercase ASCII letter (`003`, `001a`, but not
/// `003A`, `abc`, or `01ab`).
fn is_final_id_segment(seg: &str) -> bool {
    let digit_count = seg.chars().take_while(char::is_ascii_digit).count();
    if digit_count == 0 {
        return false;
    }
    match seg.len() - digit_count {
        0 => true,
        1 => seg.as_bytes()[digit_count].is_ascii_lowercase(),
        _ => false,
    }
}

/// §2.2's warning heuristic: a heading whose prefix ([`id_prefix_of`], with
/// at least 2 leading uppercase letters) is *not* an allowed prefix but is
/// ID-like, i.e. either
///
/// - immediately followed by `-<digit>` (`HTTP-2`, `UTF-8`, `ISO-26262`,
///   `RB2-001`), or
/// - the heading's start matches [`match_item_id`]'s full grammar once that
///   prefix is treated as allowed (`RQ-VGAP-001`, `RB4-P-001`, the
///   multi-segment form).
///
/// The prefix is the same one [`match_item_id`] looks up, so the two never
/// disagree about what a heading's prefix is: `RB2-001` under a registered
/// `RB` (but not `RB2`) is an unregistered `RB2`, and is warned about.
///
/// An *allowed* prefix followed by a malformed ID body (e.g. `REQ-abc`) is
/// left as a silent ordinary heading, not a warning, since §2.2 only calls
/// out the "not in the allow list" case. A single leading letter (`A-1`,
/// `X86-64`) is too common in ordinary headings to warn about.
fn is_id_like_but_disallowed(heading_text: &str, allowed: &HashSet<&str>) -> bool {
    let prefix = id_prefix_of(heading_text);
    let leading_letters = prefix.bytes().take_while(u8::is_ascii_uppercase).count();
    if leading_letters < 2 || allowed.contains(prefix) {
        return false;
    }
    let digit_after_dash = heading_text[prefix.len()..]
        .strip_prefix('-')
        .and_then(|rest| rest.as_bytes().first().copied())
        .is_some_and(|b: u8| b.is_ascii_digit());
    digit_after_dash || match_item_id(heading_text, &HashSet::from([prefix])).is_some()
}

// -- Attribute-line parsing (§2.2) --

/// Splits an item's fragment (everything after its own heading line, up to
/// the next terminating heading) into its known attributes and remaining
/// body text ("statement").
fn parse_item_body(fragment: &str) -> (ItemAttrs, String) {
    let lines = split_physical_lines(fragment);
    let mut attrs = ItemAttrs::default();
    let mut removed = vec![false; lines.len()];

    // Only the *first* contiguous bullet-list block immediately following
    // the heading (blank lines before it are fine) is ever scanned for
    // attributes (§2.2: "見出し直後（空行可）の連続した箇条書き"). A blank
    // line breaks the block (design decision, locked by tests): once inside
    // the block, only a strictly consecutive run of bullet lines counts.
    if let Some(first_nonblank) = lines.iter().position(|l| !l.trim().is_empty()) {
        if is_bullet_line(lines[first_nonblank]) {
            let mut idx = first_nonblank;
            while idx < lines.len() && is_bullet_line(lines[idx]) {
                if apply_attr_line(lines[idx], &mut attrs) {
                    removed[idx] = true;
                }
                idx += 1;
            }
        }
    }

    let statement: String = lines
        .iter()
        .zip(removed.iter())
        .filter(|(_, removed)| !**removed)
        .map(|(line, _)| *line)
        .collect();

    (attrs, statement.trim().to_string())
}

pub(crate) fn is_bullet_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("- ") || trimmed.starts_with("* ") || trimmed.starts_with("+ ")
}

/// Applies one bullet line as an attribute if its key is known. Returns
/// `true` (and mutates `attrs`) iff it was a known-key line, in which case
/// the caller removes it from the item's `statement`; unknown keys and
/// malformed lines (no `:`) are left as body content (§2.2).
fn apply_attr_line(line: &str, attrs: &mut ItemAttrs) -> bool {
    let trimmed = line.trim_start();
    let content = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))
        .unwrap_or(trimmed);
    let Some((key, value)) = content.split_once(':') else {
        return false;
    };
    let value = value.trim();
    match key.trim() {
        "refines" => {
            attrs.refines.extend(split_csv(value));
            true
        }
        "verifies" => {
            attrs.verifies.extend(split_csv(value));
            true
        }
        "layer" => {
            attrs.layer = Some(value.to_string());
            true
        }
        "priority" => {
            attrs.priority = Some(value.to_string());
            true
        }
        "method" => {
            attrs.method = Some(value.to_string());
            true
        }
        "test" => {
            attrs.test_refs.push(value.to_string());
            true
        }
        // Requirement-tree keys are parsed into `ExtAttrs` (keeping
        // `ItemAttrs` frozen at the M1 key set); here they are only stripped
        // from the M1 `statement`, so `body_hash` — which is built from
        // `statement` + `attrs_repr` — never reacts to a re-parenting
        // (REQ-TREE-013).
        key if is_tree_attr_key(key) => true,
        _ => false,
    }
}

/// `true` for the requirement-tree attribute keys: `parent`, `order`,
/// `order@<parent_id>`, `kind`, `condition` and `condition@<parent_id>`
/// (SPEC-TREE-001).
fn is_tree_attr_key(key: &str) -> bool {
    matches!(key, "parent" | "order" | "kind" | "condition")
        || key.starts_with("order@")
        || key.starts_with("condition@")
}

fn split_csv(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

// -- M2 extended attribute-line / acceptance-block parsing (§2.2) --

/// One non-fatal, item-interior issue found while parsing an item's M2
/// attributes/acceptance block — turned into a full [`ParseWarning`] by the
/// caller ([`parse_layer_body`]), which has the item's heading/line/id.
struct ItemWarningRaw {
    kind: ParseWarningKind,
    detail: Option<String>,
}

/// [`parse_item_body_full`]'s result.
struct ParsedFragment {
    /// M1 attributes (unchanged behavior — feeds `body_hash`).
    attrs: ItemAttrs,
    /// M1 statement (unchanged behavior — feeds `body_hash`, E14).
    statement: String,
    /// Statement with **both** M1 and M2 attribute lines removed, and the
    /// acceptance-criteria block (if any) removed — feeds `def_hash`/
    /// `ac_hash` (§2.4).
    def_statement: String,
    ext: ExtAttrs,
    acceptance: Vec<ParsedAc>,
    item_warnings: Vec<ItemWarningRaw>,
}

/// Extends [`parse_item_body`]'s M1-only pass with M2's extended attributes
/// and acceptance-criteria block (wiki/260-vmodel-m2-design.md §2.2),
/// **without** changing what M1's own pass produces (`attrs`/`statement`,
/// both computed exactly as `parse_item_body` would — this function calls
/// it internally rather than duplicating its logic, so the two can never
/// drift apart).
fn parse_item_body_full(fragment: &str) -> ParsedFragment {
    let (attrs, statement) = parse_item_body(fragment);

    let lines = split_physical_lines(fragment);
    let mut ext = ExtAttrs::default();
    let mut item_warnings = Vec::new();
    let mut removed_ext = vec![false; lines.len()];

    // Same block-extent rule as M1's own pass (first contiguous bullet-list
    // block right after the heading) — re-derived here rather than shared
    // with `parse_item_body`, since the M1 pass's `removed` mask (which
    // lines are attribute lines) is not returned to callers. `block_end`
    // (one past the last line still inside that leading block) is also
    // kept — the `AttributeAfterBody` scan below needs it to know which
    // lines are "outside" the recognized attribute block at all, including
    // unknown-key bullets inside the block itself (which never warn).
    let mut block_end = 0usize;
    if let Some(first_nonblank) = lines.iter().position(|l| !l.trim().is_empty()) {
        if is_bullet_line(lines[first_nonblank]) {
            let mut idx = first_nonblank;
            while idx < lines.len() && is_bullet_line(lines[idx]) {
                if let Some(outcome) = apply_extended_attr_line(lines[idx], &mut ext) {
                    removed_ext[idx] = true;
                    match outcome {
                        ExtAttrOutcome::Stored => {}
                        ExtAttrOutcome::EmptyReason(key) => {
                            item_warnings.push(ItemWarningRaw {
                                kind: ParseWarningKind::EmptyReason,
                                detail: Some(key),
                            });
                        }
                        ExtAttrOutcome::InvalidOrder(text) => {
                            item_warnings.push(ItemWarningRaw {
                                kind: ParseWarningKind::InvalidOrder,
                                detail: Some(text),
                            });
                        }
                        ExtAttrOutcome::InvalidKind(value) => {
                            item_warnings.push(ItemWarningRaw {
                                kind: ParseWarningKind::InvalidKind,
                                detail: Some(value),
                            });
                        }
                        ExtAttrOutcome::EmptyCondition(key) => {
                            item_warnings.push(ItemWarningRaw {
                                kind: ParseWarningKind::EmptyCondition,
                                detail: Some(key),
                            });
                        }
                    }
                }
                idx += 1;
            }
            block_end = idx;
        }
    }

    // M3 (t377.5): a bullet line shaped like a known attribute key, found
    // *outside* the leading block above, means the author wrote it after
    // body prose (or after a blank line broke the contiguous run) — it was
    // never parsed as an attribute, and would otherwise be lost silently.
    // Only the first such line is reported per item (one actionable warning
    // is enough; a flood of them for every misplaced line adds noise
    // without adding information).
    if let Some(key) = lines
        .iter()
        .skip(block_end)
        .find_map(|line| known_attr_key(line))
    {
        item_warnings.push(ItemWarningRaw {
            kind: ParseWarningKind::AttributeAfterBody,
            detail: Some(key),
        });
    }

    // M1's own removal mask, recomputed the same way `parse_item_body` does
    // internally (cheap — a handful of short lines), so `def_statement` can
    // combine it with `removed_ext` above without `parse_item_body` having
    // to expose its private mask.
    let mut removed_m1 = vec![false; lines.len()];
    {
        let mut probe_attrs = ItemAttrs::default();
        if let Some(first_nonblank) = lines.iter().position(|l| !l.trim().is_empty()) {
            if is_bullet_line(lines[first_nonblank]) {
                let mut idx = first_nonblank;
                while idx < lines.len() && is_bullet_line(lines[idx]) {
                    if apply_attr_line(lines[idx], &mut probe_attrs) {
                        removed_m1[idx] = true;
                    }
                    idx += 1;
                }
            }
        }
    }

    let acceptance_block = find_acceptance_block(&lines);
    let mut removed_ac = vec![false; lines.len()];
    if let Some(block) = &acceptance_block {
        for flag in &mut removed_ac[block.start_idx..block.end_idx] {
            *flag = true;
        }
    }

    let def_statement: String = lines
        .iter()
        .enumerate()
        .filter(|(i, _)| !removed_m1[*i] && !removed_ext[*i] && !removed_ac[*i])
        .map(|(_, line)| *line)
        .collect();
    let def_statement = def_statement.trim().to_string();

    let mut acceptance = Vec::new();
    if let Some(block) = acceptance_block {
        let mut seen_labels: HashSet<String> = HashSet::new();
        let mut position = 0usize;
        for raw in &block.raw_items {
            position += 1;
            let (label, text, positional) = match extract_ac_label(raw) {
                Some((label, text)) => (label, text, false),
                None => (format!("AC{position}"), raw.trim().to_string(), true),
            };
            if !seen_labels.insert(label.clone()) {
                item_warnings.push(ItemWarningRaw {
                    kind: ParseWarningKind::AcDuplicateLabel,
                    detail: Some(label.clone()),
                });
                continue;
            }
            if positional {
                item_warnings.push(ItemWarningRaw {
                    kind: ParseWarningKind::AcLabelPositional,
                    detail: Some(label.clone()),
                });
            }
            let kind = classify_ac_kind(&text);
            // `ac_hash` needs the item's `title` (§2.4), not yet known here
            // (this function only sees the fragment after the heading) —
            // filled in by the caller (`parse_layer_body`) via
            // `compute_ac_hash` once `title` is available.
            acceptance.push(ParsedAc {
                label,
                kind,
                text,
                ac_hash: String::new(),
            });
        }
    }

    ParsedFragment {
        attrs,
        statement,
        def_statement,
        ext,
        acceptance,
        item_warnings,
    }
}

/// Outcome of successfully matching an M2 extended attribute key.
enum ExtAttrOutcome {
    /// Matched and stored.
    Stored,
    /// Matched but the reason was empty (`derived`/`waive-verify`/
    /// `waive-refine`) — the attribute is *not* stored; `String` is the key
    /// name for the warning.
    EmptyReason(String),
    /// A requirement-tree `order` / `order@<parent>` value that is not a
    /// `u32`; `String` is the offending `key: value` text.
    InvalidOrder(String),
    /// A requirement-tree `kind` value outside leaf/group/decision/select;
    /// `String` is the offending value.
    InvalidKind(String),
    /// A requirement-tree `condition` / `condition@<parent>` line with no
    /// label; `String` is the key.
    EmptyCondition(String),
}

/// Applies one bullet line as an M2 extended attribute if its key is known.
/// Mirrors [`apply_attr_line`]'s contract (returns `None` for an unknown key
/// or a malformed line, in which case the caller leaves the line as body
/// content) but for the M2/M3 key set (`rationale`/`derived`/`waive-verify`/
/// `waive-refine`/`from`/`assignee`/`needs`).
/// Every bullet-line attribute key this parser recognizes, M1
/// ([`apply_attr_line`]) and M2/M3 ([`apply_extended_attr_line`]) combined —
/// shared by [`parse_item_body_full`]'s `AttributeAfterBody` scan, which
/// needs to recognize a known key *without* mutating any `attrs`/`ext`
/// state (the line is, by construction, outside the block that's ever
/// allowed to apply it).
const KNOWN_ATTR_KEYS: &[&str] = &[
    "refines",
    "verifies",
    "layer",
    "priority",
    "method",
    "test",
    "rationale",
    "derived",
    "waive-verify",
    "waive-refine",
    "from",
    "assignee",
    "milestone",
    "covers",
    "mock",
    "golden",
    "viewport",
    "capture_method",
    "environment",
    "needs",
    "parent",
    "order",
    "kind",
    "condition",
];

/// Returns the attribute key name iff `line` is a bullet line whose key
/// (text before the first `:`) is one of [`KNOWN_ATTR_KEYS`] — regardless of
/// whether the value is empty, used only to detect a misplaced attribute
/// line for the `AttributeAfterBody` warning (§2.2's rule already governs
/// whether a correctly-placed line like this is actually applied).
pub(crate) fn known_attr_key(line: &str) -> Option<String> {
    if !is_bullet_line(line) {
        return None;
    }
    let trimmed = line.trim_start();
    let content = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))
        .unwrap_or(trimmed);
    let (key, _) = content.split_once(':')?;
    let key = key.trim();
    if key.starts_with("order@") || key.starts_with("condition@") {
        return Some(key.to_string());
    }
    KNOWN_ATTR_KEYS
        .iter()
        .find(|k| **k == key)
        .map(|k| k.to_string())
}

fn apply_extended_attr_line(line: &str, ext: &mut ExtAttrs) -> Option<ExtAttrOutcome> {
    let trimmed = line.trim_start();
    let content = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))
        .unwrap_or(trimmed);
    let (key, value) = content.split_once(':')?;
    let key = key.trim();
    let value = value.trim();
    match key {
        "rationale" => {
            ext.rationale = Some(value.to_string());
            Some(ExtAttrOutcome::Stored)
        }
        "derived" => {
            if value.is_empty() {
                Some(ExtAttrOutcome::EmptyReason("derived".to_string()))
            } else {
                ext.derived = Some(value.to_string());
                Some(ExtAttrOutcome::Stored)
            }
        }
        "waive-verify" | "waive-refine" => {
            let axis = if key == "waive-verify" {
                "verify"
            } else {
                "refine"
            };
            if value.is_empty() {
                Some(ExtAttrOutcome::EmptyReason(key.to_string()))
            } else {
                ext.waivers.push(Waiver {
                    axis: axis.to_string(),
                    reason: value.to_string(),
                });
                Some(ExtAttrOutcome::Stored)
            }
        }
        "from" => {
            ext.from = Some(value.to_string());
            Some(ExtAttrOutcome::Stored)
        }
        "assignee" => {
            ext.assignee = Some(value.to_string());
            Some(ExtAttrOutcome::Stored)
        }
        "milestone" => {
            // An empty value clears (last-line-wins), it never stores `Some("")`.
            ext.milestone = (!value.is_empty()).then(|| value.to_string());
            Some(ExtAttrOutcome::Stored)
        }
        "covers" => {
            for id in split_csv(value) {
                if !ext.covers.contains(&id) {
                    ext.covers.push(id);
                }
            }
            Some(ExtAttrOutcome::Stored)
        }
        // REQ-GUI-REQ-001: like `milestone`, an empty value clears
        // (last-line-wins) rather than storing `Some("")`.
        "mock" => {
            ext.mock = (!value.is_empty()).then(|| value.to_string());
            Some(ExtAttrOutcome::Stored)
        }
        "golden" => {
            ext.golden = (!value.is_empty()).then(|| value.to_string());
            Some(ExtAttrOutcome::Stored)
        }
        "viewport" => {
            ext.viewport = (!value.is_empty()).then(|| value.to_string());
            Some(ExtAttrOutcome::Stored)
        }
        "capture_method" => {
            ext.capture_method = (!value.is_empty()).then(|| value.to_string());
            Some(ExtAttrOutcome::Stored)
        }
        "environment" => {
            ext.environment = (!value.is_empty()).then(|| value.to_string());
            Some(ExtAttrOutcome::Stored)
        }
        "needs" => {
            ext.needs = Some(
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect(),
            );
            Some(ExtAttrOutcome::Stored)
        }
        "parent" => {
            for parent in split_csv(value) {
                if !ext.tree_parents.contains(&parent) {
                    ext.tree_parents.push(parent);
                }
            }
            Some(ExtAttrOutcome::Stored)
        }
        "order" => match value.parse::<u32>() {
            Ok(n) => {
                ext.tree_order = Some(n);
                Some(ExtAttrOutcome::Stored)
            }
            Err(_) => {
                ext.tree_order = None;
                Some(ExtAttrOutcome::InvalidOrder(format!("order: {value}")))
            }
        },
        "kind" => match TreeKindDecl::parse(value) {
            Some(decl) => {
                ext.tree_kind_decl = Some(decl);
                Some(ExtAttrOutcome::Stored)
            }
            None => {
                ext.tree_kind_decl = None;
                Some(ExtAttrOutcome::InvalidKind(value.to_string()))
            }
        },
        "condition" => {
            if value.is_empty() {
                ext.tree_condition = None;
                Some(ExtAttrOutcome::EmptyCondition("condition".to_string()))
            } else {
                ext.tree_condition = Some(value.to_string());
                Some(ExtAttrOutcome::Stored)
            }
        }
        _ if key.starts_with("condition@") => {
            let parent_id = key["condition@".len()..].trim();
            if parent_id.is_empty() {
                return None;
            }
            if value.is_empty() {
                ext.tree_condition_per_parent.remove(parent_id);
                Some(ExtAttrOutcome::EmptyCondition(format!(
                    "condition@{parent_id}"
                )))
            } else {
                ext.tree_condition_per_parent
                    .insert(parent_id.to_string(), value.to_string());
                Some(ExtAttrOutcome::Stored)
            }
        }
        _ => {
            let parent_id = key.strip_prefix("order@")?.trim();
            if parent_id.is_empty() {
                return None;
            }
            match value.parse::<u32>() {
                Ok(n) => {
                    ext.tree_order_per_parent.insert(parent_id.to_string(), n);
                    Some(ExtAttrOutcome::Stored)
                }
                Err(_) => {
                    ext.tree_order_per_parent.remove(parent_id);
                    Some(ExtAttrOutcome::InvalidOrder(format!(
                        "order@{parent_id}: {value}"
                    )))
                }
            }
        }
    }
}

/// One located acceptance-criteria block within an item's fragment lines.
pub(crate) struct AcceptanceBlock {
    /// Index (into the fragment's physical-line array) of the trigger
    /// paragraph line (e.g. "受入基準:").
    pub(crate) start_idx: usize,
    /// One past the last line consumed by the block's bullets.
    pub(crate) end_idx: usize,
    /// Each bullet's raw text (marker stripped, continuation lines joined
    /// with a single space), in source order.
    pub(crate) raw_items: Vec<String>,
}

/// §2.2: a line whose text, once bullet markers, emphasis markers and a
/// trailing `:`/`：` are stripped, case-insensitively equals
/// "受入基準"/"Acceptance criteria"/"Acceptance"/"Acceptance_criteria".
pub(crate) fn is_ac_trigger_line(line: &str) -> bool {
    let t = line.trim();
    let t = t
        .strip_prefix("- ")
        .or_else(|| t.strip_prefix("* "))
        .or_else(|| t.strip_prefix("+ "))
        .unwrap_or(t);
    let t = t.trim();
    let t = t.trim_matches(|c: char| c == '*' || c == '_' || c == '#');
    let t = t.trim();
    let t = t
        .strip_suffix(':')
        .or_else(|| t.strip_suffix('：'))
        .unwrap_or(t);
    let t = t.trim_matches(|c: char| c == '*' || c == '_' || c == '#');
    let t = t.trim();
    t == "受入基準"
        || t.eq_ignore_ascii_case("acceptance criteria")
        || t.eq_ignore_ascii_case("acceptance_criteria")
        || t.eq_ignore_ascii_case("acceptance")
}

/// Finds the first acceptance-criteria block in `lines` (§2.2): a trigger
/// line (see [`is_ac_trigger_line`]) whose next non-blank line is a bullet.
/// A bullet's own continuation lines are any following non-blank,
/// non-bullet lines (§2.2: "字下げした継続行は同じ箇条書きに含める" —
/// indentation itself is not checked beyond "not itself a new bullet",
/// matching how [`is_bullet_line`] already ignores leading whitespace). The
/// block ends at the first blank line after its first bullet, or at the end
/// of `lines`.
pub(crate) fn find_acceptance_block(lines: &[&str]) -> Option<AcceptanceBlock> {
    for i in 0..lines.len() {
        if lines[i].trim().is_empty() || !is_ac_trigger_line(lines[i]) {
            continue;
        }
        let mut j = i + 1;
        while j < lines.len() && lines[j].trim().is_empty() {
            j += 1;
        }
        if j >= lines.len() || !is_bullet_line(lines[j]) {
            continue;
        }
        let mut raw_items = Vec::new();
        let mut k = j;
        while k < lines.len() && is_bullet_line(lines[k]) {
            let mut text = strip_bullet_marker(lines[k]).trim().to_string();
            k += 1;
            while k < lines.len() && !lines[k].trim().is_empty() && !is_bullet_line(lines[k]) {
                text.push(' ');
                text.push_str(lines[k].trim());
                k += 1;
            }
            raw_items.push(text);
        }
        return Some(AcceptanceBlock {
            start_idx: i,
            end_idx: k,
            raw_items,
        });
    }
    None
}

pub(crate) fn strip_bullet_marker(line: &str) -> &str {
    let trimmed = line.trim_start();
    trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))
        .unwrap_or(trimmed)
}

/// Recognizes a leading `AC<digits>:` label (case-insensitive `AC`) at the
/// start of a raw acceptance-bullet text, returning `(label, remaining
/// text)` — `label` is always normalized to `AC<digits>` (uppercase),
/// `text` has the label prefix and its following whitespace trimmed.
fn extract_ac_label(raw: &str) -> Option<(String, String)> {
    if raw.len() < 3 || !raw.is_char_boundary(2) || !raw[..2].eq_ignore_ascii_case("ac") {
        return None;
    }
    let rest = &raw[2..];
    let digit_len = rest.chars().take_while(char::is_ascii_digit).count();
    if digit_len == 0 {
        return None;
    }
    let digits = &rest[..digit_len];
    let after_digits = &rest[digit_len..];
    let after_colon = after_digits.strip_prefix(':')?;
    Some((format!("AC{digits}"), after_colon.trim().to_string()))
}

/// §2.2's kind classification: `Given … When … Then` (case-insensitive, in
/// that order) -> `"gwt"`; starting with `WHEN`/`WHILE`/`WHERE`/`IF`
/// (case-insensitive) and containing `SHALL` -> `"ears"`; otherwise
/// `"text"`.
fn classify_ac_kind(text: &str) -> &'static str {
    let lower = text.to_lowercase();
    if let (Some(gi), Some(wi), Some(ti)) =
        (lower.find("given"), lower.find("when"), lower.find("then"))
    {
        if gi < wi && wi < ti {
            return "gwt";
        }
    }
    let starts_ears = ["when", "while", "where", "if"]
        .iter()
        .any(|kw| lower.trim_start().starts_with(kw));
    if starts_ears && lower.contains("shall") {
        return "ears";
    }
    "text"
}

// -- def_hash / ac_hash normalization (§2.4) --

/// Walks `md` as Markdown (pulldown-cmark) and concatenates the plain text
/// of every text run, inline-code span, and link destination URL — the same
/// normalization §2.4 asks for ("インライン要素をたどり、テキスト・インライン
/// コード・リンク先 URL を連結する"), so emphasis markers, list bullets, and
/// line-wrap differences never affect `def_hash`/`ac_hash`.
fn markdown_plain_text(md: &str) -> String {
    let mut out = String::new();
    for event in MdParser::new(md) {
        match event {
            Event::Text(t) | Event::Code(t) => {
                out.push_str(&t);
                out.push(' ');
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                out.push_str(&dest_url);
                out.push(' ');
            }
            Event::SoftBreak | Event::HardBreak => out.push(' '),
            Event::End(TagEnd::Paragraph)
            | Event::End(TagEnd::Heading(_))
            | Event::End(TagEnd::Item) => {
                out.push(' ');
            }
            _ => {}
        }
    }
    out
}

/// §2.4's full normalization pipeline: Markdown-aware plain-text extraction
/// -> NFKC (`unicode-normalization`) -> collapse consecutive whitespace to a
/// single space -> trim.
fn normalize_markdown_text(md: &str) -> String {
    let plain = markdown_plain_text(md);
    let nfkc: String = plain.nfkc().collect();
    let mut out = String::with_capacity(nfkc.len());
    let mut prev_was_space = false;
    for ch in nfkc.chars() {
        if ch.is_whitespace() {
            if !prev_was_space {
                out.push(' ');
            }
            prev_was_space = true;
        } else {
            out.push(ch);
            prev_was_space = false;
        }
    }
    out.trim().to_string()
}

/// The statement text `def_hash` / `ac_hash` are computed over: the
/// attribute-free `def_statement`, plus — only when the item declares any —
/// its branch labels (`- condition:` / `- condition@<parent>:`). Every other
/// attribute stays out of the definition (§2.4), but a label is what makes a
/// branch target mean "the yes case" rather than "the no case", so editing it
/// must turn the item's verifiers suspect. A label-less item hashes exactly
/// as before labels existed.
fn hashed_def_statement(fragment: &ParsedFragment) -> String {
    let ext = &fragment.ext;
    if ext.tree_condition.is_none() && ext.tree_condition_per_parent.is_empty() {
        return fragment.def_statement.clone();
    }
    let mut out = fragment.def_statement.clone();
    if let Some(label) = &ext.tree_condition {
        out.push_str(&format!("\ncondition: {label}"));
    }
    for (parent, label) in &ext.tree_condition_per_parent {
        out.push_str(&format!("\ncondition@{parent}: {label}"));
    }
    out
}

/// §2.4: `def_hash` = FNV-1a of the normalized `{title,
/// statement-minus-acceptance-block, acceptance list (label order,
/// "label:text")}`. Attributes (M1 and M2 alike) are never part of the
/// input — `def_statement` already has them removed (see
/// [`parse_item_body_full`]).
fn compute_def_hash(title: &str, def_statement: &str, acceptance: &[ParsedAc]) -> String {
    let head = format!(
        "{} {}",
        normalize_markdown_text(title),
        normalize_markdown_text(def_statement)
    );
    let ac_repr: Vec<String> = acceptance
        .iter()
        .map(|a| format!("{}:{}", a.label, normalize_markdown_text(&a.text)))
        .collect();
    let combined = format!("{head} {}", ac_repr.join(" "));
    lexsim::fnv1a_hex(combined.as_bytes())
}

/// §2.4: `ac_hash(X, ACn)` = FNV-1a of the normalized `{title,
/// statement-minus-acceptance-block}` combined with this one AC's own
/// normalized text — deliberately excludes every *other* AC's text, so
/// editing `AC2` never changes `ac_hash(X, AC1)`.
fn compute_ac_hash(title: &str, def_statement: &str, ac_text: &str) -> String {
    let head = format!(
        "{} {}",
        normalize_markdown_text(title),
        normalize_markdown_text(def_statement)
    );
    let combined = format!("{head} {}", normalize_markdown_text(ac_text));
    lexsim::fnv1a_hex(combined.as_bytes())
}

/// Splits `text` into physical lines, each *including* its own trailing
/// line terminator (if any) — so re-concatenating a filtered subset
/// reproduces the original bytes exactly for every kept line.
fn split_physical_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            lines.push(&text[start..=i]);
            start = i + 1;
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

// -- Line-number lookup --

/// Byte offset of the start of each 1-based line (`line_starts[0] == 0`).
fn compute_line_starts(body: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (i, &b) in body.as_bytes().iter().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    starts
}

/// 1-based line number containing byte `offset`.
fn line_number(line_starts: &[usize], offset: usize) -> usize {
    line_starts.partition_point(|&s| s <= offset)
}

/// Byte offset right after the end of the heading line starting at
/// `heading_start` (i.e. the start of the next line, or `body.len()` if the
/// heading has no trailing newline).
fn find_heading_line_end(body: &str, heading_start: usize) -> usize {
    match body[heading_start..].find('\n') {
        Some(rel) => heading_start + rel + 1,
        None => body.len(),
    }
}

// -- body_hash (§2.3) --

fn compute_body_hash(title: &str, statement: &str, attrs: &ItemAttrs) -> String {
    let combined = format!("{title}\n{statement}\n{}", attrs_repr(attrs));
    lexsim::fnv1a_hex(normalize_for_hash(&combined).as_bytes())
}

/// Deterministic (fixed field order, independent of source attribute-line
/// order) textual representation of `attrs`, for inclusion in `body_hash`.
fn attrs_repr(attrs: &ItemAttrs) -> String {
    let mut parts = Vec::new();
    if let Some(layer) = &attrs.layer {
        parts.push(format!("layer:{layer}"));
    }
    if !attrs.refines.is_empty() {
        parts.push(format!("refines:{}", attrs.refines.join(",")));
    }
    if !attrs.verifies.is_empty() {
        parts.push(format!("verifies:{}", attrs.verifies.join(",")));
    }
    if let Some(priority) = &attrs.priority {
        parts.push(format!("priority:{priority}"));
    }
    if let Some(method) = &attrs.method {
        parts.push(format!("method:{method}"));
    }
    if !attrs.test_refs.is_empty() {
        parts.push(format!("test:{}", attrs.test_refs.join(",")));
    }
    parts.join(";")
}

/// §2.3's `body_hash` normalization: consecutive whitespace (any mix of
/// spaces/tabs/CR/LF, so this also unifies CRLF vs LF) collapses to a single
/// space, then the result is trimmed.
fn normalize_for_hash(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_was_space = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_was_space {
                out.push(' ');
            }
            prev_was_space = true;
        } else {
            out.push(ch);
            prev_was_space = false;
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Built from just the 6 built-ins (no `[trace.id_prefixes]` additions)
    /// — matches every fixture below unless a test says otherwise.
    fn builtin_table() -> HashMap<String, Vec<String>> {
        default_prefix_table(&LayerRegistry::build(&[]), &HashMap::new())
    }

    fn parse(body: &str) -> LayerParseResult {
        parse_layer_body(body, Some("requirement"), &builtin_table())
    }

    // -- ID recognition --

    #[test]
    fn recognizes_simple_and_colon_separated_ids() {
        let result = parse("## REQ-003\nBody one.\n\n## SPEC-012: Title text\nBody two.\n");
        assert_eq!(result.items.len(), 2);
        assert_eq!(result.items[0].id, "REQ-003");
        assert_eq!(result.items[0].title, "");
        assert_eq!(result.items[1].id, "SPEC-012");
        assert_eq!(result.items[1].title, "Title text");
        // SPEC is a basic_spec prefix inside a requirement document: the only
        // warning is the layer-prefix mismatch, not an id-recognition problem.
        assert_eq!(result.warnings.len(), 1, "{:?}", result.warnings);
        assert_eq!(
            result.warnings[0].kind,
            ParseWarningKind::LayerPrefixMismatch
        );
    }

    #[test]
    fn period_separator_is_also_allowed_right_after_the_id() {
        let result = parse("## REQ-003. タイトル\n本文。\n");
        assert_eq!(result.items[0].id, "REQ-003");
        assert_eq!(result.items[0].title, "タイトル");
    }

    #[test]
    fn recognizes_trailing_lowercase_letter_form() {
        let result = parse("## AT-001a ログイン成功\n手順...\n");
        assert_eq!(result.items[0].id, "AT-001a");
        assert_eq!(result.items[0].title, "ログイン成功");
    }

    #[test]
    fn recognizes_multi_segment_alnum_then_digits_form() {
        let result = parse("## ST-LOGIN-01 5回失敗でロックされる\n手順...\n");
        assert_eq!(result.items[0].id, "ST-LOGIN-01");
        assert_eq!(result.items[0].title, "5回失敗でロックされる");
    }

    #[test]
    fn http2_utf8_iso26262_are_never_misdetected_as_items_but_warn_as_id_like() {
        let result = parse(
            "## HTTP-2 対応\nテキスト。\n\n## UTF-8 encoding\ntext.\n\n## ISO-26262 compliance\ntext.\n",
        );
        assert!(
            result.items.is_empty(),
            "none of HTTP-2/UTF-8/ISO-26262 must become items: {:?}",
            result.items
        );
        assert_eq!(result.warnings.len(), 3);
        for w in &result.warnings {
            assert_eq!(w.kind, ParseWarningKind::IdLikeHeadingIgnored);
        }
        assert_eq!(result.warnings[0].heading, "HTTP-2 対応");
        assert_eq!(result.warnings[1].heading, "UTF-8 encoding");
        assert_eq!(result.warnings[2].heading, "ISO-26262 compliance");
    }

    #[test]
    fn ordinary_heading_with_no_uppercase_id_shape_gets_no_warning() {
        let result = parse("## Overview\nSome text.\n");
        assert!(result.items.is_empty());
        assert!(result.warnings.is_empty());
    }

    #[test]
    fn allowed_prefix_with_malformed_id_body_is_silently_ordinary_no_warning() {
        // "REQ" is allowed, but "REQ-abc" fails the digit-based ID grammar.
        // §2.2 only calls out "not in the allow list" for the ID-like
        // warning, so this is left as an ordinary heading with no warning
        // (documented decision).
        let result = parse("## REQ-abc Not An Id\ntext\n");
        assert!(result.items.is_empty());
        assert!(result.warnings.is_empty());
    }

    #[test]
    fn unregistered_prefix_multi_segment_id_warns_as_id_like() {
        // t392: `RQ-VGAP-001` matches the full §2.2 ID grammar but `RQ` is not
        // a registered prefix — the old `-<digit>` heuristic missed it.
        let result = parse("## RQ-VGAP-001 Missing prefix\n本文\n");
        assert!(result.items.is_empty());
        assert_eq!(result.warnings.len(), 1);
        assert_eq!(
            result.warnings[0].kind,
            ParseWarningKind::IdLikeHeadingIgnored
        );
        assert_eq!(result.warnings[0].heading, "RQ-VGAP-001 Missing prefix");
    }

    #[test]
    fn is_id_like_but_disallowed_multi_segment_cases() {
        let allowed: HashSet<&str> = ["REQ", "FR"].into_iter().collect();
        // Unregistered prefix, multi-segment: warn.
        assert!(is_id_like_but_disallowed("RQ-VGAP-001 title", &allowed));
        assert!(is_id_like_but_disallowed("RQ-VGAP-001a", &allowed));
        // Unregistered prefix, single-segment (pre-existing behavior): warn.
        assert!(is_id_like_but_disallowed("HTTP-2 対応", &allowed));
        assert!(is_id_like_but_disallowed("UTF-8", &allowed));
        assert!(is_id_like_but_disallowed("ISO-26262", &allowed));
        // `-<digit>` start with a non-grammar tail stays warned (old heuristic).
        assert!(is_id_like_but_disallowed("TLS-1-x", &allowed));
        // Allowed prefix is match_item_id's business, never warned here.
        assert!(!is_id_like_but_disallowed("REQ-VGAP-001", &allowed));
        assert!(!is_id_like_but_disallowed("REQ-abc", &allowed));
        // Prefix shorter than 2 / not uppercase / no id shape: no warning.
        assert!(!is_id_like_but_disallowed("A-VGAP-001", &allowed));
        assert!(!is_id_like_but_disallowed("abc-123", &allowed));
        assert!(!is_id_like_but_disallowed("RQ-VGAP-abc", &allowed));
        assert!(!is_id_like_but_disallowed("RQ-VGAP", &allowed));
        assert!(!is_id_like_but_disallowed("RQ Overview", &allowed));
    }

    #[test]
    fn is_id_like_but_disallowed_digits_between_prefix_and_dash() {
        let allowed: HashSet<&str> = ["REQ", "FR"].into_iter().collect();
        // Digits inside the prefix segment, then a dash-separated tail: warn.
        assert!(is_id_like_but_disallowed("RB4-P-001", &allowed));
        assert!(is_id_like_but_disallowed("RB4-P-001 title", &allowed));
        assert!(is_id_like_but_disallowed("ABC123-X-456", &allowed));
        // Not enough structure (no dash after the digits): no warning.
        assert!(!is_id_like_but_disallowed("RB4", &allowed));
        assert!(!is_id_like_but_disallowed("AB3", &allowed));
        assert!(!is_id_like_but_disallowed("RB4 Overview", &allowed));
        assert!(!is_id_like_but_disallowed("RB4-", &allowed));
        // Ordinary headings stay silent.
        assert!(!is_id_like_but_disallowed("Overview", &allowed));
        assert!(!is_id_like_but_disallowed("3DRendering", &allowed));
        assert!(!is_id_like_but_disallowed("3D Rendering", &allowed));
        // Existing behavior preserved.
        assert!(is_id_like_but_disallowed("HTTP-2", &allowed));
        assert!(!is_id_like_but_disallowed("REQ-001", &allowed));
    }

    // -- t468: digit-containing prefixes (`RB2`, `NFR2`) --

    fn allowed_set<'a>(prefixes: &[&'a str]) -> HashSet<&'a str> {
        prefixes.iter().copied().collect()
    }

    #[test]
    fn match_item_id_recognizes_a_digit_containing_prefix() {
        let allowed = allowed_set(&["RB2"]);
        let m = match_item_id("RB2-001 Title", &allowed).expect("RB2-001 must match");
        assert_eq!(m.id, "RB2-001");
        assert_eq!(m.title, "Title");
    }

    #[test]
    fn match_item_id_recognizes_a_multi_segment_id_under_a_digit_containing_prefix() {
        let allowed = allowed_set(&["RB2"]);
        let m = match_item_id("RB2-001-002 Child", &allowed).expect("RB2-001-002 must match");
        assert_eq!(m.id, "RB2-001-002");
        assert_eq!(m.title, "Child");
        let m = match_item_id("RB2-P-001: Alnum segment", &allowed).expect("RB2-P-001");
        assert_eq!(m.id, "RB2-P-001");
        assert_eq!(m.title, "Alnum segment");
    }

    #[test]
    fn match_item_id_keeps_uppercase_only_prefixes_working() {
        let allowed = allowed_set(&["RB", "FR"]);
        let m = match_item_id("RB-001 Title", &allowed).expect("RB-001");
        assert_eq!((m.id.as_str(), m.title.as_str()), ("RB-001", "Title"));
        let m = match_item_id("FR-001", &allowed).expect("FR-001");
        assert_eq!((m.id.as_str(), m.title.as_str()), ("FR-001", ""));
        let m = match_item_id("FR-LOGIN-01a. Tail", &allowed).expect("FR-LOGIN-01a");
        assert_eq!((m.id.as_str(), m.title.as_str()), ("FR-LOGIN-01a", "Tail"));
    }

    #[test]
    fn match_item_id_recognizes_nfr2_when_registered() {
        let allowed = allowed_set(&["NFR", "NFR2"]);
        let m = match_item_id("NFR2-001 Latency", &allowed).expect("NFR2-001");
        assert_eq!(m.id, "NFR2-001");
        assert_eq!(m.title, "Latency");
    }

    #[test]
    fn match_item_id_takes_the_longest_registered_prefix() {
        // Both `RB` and `RB2` registered: each heading belongs to the prefix
        // that runs up to its first `-`, never to a shorter registered one.
        let allowed = allowed_set(&["RB", "RB2", "R2D2"]);
        assert_eq!(match_item_id("RB2-001", &allowed).unwrap().id, "RB2-001");
        assert_eq!(match_item_id("RB-001", &allowed).unwrap().id, "RB-001");
        assert_eq!(match_item_id("R2D2-007", &allowed).unwrap().id, "R2D2-007");
    }

    #[test]
    fn match_item_id_rejects_a_digit_containing_prefix_that_is_not_registered() {
        // Only `RB` is registered: `RB2-001` is not `RB` + `2-001`.
        let allowed = allowed_set(&["RB", "REQ"]);
        assert!(match_item_id("RB2-001 Title", &allowed).is_none());
        assert!(match_item_id("REQ2-001", &allowed).is_none());
        // A prefix never starts with a digit, registered or not.
        let allowed = allowed_set(&["3D"]);
        assert!(match_item_id("3D-001", &allowed).is_none());
        // Lowercase is not part of a prefix.
        let allowed = allowed_set(&["RB2", "Rb"]);
        assert!(match_item_id("Rb-001", &allowed).is_none());
        assert!(match_item_id("RB2a-001", &allowed).is_none());
    }

    #[test]
    fn id_prefix_of_follows_the_prefix_grammar() {
        assert_eq!(id_prefix_of("RB2-001"), "RB2");
        assert_eq!(id_prefix_of("FR-001"), "FR");
        assert_eq!(id_prefix_of("NFR2-001-002"), "NFR2");
        assert_eq!(id_prefix_of("R2D2-1"), "R2D2");
        assert_eq!(id_prefix_of("RB2"), "RB2");
        assert_eq!(id_prefix_of("3D-001"), "");
        assert_eq!(id_prefix_of("abc-1"), "");
        assert_eq!(id_prefix_of("要件-1"), "");
        assert_eq!(id_prefix_of(""), "");
    }

    #[test]
    fn is_parseable_id_prefix_accepts_uppercase_and_digits_only() {
        for ok in ["RB", "RB2", "NFR2", "R2D2", "A", "X1"] {
            assert!(is_parseable_id_prefix(ok), "{ok} must be parseable");
        }
        for bad in [
            "", "rb", "Rb", "2RB", "RB-2", "RB_2", "RB 2", "要件", "RB２",
        ] {
            assert!(
                !is_parseable_id_prefix(bad),
                "{bad:?} must not be parseable"
            );
        }
    }

    #[test]
    fn digit_containing_prefix_registered_in_config_yields_items() {
        let mut config = HashMap::new();
        config.insert("requirement".to_string(), vec!["RB2".to_string()]);
        let table = default_prefix_table(&LayerRegistry::build(&[]), &config);
        let body =
            "## RB2-001 Parent\n本文\n\n### RB2-001-002 Child\n本文\n\n## FR-001 Plain\n本文\n";
        let result = parse_layer_body(body, Some("requirement"), &table);
        let ids: Vec<&str> = result.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, vec!["RB2-001", "RB2-001-002", "FR-001"]);
        assert_eq!(result.items[0].title, "Parent");
        assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    }

    #[test]
    fn digit_containing_prefix_does_not_borrow_a_shorter_prefix_of_another_layer() {
        // `ST` is system_test's prefix and `ST2` is registered for
        // requirement: `ST2-001` in a requirement document is the document
        // layer's own prefix, not a mismatched `ST` one.
        let mut config = HashMap::new();
        config.insert("requirement".to_string(), vec!["ST2".to_string()]);
        let table = default_prefix_table(&LayerRegistry::build(&[]), &config);
        let result = parse_layer_body("## ST2-001 Own\n本文\n", Some("requirement"), &table);
        assert_eq!(result.items.len(), 1);
        assert!(result.warnings.is_empty(), "{:?}", result.warnings);
        // And the mismatch is still reported for a digit-containing prefix
        // that does belong to another layer.
        let result = parse_layer_body("## ST2-001 Other\n本文\n", Some("basic_spec"), &table);
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.warnings.len(), 1, "{:?}", result.warnings);
        assert_eq!(
            result.warnings[0].kind,
            ParseWarningKind::LayerPrefixMismatch
        );
    }

    #[test]
    fn unregistered_digit_containing_prefix_warns_as_id_like() {
        // `RB` is registered, `RB2` is not: the heading is not an item, and
        // the author is told so instead of losing it silently.
        let mut config = HashMap::new();
        config.insert("requirement".to_string(), vec!["RB".to_string()]);
        let table = default_prefix_table(&LayerRegistry::build(&[]), &config);
        let result = parse_layer_body("## RB2-001 Title\n本文\n", Some("requirement"), &table);
        assert!(result.items.is_empty());
        assert_eq!(result.warnings.len(), 1, "{:?}", result.warnings);
        assert_eq!(
            result.warnings[0].kind,
            ParseWarningKind::IdLikeHeadingIgnored
        );
    }

    #[test]
    fn is_id_like_but_disallowed_follows_the_digit_prefix_grammar() {
        let allowed = allowed_set(&["REQ", "RB", "RB2"]);
        // A registered digit-containing prefix is never warned about.
        assert!(!is_id_like_but_disallowed("RB2-001", &allowed));
        assert!(!is_id_like_but_disallowed("RB2-abc", &allowed));
        // An unregistered one is ID-like when the full grammar matches or a
        // digit follows the dash, like an uppercase-only prefix.
        assert!(is_id_like_but_disallowed("RB3-001", &allowed));
        assert!(is_id_like_but_disallowed("REQ2-001 title", &allowed));
        assert!(is_id_like_but_disallowed("RB3-P-001", &allowed));
        assert!(is_id_like_but_disallowed("RB3-1-x", &allowed));
        // ...and ordinary text otherwise, like `RQ-VGAP`.
        assert!(!is_id_like_but_disallowed("RB3-P", &allowed));
        assert!(!is_id_like_but_disallowed("RB3-Pro Max", &allowed));
        assert!(!is_id_like_but_disallowed("RB3", &allowed));
        // A single leading letter stays below the heuristic's threshold.
        assert!(!is_id_like_but_disallowed("X86-64 support", &allowed));
        assert!(!is_id_like_but_disallowed("A4-1", &allowed));
    }

    #[test]
    fn config_added_prefix_is_recognized() {
        let mut config = HashMap::new();
        config.insert("requirement".to_string(), vec!["UC".to_string()]);
        let table = default_prefix_table(&LayerRegistry::build(&[]), &config);
        let result = parse_layer_body("## UC-001 ログイン\n本文\n", Some("requirement"), &table);
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.items[0].id, "UC-001");
    }

    #[test]
    fn acceptance_layer_default_prefixes_extract_both_at_and_ac_ids() {
        let table = default_prefix_table(&LayerRegistry::build(&[]), &HashMap::new());
        let body = "## AC-PCBMFG-001 基板製造\n本文\n\n## AT-002 ログイン\n本文2\n";
        let result = parse_layer_body(body, Some("acceptance"), &table);
        let ids: Vec<&str> = result.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, vec!["AC-PCBMFG-001", "AT-002"]);
        assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    }

    // -- fence handling (shared with split.rs) --

    #[test]
    fn heading_like_line_inside_a_fenced_code_block_is_ignored() {
        let body = "## REQ-001\n本文\n\n```\n## REQ-999 Fake\n```\n\n## REQ-002\n本文2\n";
        let result = parse(body);
        let ids: Vec<&str> = result.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, vec!["REQ-001", "REQ-002"]);
        assert!(result.warnings.is_empty());
    }

    #[test]
    fn tilde_fence_is_also_respected() {
        let body = "## REQ-001\n本文\n\n~~~\n## REQ-999 Fake\n~~~\n\n## REQ-002\n本文2\n";
        let result = parse(body);
        let ids: Vec<&str> = result.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, vec!["REQ-001", "REQ-002"]);
    }

    #[test]
    fn setext_heading_is_never_a_boundary_and_stays_in_body() {
        // Matches split.rs's own treatment: a setext heading is not an ATX
        // heading, so it can never be an item boundary, item or otherwise.
        let body = "## REQ-001\nIntro\n\nSetext Title\n---\nMore body.\n";
        let result = parse(body);
        assert_eq!(result.items.len(), 1);
        assert!(result.items[0].statement.contains("Setext Title"));
        assert!(result.items[0].statement.contains("More body."));
    }

    // -- attribute lines --

    #[test]
    fn parses_refines_verifies_layer_priority_method_and_multiline_test() {
        let body = "## ST-040 5回失敗でロックされる\n\n\
- verifies: SPEC-012\n\
- refines: REQ-001, REQ-002\n\
- layer: system_test\n\
- priority: P1\n\
- method: manual\n\
- test: tests/lock.rs::case_a\n\
- test: tests/lock.rs::case_b\n\
\n\
手順: 誤パスワードで5回ログインする。\n\
期待結果: 6回目は拒否される。\n";
        let result = parse(body);
        let item = &result.items[0];
        assert_eq!(item.attrs.verifies, vec!["SPEC-012"]);
        assert_eq!(item.attrs.refines, vec!["REQ-001", "REQ-002"]);
        assert_eq!(item.attrs.layer.as_deref(), Some("system_test"));
        assert_eq!(item.attrs.priority.as_deref(), Some("P1"));
        assert_eq!(item.attrs.method.as_deref(), Some("manual"));
        assert_eq!(
            item.attrs.test_refs,
            vec!["tests/lock.rs::case_a", "tests/lock.rs::case_b"]
        );
        assert!(item.statement.contains("手順"));
        assert!(item.statement.contains("期待結果"));
        assert!(!item.statement.contains("verifies"));
        assert_eq!(item.effective_layer.as_deref(), Some("system_test"));
    }

    #[test]
    fn item_without_layer_override_inherits_doc_layer() {
        let result = parse("## REQ-001 Title\nBody.\n");
        assert_eq!(result.items[0].attrs.layer, None);
        assert_eq!(
            result.items[0].effective_layer.as_deref(),
            Some("requirement")
        );
    }

    #[test]
    fn unknown_attribute_key_stays_in_body() {
        let body = "## REQ-001\n\n- refines: NONE\n- owner: alice\n\nBody text.\n";
        let result = parse(body);
        let item = &result.items[0];
        assert_eq!(item.attrs.refines, vec!["NONE"]);
        assert!(item.statement.contains("owner: alice"));
    }

    #[test]
    fn second_bullet_block_is_body_not_attributes() {
        let body = "## REQ-001\n\n- priority: P1\n\nSome text.\n\n- refines: REQ-999\n";
        let result = parse(body);
        let item = &result.items[0];
        assert_eq!(item.attrs.priority.as_deref(), Some("P1"));
        assert!(item.attrs.refines.is_empty());
        assert!(item.statement.contains("- refines: REQ-999"));
    }

    #[test]
    fn body_text_before_a_list_disqualifies_attribute_recognition_entirely() {
        let body = "## REQ-001\n\nIntro text.\n\n- priority: P1\n";
        let result = parse(body);
        let item = &result.items[0];
        assert_eq!(item.attrs.priority, None);
        assert!(item.statement.contains("- priority: P1"));
    }

    // -- body range / nesting / duplicates --

    #[test]
    fn deeper_non_item_heading_stays_inside_the_parent_items_statement() {
        let body = "## REQ-001\nIntro.\n\n#### Notes\nMore detail.\n\n## REQ-002\nNext.\n";
        let result = parse(body);
        assert_eq!(result.items.len(), 2);
        assert!(result.items[0].statement.contains("Notes"));
        assert!(result.items[0].statement.contains("More detail."));
    }

    #[test]
    fn same_or_higher_level_ordinary_heading_terminates_the_item() {
        let body = "## REQ-001\nIntro.\n\n## Ordinary Section\nUnrelated.\n";
        let result = parse(body);
        assert_eq!(result.items.len(), 1);
        assert!(!result.items[0].statement.contains("Unrelated"));
    }

    #[test]
    fn nested_item_heading_ends_the_parent_body_without_implicit_nesting() {
        let body = "## REQ-001\nIntro.\n\n### REQ-002\nChild.\n";
        let result = parse(body);
        assert_eq!(result.items.len(), 2);
        assert!(!result.items[0].statement.contains("Child"));
        assert_eq!(result.items[1].statement, "Child.");
    }

    #[test]
    fn duplicate_id_is_warned_and_second_occurrence_ignored() {
        let body = "## REQ-001 First\nA.\n\n## REQ-001 Second\nB.\n";
        let result = parse(body);
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.items[0].title, "First");
        assert_eq!(result.warnings.len(), 1);
        assert_eq!(result.warnings[0].kind, ParseWarningKind::DuplicateId);
        assert_eq!(result.warnings[0].id.as_deref(), Some("REQ-001"));
    }

    // -- line ranges --

    #[test]
    fn start_and_end_line_cover_the_items_own_span() {
        let body = "Preamble\n## REQ-001\nLine3\nLine4\n## REQ-002\nLine6\n";
        let result = parse(body);
        assert_eq!(result.items[0].start_line, 2);
        assert_eq!(result.items[0].end_line, 4);
        assert_eq!(result.items[1].start_line, 5);
        assert_eq!(result.items[1].end_line, 6);
    }

    // -- CRLF / tabs / full-width text --

    #[test]
    fn crlf_body_is_handled_and_hashes_equal_to_the_lf_equivalent() {
        let lf = "## REQ-001 Title\nLine one.\nLine two.\n";
        let crlf = "## REQ-001 Title\r\nLine one.\r\nLine two.\r\n";
        let lf_result = parse(lf);
        let crlf_result = parse(crlf);
        assert_eq!(lf_result.items[0].id, crlf_result.items[0].id);
        assert_eq!(lf_result.items[0].body_hash, crlf_result.items[0].body_hash);
    }

    #[test]
    fn tabs_and_extra_whitespace_normalize_to_the_same_body_hash() {
        let a = parse("## REQ-001 Title\nBody text here.\n");
        let b = parse("## REQ-001 Title\nBody   text\there.\n");
        assert_eq!(a.items[0].body_hash, b.items[0].body_hash);
    }

    #[test]
    fn full_width_japanese_body_is_handled_without_panics() {
        let result =
            parse("## REQ-001 全角テスト\n５回連続で認証に失敗したアカウントをロックする。\n");
        assert_eq!(result.items[0].title, "全角テスト");
        assert!(result.items[0].statement.contains("ロックする"));
    }

    #[test]
    fn atx_closing_hashes_are_stripped_from_the_heading_text() {
        let result = parse("## REQ-001 Title ##\nBody.\n");
        assert_eq!(result.items[0].id, "REQ-001");
        assert_eq!(result.items[0].title, "Title");
    }

    // -- body_hash sensitivity --

    #[test]
    fn body_hash_changes_when_statement_changes() {
        let a = parse("## REQ-001 Title\nOriginal body.\n");
        let b = parse("## REQ-001 Title\nChanged body.\n");
        assert_ne!(a.items[0].body_hash, b.items[0].body_hash);
    }

    #[test]
    fn body_hash_changes_when_an_attribute_changes() {
        let a = parse("## REQ-001 Title\n\n- priority: P1\n\nBody.\n");
        let b = parse("## REQ-001 Title\n\n- priority: P2\n\nBody.\n");
        assert_ne!(a.items[0].body_hash, b.items[0].body_hash);
    }

    // -- performance smoke test (NFR-003) --

    fn ja_body(bytes: usize) -> String {
        let mut body = String::with_capacity(bytes + 1024);
        let mut n = 0usize;
        while body.len() < bytes {
            body.push_str(&format!(
                "## REQ-{n:04} 全角の要件タイトルです\n\n- priority: P1\n- refines: REQ-0000\n\n\
                 これは日本語の本文です。連続する空白や全角記号を含みます。　テスト。\n\n"
            ));
            n += 1;
        }
        body
    }

    /// CPU time of the calling thread, so that what else the machine is doing
    /// (other tests included) is not counted.
    #[cfg(unix)]
    fn thread_time() -> std::time::Duration {
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `now` is a valid, writable `timespec` for the whole call.
        let status = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut now) };
        assert_eq!(status, 0, "{}", std::io::Error::last_os_error());
        std::time::Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
    }

    /// Without a portable thread clock, wall-clock time. Only the growth check
    /// uses it there.
    #[cfg(not(unix))]
    fn thread_time() -> std::time::Duration {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed()
    }

    /// The fastest of a few runs: interruptions and cold caches only ever add.
    fn parse_time(body: &str) -> std::time::Duration {
        let table = builtin_table();
        (0..3)
            .map(|_| {
                let start = thread_time();
                let result = parse_layer_body(body, Some("requirement"), &table);
                let elapsed = thread_time() - start;
                assert!(!result.items.is_empty());
                elapsed
            })
            .min()
            .unwrap()
    }

    /// NFR-003, a regression bound rather than a tight one, and independent of
    /// the load of the machine:
    ///
    /// - four times the body may not cost much more than four times the time
    ///   (linear work gives 4, quadratic work 16);
    /// - the 1.25 MB body stays within a budget of CPU time, which also catches
    ///   a slowdown that is linear. Unoptimized builds get a looser one.
    #[test]
    fn parses_ja_scale_body_within_perf_budget() {
        const BYTES: usize = 1_250_000;
        const SCALE: u32 = 4;
        const MAX_GROWTH: u32 = 2 * SCALE;

        let large = ja_body(BYTES);
        let small_time = parse_time(&ja_body(BYTES / SCALE as usize));
        let large_time = parse_time(&large);
        assert!(
            large_time < small_time * MAX_GROWTH,
            "parse_layer_body is super-linear: {small_time:?} for 1/{SCALE} of the body, \
             {large_time:?} for all of it"
        );

        if cfg!(unix) {
            let budget = std::time::Duration::from_secs(if cfg!(debug_assertions) { 5 } else { 1 });
            assert!(
                large_time < budget,
                "parse_layer_body took {large_time:?} of CPU time for a {}-byte body, \
                 budget is {budget:?}",
                large.len()
            );
        }
    }

    // -- M2 extended attributes (wiki/260-vmodel-m2-design.md §2.2) --

    #[test]
    fn parses_rationale_derived_waive_and_from_attributes() {
        let body = "## SPEC-020 監査ログの保存形式\n\n\
- refines: REQ-003\n\
- rationale: 総当たり攻撃の抑止\n\
- derived: 実装方式から必要になった項目\n\
- waive-verify: 文言のみのため目視レビューで代替\n\
- waive-refine: 上位要件なし\n\
- from: REQ-003#AC1\n\n\
本文テキスト。\n";
        let result = parse(body);
        let item = &result.items[0];
        assert_eq!(
            item.ext_attrs.rationale.as_deref(),
            Some("総当たり攻撃の抑止")
        );
        assert_eq!(
            item.ext_attrs.derived.as_deref(),
            Some("実装方式から必要になった項目")
        );
        assert_eq!(item.ext_attrs.waivers.len(), 2);
        assert_eq!(item.ext_attrs.waivers[0].axis, "verify");
        assert_eq!(
            item.ext_attrs.waivers[0].reason,
            "文言のみのため目視レビューで代替"
        );
        assert_eq!(item.ext_attrs.waivers[1].axis, "refine");
        assert_eq!(item.ext_attrs.from.as_deref(), Some("REQ-003#AC1"));
        assert!(item.statement.contains("本文テキスト"));
        // E14/M1 compat: `statement` (which feeds `body_hash`) is the M1
        // statement — M1 never recognized these keys, so their lines stay
        // in `statement` verbatim, exactly as they would have under M1.
        assert!(
            item.statement.contains("rationale"),
            "M2 attribute lines must stay in the M1 (body_hash) statement, E14: {}",
            item.statement
        );
        // They ARE removed from the def-hash statement, though (§2.4).
        assert!(!item.def_hash.is_empty());
    }

    /// REQ-MS-ITEM-001: `- milestone: <name>` is parsed into its own
    /// `ExtAttrs` field (last-line-wins, trimmed) and never lands in
    /// `reserved`.
    #[test]
    fn parses_milestone_attribute_as_its_own_field() {
        let result = parse("## REQ-003\n\n- milestone: v0-1\n\n本文。\n");
        let item = &result.items[0];
        assert_eq!(item.ext_attrs.milestone.as_deref(), Some("v0-1"));
        assert!(!item.ext_attrs.reserved.contains_key("milestone"));
        // E14: like every M2 key, the line stays in the M1 (body_hash)
        // `statement` but is stripped from the def-hash statement.
        assert!(item.statement.contains("milestone"));
        assert!(
            !item.def_statement.contains("milestone"),
            "def statement must not keep the attribute line: {}",
            item.def_statement
        );

        let repeated = parse("## REQ-004\n\n- milestone: v0-1\n- milestone:  v0-2 \n\n本文。\n");
        assert_eq!(
            repeated.items[0].ext_attrs.milestone.as_deref(),
            Some("v0-2")
        );
    }

    /// An empty `- milestone:` value is "unset", not `Some("")`.
    #[test]
    fn empty_milestone_attribute_is_treated_as_unset() {
        let result = parse("## REQ-005\n\n- milestone:\n\n本文。\n");
        assert_eq!(result.items[0].ext_attrs.milestone, None);
    }

    /// `milestone` is an M2-style attribute: it never changes `def_hash`
    /// (E14 — `ItemAttrs` stays at the M1 key set; the `- milestone:` line
    /// itself stays in the `body_hash` statement verbatim, like `needs`).
    #[test]
    fn milestone_attribute_does_not_change_def_hash() {
        let a = parse("## REQ-006 T\n\n- priority: P1\n\n本文。\n");
        let b = parse("## REQ-006 T\n\n- priority: P1\n- milestone: v0-1\n\n本文。\n");
        assert_eq!(a.items[0].def_hash, b.items[0].def_hash);
        let c = parse("## REQ-006 T\n\n- priority: P1\n- milestone: v0-2\n\n本文。\n");
        assert_eq!(b.items[0].def_hash, c.items[0].def_hash);
    }

    /// REQ-GUI-REQ-001 (AC1-AC3): `mock` / `golden` / `viewport` /
    /// `capture_method` each parse into their own `ExtAttrs` field, trimmed,
    /// and never land in `reserved`.
    #[test]
    fn parses_each_gui_attribute_as_its_own_field() {
        type Getter = fn(&ExtAttrs) -> Option<&str>;
        let cases: [(&str, &str, Getter); 4] = [
            ("mock", "path/to/mock.html", |e| e.mock.as_deref()),
            ("golden", "path/to/golden.png", |e| e.golden.as_deref()),
            ("viewport", "1280x800", |e| e.viewport.as_deref()),
            ("capture_method", "playwright", |e| {
                e.capture_method.as_deref()
            }),
        ];
        for (key, value, get) in cases {
            let result = parse(&format!("## REQ-010\n\n- {key}:   {value}  \n\n本文。\n"));
            let item = &result.items[0];
            assert_eq!(get(&item.ext_attrs), Some(value), "key {key}");
            assert!(!item.ext_attrs.reserved.contains_key(key), "key {key}");
            assert!(item.statement.contains(key), "body_hash keeps the line");
            assert!(
                !item.def_statement.contains(key),
                "def statement must drop {key}: {}",
                item.def_statement
            );
        }
    }

    /// REQ-GUI-REQ-001: all four together, last-line-wins, empty value is
    /// "unset", and none of them changes `def_hash`.
    #[test]
    fn parses_multiple_gui_attributes_together() {
        let body = "## REQ-011 T\n\n- priority: P1\n- mock: a.html\n- golden: g.png\n- viewport: 1280x800\n- capture_method: code-server\n- mock: b.html\n\n本文。\n";
        let result = parse(body);
        let ext = &result.items[0].ext_attrs;
        assert_eq!(ext.mock.as_deref(), Some("b.html"));
        assert_eq!(ext.golden.as_deref(), Some("g.png"));
        assert_eq!(ext.viewport.as_deref(), Some("1280x800"));
        assert_eq!(ext.capture_method.as_deref(), Some("code-server"));

        let plain = parse("## REQ-011 T\n\n- priority: P1\n\n本文。\n");
        assert_eq!(plain.items[0].def_hash, result.items[0].def_hash);
        let empty = parse("## REQ-011 T\n\n- mock:\n\n本文。\n");
        assert_eq!(empty.items[0].ext_attrs.mock, None);
    }

    /// ISO 29119 test-environment attribute: `- environment: <text>` parses
    /// into `ExtAttrs::environment` (trimmed, empty = unset, last-line-wins),
    /// stays out of `reserved`, and never changes `def_hash`.
    #[test]
    fn parses_environment_attribute_as_its_own_field() {
        let result = parse("## AT-001 T\n\n- environment:   staging cluster  \n\n本文。\n");
        let item = &result.items[0];
        assert_eq!(
            item.ext_attrs.environment.as_deref(),
            Some("staging cluster")
        );
        assert!(!item.ext_attrs.reserved.contains_key("environment"));
        assert!(!item.def_statement.contains("environment"));

        let plain = parse("## AT-001 T\n\n本文。\n");
        assert_eq!(plain.items[0].def_hash, item.def_hash);
        assert_eq!(plain.items[0].ext_attrs.environment, None);

        let empty = parse("## AT-001 T\n\n- environment:\n\n本文。\n");
        assert_eq!(empty.items[0].ext_attrs.environment, None);
    }

    /// REQ-GUI-REQ-001 (AC5, back-compat): an item without GUI attributes has
    /// none set, and an unknown key is ignored as before (stays body text).
    #[test]
    fn gui_attributes_absent_and_unknown_keys_ignored() {
        let result = parse("## REQ-012\n\n- screenshot: x.png\n\n本文。\n");
        let ext = &result.items[0].ext_attrs;
        assert_eq!(ext.mock, None);
        assert_eq!(ext.golden, None);
        assert_eq!(ext.viewport, None);
        assert_eq!(ext.capture_method, None);
        assert!(ext.reserved.is_empty());
        assert!(result.items[0].statement.contains("screenshot"));
    }

    /// A GUI attribute written after the body is a misplaced attribute.
    #[test]
    fn gui_attribute_after_body_warns_attribute_after_body() {
        let result = parse("## REQ-013\n\n本文。\n\n- mock: a.html\n");
        assert_eq!(result.items[0].ext_attrs.mock, None);
        assert!(result.warnings.iter().any(|w| {
            w.kind == ParseWarningKind::AttributeAfterBody && w.detail.as_deref() == Some("mock")
        }));
    }

    /// A `- milestone:` line written after the body is a misplaced
    /// attribute, like every other known key.
    #[test]
    fn milestone_after_body_warns_attribute_after_body() {
        let result = parse("## REQ-007\n\n本文。\n\n- milestone: v0-1\n");
        assert_eq!(result.items[0].ext_attrs.milestone, None);
        assert!(result.warnings.iter().any(|w| {
            w.kind == ParseWarningKind::AttributeAfterBody
                && w.detail.as_deref() == Some("milestone")
        }));
    }

    /// M3 (wiki/270-vmodel-m3-design.md §2.1/§2.2, FR-202/FR-307): `assignee`
    /// and `needs` are both their own `ExtAttrs` fields now (promoted out of
    /// `reserved`).
    #[test]
    fn parses_assignee_attribute_as_its_own_field_and_needs_as_a_csv_list() {
        let body = "## REQ-003\n\n- assignee: alice\n- needs: acceptance, system_test\n\n本文。\n";
        let result = parse(body);
        let item = &result.items[0];
        assert_eq!(item.ext_attrs.assignee.as_deref(), Some("alice"));
        assert!(
            !item.ext_attrs.reserved.contains_key("assignee"),
            "assignee must no longer live in reserved: {:?}",
            item.ext_attrs.reserved
        );
        assert_eq!(
            item.ext_attrs.needs,
            Some(vec!["acceptance".to_string(), "system_test".to_string()])
        );
        assert!(
            !item.ext_attrs.reserved.contains_key("needs"),
            "needs must no longer live in reserved: {:?}",
            item.ext_attrs.reserved
        );
    }

    /// E16: `needs` is a single comma-separated line — extra whitespace
    /// around commas is trimmed, and a trailing/doubled comma does not
    /// produce a spurious empty entry.
    #[test]
    fn needs_csv_trims_whitespace_and_drops_empty_entries() {
        let body = "## REQ-010\n\n- needs: acceptance ,  system_test ,,\n\n本文。\n";
        let result = parse(body);
        assert_eq!(
            result.items[0].ext_attrs.needs,
            Some(vec!["acceptance".to_string(), "system_test".to_string()])
        );
    }

    /// §2.1 3-state semantics: an authored `- needs:` line with nothing
    /// after the colon parses as `Some(vec![])` — distinct from the
    /// attribute being absent entirely (`None`, checked by
    /// `ext_attrs_default_has_no_needs_or_assignee` below).
    #[test]
    fn empty_needs_value_parses_as_some_empty_vec_not_none() {
        let body = "## REQ-011\n\n- needs:\n\n本文。\n";
        let result = parse(body);
        assert_eq!(result.items[0].ext_attrs.needs, Some(Vec::new()));
    }

    /// The 3rd state: no `- needs:` line at all leaves `ext_attrs.needs` as
    /// `None` (falls back to the profile's `default_needs` — a tool-side
    /// concern, not this parser's).
    #[test]
    fn missing_needs_line_leaves_ext_attrs_needs_as_none() {
        let body = "## REQ-012\n\n本文のみ。\n";
        let result = parse(body);
        assert_eq!(result.items[0].ext_attrs.needs, None);
    }

    /// Repeating `- needs:` lines: last-line-wins, same convention as
    /// `layer`/`priority` in `ItemAttrs`.
    #[test]
    fn repeated_needs_line_last_one_wins() {
        let body = "## REQ-013\n\n- needs: acceptance\n- needs: system_test\n\n本文。\n";
        let result = parse(body);
        assert_eq!(
            result.items[0].ext_attrs.needs,
            Some(vec!["system_test".to_string()])
        );
    }

    #[test]
    fn empty_derived_reason_is_dropped_with_warning() {
        let body = "## SPEC-020\n\n- derived:\n\n本文。\n";
        let result = parse(body);
        assert_eq!(result.items[0].ext_attrs.derived, None);
        assert!(result
            .warnings
            .iter()
            .any(|w| w.kind == ParseWarningKind::EmptyReason
                && w.detail.as_deref() == Some("derived")));
    }

    #[test]
    fn empty_waiver_reason_is_dropped_with_warning() {
        let body = "## ST-051\n\n- waive-verify:\n\n本文。\n";
        let result = parse(body);
        assert!(result.items[0].ext_attrs.waivers.is_empty());
        assert!(result
            .warnings
            .iter()
            .any(|w| w.kind == ParseWarningKind::EmptyReason
                && w.detail.as_deref() == Some("waive-verify")));
    }

    // -- Attribute line written after body text (M3, t377.5) --

    /// An attribute-shaped bullet line (`- priority: P1`) written *after*
    /// the item's body prose, instead of in the leading attribute block
    /// right after the heading, is never parsed as an attribute — it is
    /// silently left as ordinary body text (§2.2's "first contiguous
    /// bullet-list block right after the heading" rule). This must warn
    /// instead of silently dropping the attribute.
    #[test]
    fn attribute_line_after_body_text_is_ignored_with_warning() {
        let body = "## REQ-030 遅れて書かれた属性\n\n本文がここにある。\n\n- priority: P1\n";
        let result = parse(body);
        let item = &result.items[0];
        // The attribute never took effect (documents the current parser
        // contract this warning covers).
        assert_eq!(item.attrs.priority, None);
        assert!(
            result
                .warnings
                .iter()
                .any(|w| w.kind == ParseWarningKind::AttributeAfterBody
                    && w.detail.as_deref() == Some("priority")),
            "expected an AttributeAfterBody warning for \"priority\": {:?}",
            result.warnings
        );
    }

    /// Same check for an M2/M3 extended attribute key (`assignee`), to
    /// cover `apply_extended_attr_line`'s key set too, not just M1's.
    #[test]
    fn extended_attribute_line_after_body_text_is_ignored_with_warning() {
        let body = "## REQ-031 遅れて書かれた担当者\n\n本文がここにある。\n\n- assignee: alice\n";
        let result = parse(body);
        let item = &result.items[0];
        assert_eq!(item.ext_attrs.assignee, None);
        assert!(
            result
                .warnings
                .iter()
                .any(|w| w.kind == ParseWarningKind::AttributeAfterBody
                    && w.detail.as_deref() == Some("assignee")),
            "expected an AttributeAfterBody warning for \"assignee\": {:?}",
            result.warnings
        );
    }

    /// An attribute block that *is* correctly placed right after the
    /// heading must never trigger this warning, even though a later
    /// paragraph might coincidentally contain a `- key: value`-shaped line
    /// for an unrelated purpose (e.g. an example inside the body prose) as
    /// long as that line's key isn't one of the recognized attribute keys.
    #[test]
    fn correctly_placed_attribute_block_never_warns() {
        let body = "## REQ-032\n\n- priority: P1\n- assignee: alice\n\n本文。\n";
        let result = parse(body);
        assert!(result.warnings.is_empty());
        assert_eq!(result.items[0].attrs.priority, Some("P1".to_string()));
        assert_eq!(
            result.items[0].ext_attrs.assignee,
            Some("alice".to_string())
        );
    }

    // -- M2 acceptance-criteria block (§2.2) --

    #[test]
    fn parses_acceptance_criteria_block_with_labeled_bullets() {
        let body = "## REQ-003 ログイン失敗時のアカウントロック\n\n\
5回連続で認証に失敗したアカウントを15分間ロックする。\n\n\
受入基準:\n\
- AC1: Given 同一アカウントで4回失敗済み When 5回目に失敗する Then アカウントがロックされる\n\
- AC2: WHEN アカウントがロック中 THE SYSTEM SHALL 正しいパスワードでもログインを拒否する\n";
        let result = parse(body);
        let item = &result.items[0];
        assert_eq!(item.acceptance.len(), 2);
        assert_eq!(item.acceptance[0].label, "AC1");
        assert_eq!(item.acceptance[0].kind, "gwt");
        assert_eq!(item.acceptance[1].label, "AC2");
        assert_eq!(item.acceptance[1].kind, "ears");
        assert!(result.warnings.is_empty());
        // The acceptance block is excluded from the def-hash statement...
        assert!(!item.def_hash.is_empty());
        // ...but stays inside the body_hash statement (E14/M1 compat).
        assert!(item.statement.contains("受入基準"));
        assert!(item.statement.contains("AC1"));
    }

    #[test]
    fn unlabeled_acceptance_bullet_gets_positional_label_with_warning() {
        let body = "## REQ-010\n\n本文。\n\n受入基準:\n- 一つ目の条件\n- 二つ目の条件\n";
        let result = parse(body);
        let item = &result.items[0];
        assert_eq!(item.acceptance.len(), 2);
        assert_eq!(item.acceptance[0].label, "AC1");
        assert_eq!(item.acceptance[1].label, "AC2");
        assert_eq!(
            result
                .warnings
                .iter()
                .filter(|w| w.kind == ParseWarningKind::AcLabelPositional)
                .count(),
            2
        );
    }

    #[test]
    fn duplicate_acceptance_label_is_ignored_with_warning() {
        let body = "## REQ-011\n\n本文。\n\n受入基準:\n- AC1: 最初の条件\n- AC1: 二つ目（重複）\n";
        let result = parse(body);
        let item = &result.items[0];
        assert_eq!(item.acceptance.len(), 1);
        assert_eq!(item.acceptance[0].text, "最初の条件");
        assert!(result
            .warnings
            .iter()
            .any(|w| w.kind == ParseWarningKind::AcDuplicateLabel
                && w.detail.as_deref() == Some("AC1")));
    }

    #[test]
    fn acceptance_criteria_trigger_accepts_emphasis_and_english_variants() {
        let body = "## REQ-012\n\n本文。\n\n**Acceptance Criteria:**\n- AC1: 条件\n";
        let result = parse(body);
        assert_eq!(result.items[0].acceptance.len(), 1);
    }

    #[test]
    fn plain_text_acceptance_bullet_is_classified_as_text() {
        let body = "## REQ-013\n\n本文。\n\n受入基準:\n- AC1: 特に構造のない説明文\n";
        let result = parse(body);
        assert_eq!(result.items[0].acceptance[0].kind, "text");
    }

    #[test]
    fn ac_ref_from_parsed_ac_keeps_text_for_all_three_kinds() {
        let body = "## REQ-014 タイトル\n\n本文。\n\n受入基準:\n\
- AC1: Given 前提 When 操作 Then 結果\n\
- AC2: WHEN イベント THE SYSTEM SHALL 応答する\n\
- AC3: 特に構造のない説明文\n";
        let result = parse(body);
        let refs: Vec<AcRef> = result.items[0].acceptance.iter().map(AcRef::from).collect();
        assert_eq!(refs.len(), 3);
        assert_eq!(
            (refs[0].kind.as_str(), refs[0].label.as_str()),
            ("gwt", "AC1")
        );
        assert_eq!(
            refs[0].text.as_deref(),
            Some("Given 前提 When 操作 Then 結果")
        );
        assert_eq!(refs[1].kind, "ears");
        assert_eq!(
            refs[1].text.as_deref(),
            Some("WHEN イベント THE SYSTEM SHALL 応答する")
        );
        assert_eq!(refs[2].kind, "text");
        assert_eq!(refs[2].text.as_deref(), Some("特に構造のない説明文"));
    }

    // -- def_hash / ac_hash (§2.4) --

    #[test]
    fn def_hash_ignores_m1_and_m2_attributes() {
        let a = parse("## REQ-020 タイトル\n\n- priority: P1\n- rationale: 理由A\n\n本文。\n");
        let b = parse("## REQ-020 タイトル\n\n- priority: P2\n- rationale: 理由B\n\n本文。\n");
        assert_eq!(
            a.items[0].def_hash, b.items[0].def_hash,
            "def_hash must not react to attribute-only changes (§2.4)"
        );
    }

    /// M3 (wiki/270-vmodel-m3-design.md, "注意"): `needs` is excluded from
    /// `def_hash`'s input set just like every other M2 attribute key (E14:
    /// `def_hash`/`body_hash` are computed from `ItemAttrs`'s *M1* key set
    /// only — `rationale`/`derived`/`waive-*`/`from`/`assignee`/`needs`
    /// never participate) — changing only `needs` must not change
    /// `def_hash`. (`body_hash` *does* change here, as expected: the
    /// `- needs:` line itself stays in the M1 `statement` text verbatim,
    /// same as `rationale`/`assignee` already do, per
    /// `def_hash_ignores_m1_and_m2_attributes`'s own M1-compat reasoning.)
    #[test]
    fn def_hash_ignores_needs_attribute() {
        let a = parse("## REQ-024 タイトル\n\n- needs: acceptance\n\n本文。\n");
        let b = parse("## REQ-024 タイトル\n\n- needs: acceptance, system_test\n\n本文。\n");
        assert_eq!(
            a.items[0].def_hash, b.items[0].def_hash,
            "def_hash must not react to a needs-only change"
        );
    }

    #[test]
    fn def_hash_changes_when_acceptance_criteria_change() {
        let a = parse("## REQ-021\n\n本文。\n\n受入基準:\n- AC1: 条件A\n");
        let b = parse("## REQ-021\n\n本文。\n\n受入基準:\n- AC1: 条件B\n");
        assert_ne!(a.items[0].def_hash, b.items[0].def_hash);
    }

    #[test]
    fn def_hash_unaffected_by_emphasis_and_whitespace_wrapping() {
        let a = parse("## REQ-022 Title\n\nSome important text here.\n");
        let b = parse("## REQ-022 Title\n\nSome **important**   text\nhere.\n");
        assert_eq!(
            a.items[0].def_hash, b.items[0].def_hash,
            "markdown emphasis/wrapping must not affect def_hash (§2.4)"
        );
    }

    #[test]
    fn ac_hash_changes_only_for_its_own_ac_when_a_sibling_ac_changes() {
        let a = parse("## REQ-023\n\n本文。\n\n受入基準:\n- AC1: 条件1\n- AC2: 条件2\n");
        let b = parse("## REQ-023\n\n本文。\n\n受入基準:\n- AC1: 条件1\n- AC2: 条件2変更\n");
        assert_eq!(
            a.items[0].acceptance[0].ac_hash, b.items[0].acceptance[0].ac_hash,
            "editing AC2 must not change AC1's ac_hash"
        );
        assert_ne!(
            a.items[0].acceptance[1].ac_hash,
            b.items[0].acceptance[1].ac_hash
        );
    }

    #[test]
    fn ac_hash_changes_when_the_items_own_statement_changes() {
        let a = parse("## REQ-024\n\n本文A。\n\n受入基準:\n- AC1: 条件1\n");
        let b = parse("## REQ-024\n\n本文B変更。\n\n受入基準:\n- AC1: 条件1\n");
        assert_ne!(
            a.items[0].acceptance[0].ac_hash, b.items[0].acceptance[0].ac_hash,
            "editing the item's own body (outside acceptance) must invalidate every AC-unit link (FR-401)"
        );
    }

    // -- body_hash compat (E14, M1 key set only) --

    /// wiki/260-vmodel-m2-design.md §2.2/E14: an M1 fixture that happened to
    /// have literal `- rationale:` / `- assignee:` / `- derived:` lines
    /// (unrecognized by M1, so they stayed in the M1 `statement`) must hash
    /// identically once parsed by the M2 parser — M2 recognizing those keys
    /// now must never change `body_hash`, or every pre-existing `trace_record`
    /// run for such an item becomes spuriously suspect.
    #[test]
    fn body_hash_unchanged_for_m1_fixture_with_now_recognized_attribute_lines() {
        let body = "## REQ-030 Title\n\n\
- priority: P1\n\
- rationale: 総当たり攻撃の抑止\n\
- assignee: alice\n\
- derived: 実装方式から必要になった項目\n\n\
本文テキスト。\n";
        // The M1-era hash: computed the exact way M1's `compute_body_hash`
        // always has — title + (M1-attribute-lines-only-stripped) statement
        // + the M1 attrs repr. `rationale`/`assignee`/`derived` were *not*
        // recognized keys under M1, so they remained part of the M1
        // statement verbatim.
        let m1_statement = "- rationale: 総当たり攻撃の抑止\n- assignee: alice\n- derived: 実装方式から必要になった項目\n\n本文テキスト。";
        let m1_attrs = ItemAttrs {
            priority: Some("P1".to_string()),
            ..Default::default()
        };
        let expected_m1_hash = compute_body_hash("Title", m1_statement, &m1_attrs);

        let result = parse(body);
        assert_eq!(
            result.items[0].body_hash, expected_m1_hash,
            "body_hash must equal the M1-era hash even though M2 now recognizes \
             rationale/assignee/derived as attribute keys"
        );
    }

    #[test]
    fn verifies_with_ac_subreference_is_preserved_as_authored() {
        let body = "## ST-051\n\n- verifies: REQ-003#AC2\n\n本文。\n";
        let result = parse(body);
        assert_eq!(result.items[0].attrs.verifies, vec!["REQ-003#AC2"]);
    }

    // -- requirement tree attributes (SPEC-TREE-001) --

    fn tree_item(attrs: &str) -> ParsedItem {
        let body = format!("## REQ-100 Title\n\n{attrs}\n本文。\n");
        let mut result = parse(&body);
        assert_eq!(result.items.len(), 1, "warnings: {:?}", result.warnings);
        result.items.remove(0)
    }

    #[test]
    fn parent_comma_list_is_parsed_into_a_trimmed_vec_ignoring_empty_entries() {
        let item = tree_item("- parent: DSP-001 , COM-003,, \n");
        assert_eq!(
            item.ext_attrs.tree_parents,
            vec!["DSP-001".to_string(), "COM-003".to_string()]
        );
    }

    #[test]
    fn repeated_parent_lines_are_merged_without_duplicates() {
        let item = tree_item("- parent: REQ-A\n- parent: REQ-C, REQ-A\n");
        assert_eq!(
            item.ext_attrs.tree_parents,
            vec!["REQ-A".to_string(), "REQ-C".to_string()]
        );
    }

    #[test]
    fn order_and_per_parent_order_are_parsed() {
        let item =
            tree_item("- parent: REQ-A, REQ-B\n- order: 3\n- order@REQ-A: 1\n- order@REQ-B : 7\n");
        assert_eq!(item.ext_attrs.tree_order, Some(3));
        assert_eq!(item.ext_attrs.tree_order_per_parent.get("REQ-A"), Some(&1));
        assert_eq!(item.ext_attrs.tree_order_per_parent.get("REQ-B"), Some(&7));
    }

    #[test]
    fn invalid_order_values_become_none_with_an_invalid_order_warning() {
        for raw in ["-1", "abc", "", "1.5"] {
            let body = format!("## REQ-100 Title\n\n- order: {raw}\n\n本文。\n");
            let result = parse(&body);
            assert_eq!(result.items[0].ext_attrs.tree_order, None, "raw={raw:?}");
            assert!(
                result
                    .warnings
                    .iter()
                    .any(|w| w.kind == ParseWarningKind::InvalidOrder
                        && w.id.as_deref() == Some("REQ-100")),
                "raw={raw:?} warnings={:?}",
                result.warnings
            );
        }
        let body = "## REQ-100 Title\n\n- parent: REQ-A\n- order@REQ-A: x\n\n本文。\n";
        let result = parse(body);
        assert!(result.items[0].ext_attrs.tree_order_per_parent.is_empty());
        assert!(result
            .warnings
            .iter()
            .any(|w| w.kind == ParseWarningKind::InvalidOrder));
    }

    #[test]
    fn kind_values_leaf_group_decision_are_parsed() {
        for (raw, expected) in [
            ("leaf", TreeKindDecl::Leaf),
            ("group", TreeKindDecl::Group),
            ("decision", TreeKindDecl::Decision),
        ] {
            let item = tree_item(&format!("- kind: {raw}\n"));
            assert_eq!(item.ext_attrs.tree_kind_decl, Some(expected), "raw={raw}");
        }
    }

    #[test]
    fn invalid_kind_becomes_none_with_a_warning() {
        let body = "## REQ-100 Title\n\n- kind: foo\n\n本文。\n";
        let result = parse(body);
        assert_eq!(result.items[0].ext_attrs.tree_kind_decl, None);
        let warning = result
            .warnings
            .iter()
            .find(|w| w.kind == ParseWarningKind::InvalidKind)
            .expect("invalid kind warning");
        assert_eq!(warning.detail.as_deref(), Some("foo"));
    }

    #[test]
    fn tree_attributes_do_not_enter_statement_or_hashes() {
        let base = parse("## REQ-100 Title\n\n- priority: P1\n\n本文。\n");
        let with_tree = parse(
            "## REQ-100 Title\n\n- priority: P1\n- parent: REQ-A, REQ-B\n- order: 2\n\
             - order@REQ-A: 5\n- kind: group\n\n本文。\n",
        );
        assert_eq!(base.items[0].def_hash, with_tree.items[0].def_hash);
        assert_eq!(base.items[0].body_hash, with_tree.items[0].body_hash);
        assert_eq!(base.items[0].statement, with_tree.items[0].statement);
        let changed = parse(
            "## REQ-100 Title\n\n- priority: P1\n- parent: REQ-Z\n- order: 9\n- kind: decision\n\n本文。\n",
        );
        assert_eq!(with_tree.items[0].def_hash, changed.items[0].def_hash);
        assert_eq!(with_tree.items[0].body_hash, changed.items[0].body_hash);
    }

    #[test]
    fn tree_attribute_after_body_text_warns_as_attribute_after_body() {
        let result = parse("## REQ-100 Title\n\n本文。\n\n- parent: REQ-A\n");
        assert!(result.items[0].ext_attrs.tree_parents.is_empty());
        assert!(result.warnings.iter().any(|w| {
            w.kind == ParseWarningKind::AttributeAfterBody && w.detail.as_deref() == Some("parent")
        }));
    }

    #[test]
    fn kind_select_is_parsed() {
        let item = tree_item("- kind: select\n");
        assert_eq!(item.ext_attrs.tree_kind_decl, Some(TreeKindDecl::Select));
        assert_eq!(TreeKindDecl::Select.as_str(), "select");
    }

    #[test]
    fn condition_and_per_parent_condition_are_parsed_verbatim_and_trimmed() {
        let item =
            tree_item("- parent: REQ-A, REQ-B\n- condition:  yes \n- condition@REQ-B : case: B\n");
        assert_eq!(item.ext_attrs.tree_condition.as_deref(), Some("yes"));
        // Only the first `:` splits key from value, so a label may hold one.
        assert_eq!(
            item.ext_attrs
                .tree_condition_per_parent
                .get("REQ-B")
                .map(String::as_str),
            Some("case: B")
        );
        assert!(!item.statement.contains("condition"));
    }

    #[test]
    fn an_empty_condition_is_ignored_with_an_empty_condition_warning() {
        let body =
            "## REQ-100 Title\n\n- parent: REQ-A\n- condition:\n- condition@REQ-A:  \n\n本文。\n";
        let result = parse(body);
        let ext = &result.items[0].ext_attrs;
        assert_eq!(ext.tree_condition, None);
        assert!(ext.tree_condition_per_parent.is_empty());
        let details: Vec<_> = result
            .warnings
            .iter()
            .filter(|w| w.kind == ParseWarningKind::EmptyCondition)
            .map(|w| w.detail.clone().unwrap_or_default())
            .collect();
        assert_eq!(details, vec!["condition", "condition@REQ-A"]);
        assert!(result.warnings[0].to_string().contains("empty condition"));
    }

    #[test]
    fn condition_enters_def_hash_and_ac_hash_but_not_body_hash() {
        let plain = "## REQ-100 Title\n\n- parent: REQ-A\n\n本文。\n\n受入基準:\n- AC1: 表示する\n";
        let yes = "## REQ-100 Title\n\n- parent: REQ-A\n- condition: yes\n\n本文。\n\n受入基準:\n- AC1: 表示する\n";
        let no = "## REQ-100 Title\n\n- parent: REQ-A\n- condition: no\n\n本文。\n\n受入基準:\n- AC1: 表示する\n";
        let per_parent = "## REQ-100 Title\n\n- parent: REQ-A\n- condition@REQ-A: yes\n\n本文。\n\n受入基準:\n- AC1: 表示する\n";
        let [plain, yes, no, per_parent] =
            [plain, yes, no, per_parent].map(|b| parse(b).items.remove(0));
        // Flipping a branch label changes what the item means.
        assert_ne!(yes.def_hash, no.def_hash);
        assert_ne!(yes.acceptance[0].ac_hash, no.acceptance[0].ac_hash);
        // Adding a label is a change too. (A condition-less item keeps the
        // hash it always had — `tree_attributes_do_not_enter_statement_or_hashes`
        // pins that, so no stored baseline turns suspect on upgrade.)
        assert_ne!(plain.def_hash, yes.def_hash);
        // The default and the per-parent spelling are different declarations.
        assert_ne!(yes.def_hash, per_parent.def_hash);
        // body_hash stays M1-only (tree attributes never enter it).
        assert_eq!(plain.body_hash, yes.body_hash);
        assert_eq!(yes.body_hash, no.body_hash);
        // Whitespace around the label is not a change.
        let spaced = parse("## REQ-100 Title\n\n- parent: REQ-A\n- condition:   yes  \n\n本文。\n\n受入基準:\n- AC1: 表示する\n").items.remove(0);
        assert_eq!(yes.def_hash, spaced.def_hash);
    }

    #[test]
    fn condition_after_body_text_warns_as_attribute_after_body() {
        let result = parse("## REQ-100 Title\n\n本文。\n\n- condition@REQ-A: yes\n");
        assert!(result.items[0]
            .ext_attrs
            .tree_condition_per_parent
            .is_empty());
        assert!(result.warnings.iter().any(|w| {
            w.kind == ParseWarningKind::AttributeAfterBody
                && w.detail.as_deref() == Some("condition@REQ-A")
        }));
    }

    // -- t-vfix.8: prefix of another layer without `- layer:` --

    #[test]
    fn other_layer_prefix_without_layer_attr_warns() {
        // `ST` is system_test's prefix; the document is a requirement doc.
        let result = parse("## ST-001 Lockout\n\nBody.\n");
        assert_eq!(result.items.len(), 1, "still an item");
        assert_eq!(
            result.items[0].effective_layer.as_deref(),
            Some("requirement")
        );
        let w: Vec<_> = result
            .warnings
            .iter()
            .filter(|w| w.kind == ParseWarningKind::LayerPrefixMismatch)
            .collect();
        assert_eq!(w.len(), 1, "{:?}", result.warnings);
        assert_eq!(w[0].id.as_deref(), Some("ST-001"));
        let text = w[0].to_string();
        assert!(
            text.contains("ST-001") && text.contains("requirement"),
            "{text}"
        );
        assert!(text.contains("- layer:"), "{text}");
    }

    #[test]
    fn other_layer_prefix_with_layer_attr_or_own_prefix_does_not_warn() {
        let result = parse(
            "## ST-001 Lockout\n\n- layer: system_test\n\nBody.\n\n## REQ-002 Own prefix\n\nBody.\n",
        );
        assert_eq!(result.items.len(), 2);
        assert!(
            result
                .warnings
                .iter()
                .all(|w| w.kind != ParseWarningKind::LayerPrefixMismatch),
            "{:?}",
            result.warnings
        );
    }

    // -- t-vfix.8: order@/condition@ naming a parent the item does not declare --

    #[test]
    fn order_and_condition_at_unknown_parent_warn() {
        let result = parse(
            "## REQ-010 Child\n\n- parent: REQ-001\n- order@REQ-001: 1\n- order@REQ-009: 2\n\
             - condition@REQ-008: yes\n\nBody.\n",
        );
        let mut details: Vec<String> = result
            .warnings
            .iter()
            .filter(|w| w.kind == ParseWarningKind::AttrUnknownParent)
            .filter_map(|w| w.detail.clone())
            .collect();
        details.sort();
        assert_eq!(details, vec!["condition@REQ-008", "order@REQ-009"]);
    }

    #[test]
    fn order_at_declared_parent_does_not_warn() {
        let result = parse("## REQ-010 Child\n\n- parent: REQ-001\n- order@REQ-001: 1\n\nBody.\n");
        assert!(
            result
                .warnings
                .iter()
                .all(|w| w.kind != ParseWarningKind::AttrUnknownParent),
            "{:?}",
            result.warnings
        );
    }

    #[test]
    fn is_ac_trigger_recognizes_bullet_prefixed_acceptance_criteria() {
        assert!(is_ac_trigger_line("- acceptance_criteria:"));
        assert!(is_ac_trigger_line("- acceptance_criteria："));
        assert!(is_ac_trigger_line("* acceptance_criteria:"));
        assert!(is_ac_trigger_line("+ acceptance_criteria:"));
        assert!(is_ac_trigger_line("  - acceptance_criteria:"));
        assert!(is_ac_trigger_line("- acceptance:"));
        assert!(is_ac_trigger_line("- Acceptance Criteria:"));
        assert!(is_ac_trigger_line("- **acceptance criteria**:"));
        assert!(!is_ac_trigger_line("- acceptance_criteria_extra:"));
    }

    #[test]
    fn bullet_prefixed_ac_block_is_parsed() {
        let body = "\
## REQ-001 Feature

- priority: high
- acceptance_criteria:
  - AC1(gwt): Given X When Y Then Z
  - AC2(text): Something else

Statement text.
";
        let result = parse(body);
        assert_eq!(result.items.len(), 1);
        let item = &result.items[0];
        assert_eq!(
            item.acceptance.len(),
            2,
            "expected 2 AC items, got {:?}",
            item.acceptance
        );
        assert_eq!(item.acceptance[0].label, "AC1");
        assert_eq!(item.acceptance[1].label, "AC2");
    }

    #[test]
    fn bullet_acceptance_with_checkbox_format_is_parsed() {
        let body = "\
## REQ-PLA-001 Feature

- acceptance:
  - [ ] First criterion
  - [ ] Second criterion

Statement.
";
        let result = parse(body);
        assert_eq!(result.items.len(), 1);
        let item = &result.items[0];
        assert_eq!(
            item.acceptance.len(),
            2,
            "expected 2 AC items, got {:?}",
            item.acceptance
        );
    }
}
