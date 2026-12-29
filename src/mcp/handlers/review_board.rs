//! `handoff_review_init` and `handoff_review_add` tools (RB-001, RB-002): the
//! write side that creates the User Review Board (`.handoff/review_board.md`)
//! and appends items to it.

use anyhow::{bail, Result};
use serde_json::{json, Value};

use super::HandlerContext;
use crate::storage::docs::DocSet;
use crate::storage::review_board::{add_item, board_path, init_board, NewReviewItem, BOARD_FILE};
use crate::storage::review_images::{ImageCopy, ImageResolver};
use crate::storage::review_section::image_link_paths;
use crate::storage::tasks::find_task_dir_by_id;

/// Reads an optional string argument; present-but-not-a-string is an error so
/// a mistyped value is not silently dropped.
fn optional_str<'a>(arguments: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => bail!("'{key}' must be a string"),
    }
}

fn required_str<'a>(arguments: &'a Value, key: &str) -> Result<&'a str> {
    optional_str(arguments, key)?.ok_or_else(|| anyhow::anyhow!("'{key}' parameter is required"))
}

fn string_array<'a>(arguments: &'a Value, key: &str) -> Result<Vec<&'a str>> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_str()
                    .ok_or_else(|| anyhow::anyhow!("'{key}' must be an array of strings"))
            })
            .collect(),
        Some(_) => bail!("'{key}' must be an array of strings"),
    }
}

/// Reads an optional flag; present-but-not-a-boolean is an error.
fn optional_bool(arguments: &Value, key: &str) -> Result<Option<bool>> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => bail!("'{key}' must be a boolean"),
    }
}

/// Reads an optional JSON number; present-but-not-a-number is an error.
fn optional_number(arguments: &Value, key: &str) -> Result<Option<f64>> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_f64()
            .map(Some)
            .ok_or_else(|| anyhow::anyhow!("'{key}' must be a finite number")),
        Some(_) => bail!("'{key}' must be a number"),
    }
}

/// `handoff_review_init`: creates the board with the default categories when
/// it does not exist; an existing board is left untouched.
pub fn handle_init(ctx: &HandlerContext, _arguments: &Value) -> Result<String> {
    let created = init_board(&ctx.handoff_dir)?;
    let path = board_path(&ctx.handoff_dir);
    let result = json!({
        "created": created,
        "path": format!(".handoff/{BOARD_FILE}"),
        "exists": path.exists(),
    });
    serde_json::to_string_pretty(&result).map_err(Into::into)
}

/// `handoff_review_add`: appends one item to its category (created when it
/// does not exist yet) and returns the new stable id.
pub fn handle_add(ctx: &HandlerContext, arguments: &Value) -> Result<String> {
    let title = required_str(arguments, "title")?;
    let category = required_str(arguments, "category")?;
    let image_paths: Vec<String> = string_array(arguments, "image_paths")?
        .into_iter()
        .map(str::to_string)
        .collect();

    let mut images = GivenImages::new(ctx);
    let image_paths = image_paths
        .iter()
        .map(|given| images.take("image_paths", given))
        .collect::<Result<Vec<_>>>()?;
    let mut comparison = |key: &str| -> Result<Option<String>> {
        match optional_str(arguments, key)?.filter(|given| !given.trim().is_empty()) {
            Some(given) => images.take(key, given).map(Some),
            None => Ok(None),
        }
    };
    let expected_image = comparison("expected_image")?;
    let actual_image = comparison("actual_image")?;
    let diff_image = comparison("diff_image")?;
    let body = optional_str(arguments, "body")?;
    images.check_body(body);

    let item = NewReviewItem {
        title,
        category,
        body,
        priority: optional_str(arguments, "priority")?,
        assignee: optional_str(arguments, "assignee")?,
        task_id: optional_str(arguments, "task_id")?,
        doc_id: optional_str(arguments, "doc_id")?,
        item_type: optional_str(arguments, "item_type")?,
        recommended: optional_str(arguments, "recommended")?,
        provisional: optional_bool(arguments, "provisional")?.unwrap_or(false),
        expected_image: expected_image.as_deref(),
        actual_image: actual_image.as_deref(),
        diff_image: diff_image.as_deref(),
        similarity_pct: optional_number(arguments, "similarity_pct")?,
        threshold: optional_number(arguments, "threshold")?,
        image_paths: &image_paths,
        image_copies: &images.copies,
    };
    let mut added = add_item(&ctx.handoff_dir, &item, chrono::Utc::now().date_naive())?;

    added.warnings.append(&mut images.warnings);
    added.warnings.extend(unknown_links(ctx, &item));

    let result = json!({
        "id": added.id,
        "category": added.category,
        "category_created": added.category_created,
        "board_created": added.board_created,
        "images": images.report,
        "warnings": added.warnings,
        "path": format!(".handoff/{BOARD_FILE}"),
    });
    serde_json::to_string_pretty(&result).map_err(Into::into)
}

/// Warnings for a `task_id` or `doc_id` that names nothing: the item would lead
/// the user, and whoever carries out the answer, nowhere.
fn unknown_links(ctx: &HandlerContext, item: &NewReviewItem<'_>) -> Vec<String> {
    let given = |value: Option<&str>| {
        value
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
    };
    let mut warnings = Vec::new();
    if let Some(id) = given(item.task_id) {
        match find_task_dir_by_id(&ctx.handoff_dir.join("tasks"), &id) {
            Ok(Some(_)) => {}
            Ok(None) => warnings.push(format!(
                "task_id '{id}' names no task of this project; it was written as given"
            )),
            Err(e) => warnings.push(format!("task_id '{id}' could not be looked up: {e:#}")),
        }
    }
    if let Some(id) = given(item.doc_id) {
        match DocSet::load(&ctx.handoff_dir) {
            Ok(set) if set.docs().iter().any(|d| d.id == id || d.slug == id) => {}
            Ok(_) => warnings.push(format!(
                "doc_id '{id}' names no document of this project; it was written as given"
            )),
            Err(e) => warnings.push(format!("doc_id '{id}' could not be looked up: {e:#}")),
        }
    }
    warnings
}

/// The image paths of one call: how each is stored, and what to tell the
/// caller about them (FR-RMAP-023).
pub(super) struct GivenImages<'a> {
    resolver: ImageResolver<'a>,
    /// Files to be written into `.handoff/` with the item.
    pub copies: Vec<ImageCopy>,
    /// `{field, given, written, copied}` per image, for the reply.
    pub report: Vec<Value>,
    pub warnings: Vec<String>,
}

impl<'a> GivenImages<'a> {
    pub fn new(ctx: &'a HandlerContext) -> Self {
        Self {
            resolver: ImageResolver::new(&ctx.project_dir, &ctx.handoff_dir),
            copies: Vec::new(),
            report: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// The path the board stores for `given`, the value of `field`.
    pub fn take(&mut self, field: &str, given: &str) -> Result<String> {
        let image = self.resolver.resolve(field, given)?;
        self.report.push(json!({
            "field": field,
            "given": image.given,
            "written": image.written,
            "copied": image.copy.is_some(),
        }));
        self.copies.extend(image.copy);
        self.warnings.extend(image.warning);
        Ok(image.written)
    }

    /// Adds a warning for each image link in `body` that leads nowhere.
    pub fn check_body(&mut self, body: Option<&str>) {
        let links = image_link_paths(body.unwrap_or_default());
        self.warnings.extend(self.resolver.check_links(&links));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> (tempfile::TempDir, HandlerContext) {
        let dir = tempfile::tempdir().unwrap();
        let handoff_dir = dir.path().join(".handoff");
        std::fs::create_dir_all(&handoff_dir).unwrap();
        let ctx = HandlerContext {
            agent_id: None,
            project_dir: dir.path().to_path_buf(),
            handoff_dir,
        };
        (dir, ctx)
    }

    #[test]
    fn add_returns_warnings_for_a_mixed_line_ending_board() {
        let (_d, ctx) = ctx();
        std::fs::write(board_path(&ctx.handoff_dir), "## X\r\n\n").unwrap();
        let out: Value = serde_json::from_str(
            &handle_add(&ctx, &json!({"title": "A", "category": "X"})).unwrap(),
        )
        .unwrap();
        assert_eq!(out["id"], "R-001");
        let warnings = out["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].as_str().unwrap().contains("LF and CRLF"));
    }

    #[test]
    fn add_on_a_clean_board_returns_an_empty_warnings_array() {
        let (_d, ctx) = ctx();
        let out: Value = serde_json::from_str(
            &handle_add(&ctx, &json!({"title": "A", "category": "X"})).unwrap(),
        )
        .unwrap();
        assert_eq!(out["warnings"], json!([]));
    }
}
