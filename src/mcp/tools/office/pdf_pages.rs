//! PDF page-tree operations (round 6, r6-pdf-a, plan §2.2/§3.3).
//!
//! Covers `pdf_rotate_page`, `pdf_insert_page`, `pdf_move_page`, the
//! multi-page form of `pdf_delete_page` and `pdf_extract_pages`.
//!
//! Every in-place write goes through the shared write precondition of
//! [`super::edit_pdf`] (load + non-empty assertions, in-memory validation,
//! serialize + reload self-check, atomic write); the page-tree invariants of
//! plan §3.3 — `/Count` chain, `/Parent` pointers, Kids traversal order — are
//! maintained explicitly.

use super::edit_pdf::{
    open_pdf_for_edit, pdf_error, pdf_success, write_pdf_checked, DECRYPTED_INPUT_NOTE,
};
use super::OfficeParams;
use crate::mcp::tools::edit::FileEditResult;
use crate::tool_err;
use crate::utils::file_utils::ensure_path_within_working_dir;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Location of one page object inside the page tree.
pub(crate) struct PageLoc {
    /// The `/Pages` node holding the page in its `/Kids` array.
    pub(crate) parent: lopdf::ObjectId,
    /// Index of the page in that `/Kids` array.
    pub(crate) index: usize,
}

/// Page object ids in document order (the indexing of `Document::get_pages`).
fn page_ids(doc: &lopdf::Document) -> Vec<lopdf::ObjectId> {
    doc.get_pages().into_values().collect()
}

/// The `/Kids` array of a page tree node (dereferencing an indirect array).
fn kids(doc: &lopdf::Document, node: lopdf::ObjectId) -> Result<Vec<lopdf::Object>, String> {
    doc.get_dictionary(node)
        .and_then(|dict| dict.get_deref(b"Kids", doc))
        .and_then(lopdf::Object::as_array)
        .cloned()
        .map_err(|_| format!("page tree node {} has no /Kids array", node.0))
}

fn set_kids(
    doc: &mut lopdf::Document,
    node: lopdf::ObjectId,
    new_kids: Vec<lopdf::Object>,
) -> Result<(), String> {
    doc.get_dictionary_mut(node)
        .map_err(|e| e.to_string())?
        .set("Kids", new_kids);
    Ok(())
}

/// Locate the `/Pages` node of page `page_no` (1-based page number) and the
/// page's slot in its `/Kids` array.
pub(crate) fn locate_page(doc: &lopdf::Document, page_no: u32) -> Result<PageLoc, String> {
    let page_id = doc
        .get_pages()
        .get(&page_no)
        .copied()
        .ok_or_else(|| format!("page {} not found in PDF", page_no))?;
    let page = doc.get_dictionary(page_id).map_err(|e| e.to_string())?;
    let parent = page
        .get(b"Parent")
        .and_then(lopdf::Object::as_reference)
        .map_err(|_| format!("page {} has no /Parent entry", page_no))?;
    let index = kids(doc, parent)?
        .iter()
        .position(|kid| kid.as_reference().ok() == Some(page_id))
        .ok_or_else(|| format!("page {} is missing from its page tree node", page_no))?;
    Ok(PageLoc { parent, index })
}

/// Add `delta` to every `/Count` along the `/Parent` chain starting at `from`.
pub(crate) fn bump_counts(
    doc: &mut lopdf::Document,
    from: lopdf::ObjectId,
    delta: i64,
) -> Result<(), String> {
    let mut current = Some(from);
    while let Some(node_id) = current {
        let node = doc.get_dictionary_mut(node_id).map_err(|e| e.to_string())?;
        let count = node
            .get(b"Count")
            .and_then(lopdf::Object::as_i64)
            .map_err(|_| format!("page tree node {} has no numeric /Count", node_id.0))?;
        node.set("Count", count + delta);
        current = node
            .get(b"Parent")
            .and_then(lopdf::Object::as_reference)
            .ok();
    }
    Ok(())
}

/// First value of `key` on the page itself or on an ancestor `/Pages` node
/// (inheritable page attributes).
fn inherited_attribute(
    doc: &lopdf::Document,
    page_id: lopdf::ObjectId,
    key: &[u8],
) -> Option<lopdf::Object> {
    let mut current = Some(page_id);
    let mut depth = 0usize;
    while let Some(id) = current {
        if depth > 64 {
            return None;
        }
        depth += 1;
        let dict = doc.get_dictionary(id).ok()?;
        if let Ok(value) = dict.get(key) {
            return Some(value.clone());
        }
        current = dict
            .get(b"Parent")
            .ok()
            .and_then(|parent| parent.as_reference().ok());
    }
    None
}

/// Blank page dictionary with the geometry of `reference` (plan §2.2:
/// shallow-copy MediaBox/CropBox/Resources/Rotate, never Contents/Annots).
pub(crate) fn blank_page_dict(
    doc: &lopdf::Document,
    reference: lopdf::ObjectId,
) -> Result<lopdf::Dictionary, String> {
    let source = doc.get_dictionary(reference).map_err(|e| e.to_string())?;
    let mut page = lopdf::Dictionary::new();
    page.set("Type", "Page");
    for key in [b"MediaBox".as_slice(), b"CropBox", b"Resources", b"Rotate"] {
        if let Ok(value) = source.get(key) {
            page.set(key, value.clone());
        } else if let Some(value) = inherited_attribute(doc, reference, key) {
            page.set(key, value);
        }
    }
    Ok(page)
}

/// Validate a `page_indices` array against a page count: out-of-range and
/// duplicate entries fail loudly (plan §2.7).
fn validate_page_indices(indices: &[usize], page_count: usize) -> Result<(), String> {
    if indices.is_empty() {
        return Err("page_indices must not be empty".to_string());
    }
    let mut seen = BTreeSet::new();
    for &index in indices {
        if index >= page_count {
            return Err(format!(
                "page_indices contains out-of-range index {} (0-{})",
                index,
                page_count.saturating_sub(1)
            ));
        }
        if !seen.insert(index) {
            return Err(format!("page_indices contains duplicate index {}", index));
        }
    }
    Ok(())
}

// ============================================================================
// pdf_rotate_page
// ============================================================================

pub(crate) fn pdf_rotate_page(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
) -> FileEditResult {
    const MODE: &str = "pdf_rotate_page";
    let Some(rotation) = op.rotation else {
        return pdf_error(
            display_path,
            MODE,
            "rotation is required for pdf_rotate_page".to_string(),
        );
    };
    if rotation % 90 != 0 {
        return pdf_error(
            display_path,
            MODE,
            format!("rotation {} is not a multiple of 90", rotation),
        );
    }
    let Some(page_idx) = op.page_index else {
        return pdf_error(
            display_path,
            MODE,
            "page_index is required for pdf_rotate_page".to_string(),
        );
    };

    let mut doc = match open_pdf_for_edit(path, op) {
        Ok(doc) => doc,
        Err(message) => return pdf_error(display_path, MODE, message),
    };
    let was_encrypted = doc.was_encrypted();

    let ids = page_ids(&doc);
    if page_idx >= ids.len() {
        return pdf_error(
            display_path,
            MODE,
            format!(
                "page_index {} out of range (0-{})",
                page_idx,
                ids.len().saturating_sub(1)
            ),
        );
    }
    let normalized = ((rotation % 360) + 360) % 360;
    match doc.get_dictionary_mut(ids[page_idx]) {
        Ok(page) => page.set("Rotate", normalized),
        Err(e) => return pdf_error(display_path, MODE, e.to_string()),
    }

    if let Err(e) = write_pdf_checked(path, &mut doc, ids.len()) {
        return pdf_error(display_path, MODE, e);
    }

    let mut preview = vec![format!(
        "Rotated page {} to {} degrees.",
        page_idx + 1,
        normalized
    )];
    if was_encrypted {
        preview.push(DECRYPTED_INPUT_NOTE.to_string());
    }
    pdf_success(
        display_path,
        MODE,
        preview,
        Some(0),
        Some(0),
        Some(0),
        false,
    )
}

// ============================================================================
// pdf_insert_page
// ============================================================================

pub(crate) fn pdf_insert_page(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
) -> FileEditResult {
    const MODE: &str = "pdf_insert_page";
    let Some(position) = op.page_index else {
        return pdf_error(
            display_path,
            MODE,
            "page_index is required for pdf_insert_page".to_string(),
        );
    };

    let mut doc = match open_pdf_for_edit(path, op) {
        Ok(doc) => doc,
        Err(message) => return pdf_error(display_path, MODE, message),
    };
    let was_encrypted = doc.was_encrypted();

    let ids = page_ids(&doc);
    let page_count = ids.len();
    if page_count == 0 {
        return pdf_error(
            display_path,
            MODE,
            "PDF has no pages. Use operation=\"create\" to create a PDF first.".to_string(),
        );
    }
    if position > page_count {
        return pdf_error(
            display_path,
            MODE,
            format!("page_index {} out of range (0-{})", position, page_count),
        );
    }

    // Insert before the page currently at `position`; appending copies the
    // last page instead (plan §2.2).
    let (parent, slot, reference) = if position < page_count {
        match locate_page(&doc, (position + 1) as u32) {
            Ok(loc) => (loc.parent, loc.index, ids[position]),
            Err(e) => return pdf_error(display_path, MODE, e),
        }
    } else {
        match locate_page(&doc, page_count as u32) {
            Ok(loc) => (loc.parent, loc.index + 1, ids[page_count - 1]),
            Err(e) => return pdf_error(display_path, MODE, e),
        }
    };

    let mut page = match blank_page_dict(&doc, reference) {
        Ok(page) => page,
        Err(e) => return pdf_error(display_path, MODE, e),
    };
    page.set("Parent", parent);
    let new_id = doc.add_object(lopdf::Object::Dictionary(page));

    let mut new_kids = match kids(&doc, parent) {
        Ok(kids) => kids,
        Err(e) => return pdf_error(display_path, MODE, e),
    };
    new_kids.insert(slot, lopdf::Object::Reference(new_id));
    if let Err(e) = set_kids(&mut doc, parent, new_kids) {
        return pdf_error(display_path, MODE, e);
    }
    if let Err(e) = bump_counts(&mut doc, parent, 1) {
        return pdf_error(display_path, MODE, e);
    }

    if let Err(e) = write_pdf_checked(path, &mut doc, page_count + 1) {
        return pdf_error(display_path, MODE, e);
    }

    let mut preview = vec![format!(
        "Inserted a blank page at position {} ({} pages).",
        position,
        page_count + 1
    )];
    if was_encrypted {
        preview.push(DECRYPTED_INPUT_NOTE.to_string());
    }
    pdf_success(
        display_path,
        MODE,
        preview,
        Some(0),
        Some(1),
        Some(0),
        false,
    )
}

// ============================================================================
// pdf_move_page
// ============================================================================

/// Resolve the page selection of `pdf_move_page` (P1-2): exactly one of
/// `page_index` (one page) or `page_indices` (a block moved in the given
/// order). Any other combination is a readable error — the acceptance run
/// found every combination rejected, which made the operation unreachable.
fn move_page_selection(op: &OfficeParams) -> Result<Vec<usize>, String> {
    match (op.page_index, op.page_indices.as_deref()) {
        (Some(_), Some(_)) => Err(
            "'page_index' and 'page_indices' are mutually exclusive for pdf_move_page; pass \
             'page_index' for a single page or 'page_indices' for a block, not both."
                .to_string(),
        ),
        (Some(from), None) => Ok(vec![from]),
        (None, Some(indices)) => Ok(indices.to_vec()),
        (None, None) => Err(
            "pdf_move_page requires 'to_index' plus exactly one of 'page_index' (single page) or \
             'page_indices' (block of pages, moved in the given order)."
                .to_string(),
        ),
    }
}

pub(crate) fn pdf_move_page(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    const MODE: &str = "pdf_move_page";
    let Some(to) = op.to_index else {
        return pdf_error(
            display_path,
            MODE,
            "to_index is required for pdf_move_page (0-based position the moved page(s) land on)."
                .to_string(),
        );
    };
    let single = op.page_index.is_some();
    let selection = match move_page_selection(op) {
        Ok(selection) => selection,
        Err(message) => return pdf_error(display_path, MODE, message),
    };

    let mut doc = match open_pdf_for_edit(path, op) {
        Ok(doc) => doc,
        Err(message) => return pdf_error(display_path, MODE, message),
    };
    let was_encrypted = doc.was_encrypted();

    let ids = page_ids(&doc);
    let page_count = ids.len();
    if page_count == 0 {
        return pdf_error(display_path, MODE, "PDF has no pages to move.".to_string());
    }
    if single {
        if selection[0] >= page_count {
            return pdf_error(
                display_path,
                MODE,
                format!(
                    "page_index {} out of range (0-{})",
                    selection[0],
                    page_count.saturating_sub(1)
                ),
            );
        }
    } else if let Err(e) = validate_page_indices(&selection, page_count) {
        return pdf_error(display_path, MODE, e);
    }
    let block_len = selection.len();
    let max_to = page_count - block_len;
    if to > max_to {
        let message = if single {
            format!("to_index {} out of range (0-{})", to, max_to)
        } else {
            format!(
                "to_index {} out of range (0-{}) for a block of {} page(s)",
                to, max_to, block_len
            )
        };
        return pdf_error(display_path, MODE, message);
    }

    // Final order: the selected pages keep the given order as one block, the
    // remaining pages keep their relative order, and the block starts at `to`.
    let selected: Vec<lopdf::ObjectId> = selection.iter().map(|&index| ids[index]).collect();
    let mut result: Vec<lopdf::ObjectId> = ids.clone();
    result.retain(|id| !selected.contains(id));
    for (offset, id) in selected.iter().enumerate() {
        result.insert(to + offset, *id);
    }

    if result == ids {
        let preview = if single {
            format!(
                "Page {} is already at position {}; nothing to move.",
                selection[0], to
            )
        } else {
            format!(
                "Selected {} page(s) are already at position {}; nothing to move.",
                block_len, to
            )
        };
        return pdf_success(
            display_path,
            MODE,
            vec![preview],
            Some(0),
            Some(0),
            Some(0),
            false,
        );
    }

    // Apply the difference as a series of single-page moves (a stable
    // "selection sort by moves"): at most one move per position, and the
    // already-placed prefix is never disturbed. Single-page calls need one.
    let mut current = ids.clone();
    for index in 0..current.len() {
        if current[index] == result[index] {
            continue;
        }
        let Some(offset) = current[index + 1..].iter().position(|id| *id == result[index]) else {
            return pdf_error(
                display_path,
                MODE,
                "page order could not be satisfied (the page tree changed while moving)."
                    .to_string(),
            );
        };
        let from = index + 1 + offset;
        if let Err(e) = move_page_once(&mut doc, from, index) {
            return pdf_error(display_path, MODE, e);
        }
        let moved = current.remove(from);
        current.insert(index, moved);
    }

    if let Err(e) = write_pdf_checked(path, &mut doc, page_count) {
        return pdf_error(display_path, MODE, e);
    }

    let preview = if single {
        format!("Moved page {} to position {}.", selection[0], to)
    } else {
        format!(
            "Moved {} page(s) to position {} (in the order given).",
            block_len, to
        )
    };
    let mut preview = vec![preview];
    if was_encrypted {
        preview.push(DECRYPTED_INPUT_NOTE.to_string());
    }
    pdf_success(
        display_path,
        MODE,
        preview,
        Some(0),
        Some(0),
        Some(0),
        false,
    )
}

/// Move the page currently at position `from` to position `to` (`from != to`,
/// both 0-based positions of the current page order). The page is removed from
/// its `/Kids` slot and inserted at the anchor's post-removal slot; `/Parent`
/// and the `/Count` chain follow.
fn move_page_once(doc: &mut lopdf::Document, from: usize, to: usize) -> Result<(), String> {
    let ids = page_ids(doc);
    let page_count = ids.len();
    if from >= page_count {
        return Err(format!(
            "page_index {} out of range (0-{})",
            from,
            page_count.saturating_sub(1)
        ));
    }
    if to >= page_count {
        return Err(format!(
            "to_index {} out of range (0-{})",
            to,
            page_count.saturating_sub(1)
        ));
    }
    if from == to {
        return Ok(());
    }

    // Desired order after the move.
    let mut order = ids.clone();
    let moved = order.remove(from);
    order.insert(to, moved);

    // The moved page goes immediately before `order[0]` (to == 0) or right
    // after `order[to - 1]`; that anchor is looked up by its pre-move index.
    let (anchor, after_anchor) = if to == 0 {
        (order[1], false)
    } else {
        (order[to - 1], true)
    };
    let anchor_index = match ids.iter().position(|id| *id == anchor) {
        Some(index) => index,
        None => return Err("page not found in PDF".to_string()),
    };
    let old_loc = locate_page(doc, (from + 1) as u32)?;
    let anchor_loc = locate_page(doc, (anchor_index + 1) as u32)?;

    // Remove from the old node, then insert at the anchor's post-removal slot
    // in the target node.
    let mut old_kids = kids(doc, old_loc.parent)?;
    old_kids.remove(old_loc.index);
    set_kids(doc, old_loc.parent, old_kids)?;
    let mut target_kids = kids(doc, anchor_loc.parent)?;
    let anchor_slot = match target_kids
        .iter()
        .position(|kid| kid.as_reference().ok() == Some(anchor))
    {
        Some(slot) => slot,
        None => return Err("page is missing from its page tree node".to_string()),
    };
    let slot = if after_anchor {
        anchor_slot + 1
    } else {
        anchor_slot
    };
    target_kids.insert(slot, lopdf::Object::Reference(moved));
    set_kids(doc, anchor_loc.parent, target_kids)?;

    // `/Parent` pointer and the `/Count` chain: -1 on the old chain and +1 on
    // the new one; ancestors shared by both nodes net out to zero.
    doc.get_dictionary_mut(moved)
        .map_err(|e| e.to_string())?
        .set("Parent", anchor_loc.parent);
    bump_counts(doc, old_loc.parent, -1)?;
    bump_counts(doc, anchor_loc.parent, 1)?;
    Ok(())
}

// ============================================================================
// pdf_delete_page (multi-page form)
// ============================================================================

pub(crate) fn pdf_delete_pages(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
) -> FileEditResult {
    const MODE: &str = "pdf_delete_page";
    let Some(indices) = op.page_indices.as_deref() else {
        return pdf_error(
            display_path,
            MODE,
            "page_indices is required for the multi-page form of pdf_delete_page".to_string(),
        );
    };
    if op.page_index.is_some() {
        return pdf_error(
            display_path,
            MODE,
            "page_index and page_indices are mutually exclusive for pdf_delete_page".to_string(),
        );
    }

    let mut doc = match open_pdf_for_edit(path, op) {
        Ok(doc) => doc,
        Err(message) => return pdf_error(display_path, MODE, message),
    };
    let was_encrypted = doc.was_encrypted();

    let page_count = doc.get_pages().len();
    if let Err(e) = validate_page_indices(indices, page_count) {
        return pdf_error(display_path, MODE, e);
    }
    // P2-3: deleting every page used to succeed and left a zero-page file.
    if indices.len() >= page_count {
        return pdf_error(
            display_path,
            MODE,
            format!(
                "Refusing to delete every page of the PDF ({} of {} page(s) selected); at least one page must remain.",
                indices.len(),
                page_count
            ),
        );
    }
    let page_nums: Vec<u32> = indices.iter().map(|index| (*index + 1) as u32).collect();
    doc.delete_pages(&page_nums);

    let deleted = page_nums.len();
    if let Err(e) = write_pdf_checked(path, &mut doc, page_count - deleted) {
        return pdf_error(display_path, MODE, e);
    }

    let mut preview = vec![format!(
        "Deleted {} page(s) from PDF ({} pages before).",
        deleted, page_count
    )];
    if was_encrypted {
        preview.push(DECRYPTED_INPUT_NOTE.to_string());
    }
    pdf_success(
        display_path,
        MODE,
        preview,
        Some(0),
        Some(0),
        Some(deleted),
        false,
    )
}

// ============================================================================
// pdf_extract_pages
// ============================================================================

pub(crate) fn pdf_extract_pages(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
    working_dir: &Path,
) -> FileEditResult {
    const MODE: &str = "pdf_extract_pages";
    if op.output_path.is_some() && op.output_dir.is_some() {
        return pdf_error(
            display_path,
            MODE,
            "output_path and output_dir are mutually exclusive for pdf_extract_pages".to_string(),
        );
    }
    if op.output_path.is_none() && op.output_dir.is_none() {
        return pdf_error(
            display_path,
            MODE,
            "pdf_extract_pages requires exactly one of output_path (single file) or output_dir (split mode)."
                .to_string(),
        );
    }

    let doc = match open_pdf_for_edit(path, op) {
        Ok(doc) => doc,
        Err(message) => return pdf_error(display_path, MODE, message),
    };
    let was_encrypted = doc.was_encrypted();

    let page_count = doc.get_pages().len();
    let indices: Vec<usize> = match op.page_indices.as_deref() {
        Some(indices) => indices.to_vec(),
        None => (0..page_count).collect(),
    };
    if let Err(e) = validate_page_indices(&indices, page_count) {
        return pdf_error(display_path, MODE, e);
    }

    if let Some(output_path) = op.output_path.as_deref() {
        return extract_pages_single_file(
            display_path,
            &doc,
            &indices,
            output_path,
            working_dir,
            was_encrypted,
        );
    }
    let Some(output_dir) = op.output_dir.as_deref() else {
        return pdf_error(
            display_path,
            MODE,
            "pdf_extract_pages requires exactly one of output_path (single file) or output_dir (split mode)."
                .to_string(),
        );
    };
    extract_pages_split(
        path,
        display_path,
        &doc,
        &indices,
        output_dir,
        working_dir,
        was_encrypted,
    )
}

/// `output_path` mode: one new PDF holding the selected pages in order.
fn extract_pages_single_file(
    display_path: &str,
    doc: &lopdf::Document,
    indices: &[usize],
    output_path: &str,
    working_dir: &Path,
    was_encrypted: bool,
) -> FileEditResult {
    const MODE: &str = "pdf_extract_pages";
    let out_path = match ensure_path_within_working_dir(Path::new(output_path), working_dir) {
        Ok(path) => path,
        Err(e) => return pdf_error(display_path, MODE, e),
    };
    if out_path.exists() {
        return pdf_error(
            display_path,
            MODE,
            format!(
                "Output PDF '{}' already exists; pdf_extract_pages does not overwrite files.",
                output_path
            ),
        );
    }
    let mut extracted = match extract_pages(doc, indices) {
        Ok(extracted) => extracted,
        Err(e) => return pdf_error(display_path, MODE, e),
    };
    if let Err(e) = write_pdf_checked(&out_path, &mut extracted, indices.len()) {
        return pdf_error(display_path, MODE, e);
    }

    let mut preview = vec![format!(
        "Extracted {} page(s) to '{}'.",
        indices.len(),
        output_path
    )];
    if was_encrypted {
        preview.push(DECRYPTED_INPUT_NOTE.to_string());
    }
    pdf_success(display_path, MODE, preview, Some(0), Some(0), Some(0), true)
}

/// `output_dir` mode: one `{stem}_page_{n}.pdf` per selected page
/// (`n` = source page number + 1, plan §2.2).
fn extract_pages_split(
    path: &Path,
    display_path: &str,
    doc: &lopdf::Document,
    indices: &[usize],
    output_dir: &str,
    working_dir: &Path,
    was_encrypted: bool,
) -> FileEditResult {
    const MODE: &str = "pdf_extract_pages";
    let dir = match ensure_path_within_working_dir(Path::new(output_dir), working_dir) {
        Ok(dir) => dir,
        Err(e) => return pdf_error(display_path, MODE, e),
    };
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return pdf_error(display_path, MODE, tool_err!("create output directory", e));
    }
    // Re-validate after creation so a path component that only appeared now
    // (e.g. a fresh symlink) cannot escape the working directory.
    let dir = match ensure_path_within_working_dir(&dir, working_dir) {
        Ok(dir) => dir,
        Err(e) => return pdf_error(display_path, MODE, e),
    };

    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("pdf")
        .to_string();
    let mut targets: Vec<(PathBuf, usize)> = Vec::new();
    for &index in indices {
        let target = dir.join(format!("{}_page_{}.pdf", stem, index + 1));
        if target.exists() {
            return pdf_error(
                display_path,
                MODE,
                format!(
                    "Output PDF '{}' already exists; pdf_extract_pages does not overwrite files.",
                    target.display()
                ),
            );
        }
        targets.push((target, index));
    }

    for (target, index) in &targets {
        let mut extracted = match extract_pages(doc, &[*index]) {
            Ok(extracted) => extracted,
            Err(e) => return pdf_error(display_path, MODE, e),
        };
        if let Err(e) = write_pdf_checked(target, &mut extracted, 1) {
            return pdf_error(display_path, MODE, e);
        }
    }

    let mut preview = vec![format!(
        "Split {} page(s) into '{}' ({} file(s)).",
        indices.len(),
        output_dir,
        targets.len()
    )];
    if was_encrypted {
        preview.push(DECRYPTED_INPUT_NOTE.to_string());
    }
    pdf_success(display_path, MODE, preview, Some(0), Some(0), Some(0), true)
}

// ============================================================================
// Extraction engine (reference-closure copy, plan §3.3-5)
// ============================================================================

/// Build a new document holding `indices` in the given order: every object
/// reachable from the selected pages is copied (reference closure), the new
/// page tree is flat, and inherited page attributes are materialized on the
/// copies so the output does not depend on the source tree.
pub(crate) fn extract_pages(
    src: &lopdf::Document,
    indices: &[usize],
) -> Result<lopdf::Document, String> {
    let src_pages = src.get_pages();
    let mut dst = lopdf::Document::with_version(src.version.clone());
    let mut copied: std::collections::BTreeMap<lopdf::ObjectId, lopdf::ObjectId> =
        std::collections::BTreeMap::new();
    let mut new_page_ids = Vec::with_capacity(indices.len());

    for &index in indices {
        let page_no = (index + 1) as u32;
        let src_id = src_pages
            .get(&page_no)
            .copied()
            .ok_or_else(|| format!("page {} not found in PDF", page_no))?;
        new_page_ids.push(copy_page(src, &mut dst, src_id, &mut copied)?);
    }

    let pages_id = dst.new_object_id();
    for &page_id in &new_page_ids {
        dst.get_dictionary_mut(page_id)
            .map_err(|e| e.to_string())?
            .set("Parent", pages_id);
    }
    let mut pages = lopdf::Dictionary::new();
    pages.set("Type", "Pages");
    pages.set(
        "Kids",
        new_page_ids
            .iter()
            .map(|id| lopdf::Object::Reference(*id))
            .collect::<Vec<_>>(),
    );
    pages.set("Count", new_page_ids.len() as i64);
    dst.objects
        .insert(pages_id, lopdf::Object::Dictionary(pages));

    let mut catalog = lopdf::Dictionary::new();
    catalog.set("Type", "Catalog");
    catalog.set("Pages", pages_id);
    let catalog_id = dst.add_object(lopdf::Object::Dictionary(catalog));
    dst.trailer.set("Root", catalog_id);

    Ok(dst)
}

/// Copy one page dictionary (minus `/Parent`) plus its reference closure and
/// the inheritable attributes it does not carry itself.
fn copy_page(
    src: &lopdf::Document,
    dst: &mut lopdf::Document,
    src_id: lopdf::ObjectId,
    copied: &mut std::collections::BTreeMap<lopdf::ObjectId, lopdf::ObjectId>,
) -> Result<lopdf::ObjectId, String> {
    if let Some(&new_id) = copied.get(&src_id) {
        return Ok(new_id);
    }
    let page = src.get_dictionary(src_id).map_err(|e| e.to_string())?;
    let new_id = dst.new_object_id();
    copied.insert(src_id, new_id);

    let mut copied_page = lopdf::Dictionary::new();
    for (key, value) in page.iter() {
        if key.as_slice() == b"Parent" {
            continue;
        }
        copied_page.set(key.clone(), copy_object(src, dst, value, copied)?);
    }
    for key in [b"Resources".as_slice(), b"MediaBox", b"CropBox", b"Rotate"] {
        if page.has(key) {
            continue;
        }
        if let Some(value) = inherited_attribute(src, src_id, key) {
            copied_page.set(key, copy_object(src, dst, &value, copied)?);
        }
    }

    dst.objects
        .insert(new_id, lopdf::Object::Dictionary(copied_page));
    Ok(new_id)
}

/// Copy an indirect object (and everything it references) into `dst`.
fn copy_indirect(
    src: &lopdf::Document,
    dst: &mut lopdf::Document,
    src_id: lopdf::ObjectId,
    copied: &mut std::collections::BTreeMap<lopdf::ObjectId, lopdf::ObjectId>,
) -> Result<lopdf::ObjectId, String> {
    if let Some(&new_id) = copied.get(&src_id) {
        return Ok(new_id);
    }
    let object = src
        .objects
        .get(&src_id)
        .cloned()
        .ok_or_else(|| format!("object {} {} not found in PDF", src_id.0, src_id.1))?;
    let new_id = dst.new_object_id();
    copied.insert(src_id, new_id);
    let copied_object = copy_object(src, dst, &object, copied)?;
    dst.objects.insert(new_id, copied_object);
    Ok(new_id)
}

fn copy_object(
    src: &lopdf::Document,
    dst: &mut lopdf::Document,
    object: &lopdf::Object,
    copied: &mut std::collections::BTreeMap<lopdf::ObjectId, lopdf::ObjectId>,
) -> Result<lopdf::Object, String> {
    Ok(match object {
        lopdf::Object::Reference(id) => {
            lopdf::Object::Reference(copy_indirect(src, dst, *id, copied)?)
        }
        lopdf::Object::Array(items) => lopdf::Object::Array(
            items
                .iter()
                .map(|item| copy_object(src, dst, item, copied))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        lopdf::Object::Dictionary(dict) => {
            lopdf::Object::Dictionary(copy_dict(src, dst, dict, copied)?)
        }
        lopdf::Object::Stream(stream) => {
            let mut copied_stream = stream.clone();
            copied_stream.dict = copy_dict(src, dst, &stream.dict, copied)?;
            lopdf::Object::Stream(copied_stream)
        }
        other => other.clone(),
    })
}

fn copy_dict(
    src: &lopdf::Document,
    dst: &mut lopdf::Document,
    dict: &lopdf::Dictionary,
    copied: &mut std::collections::BTreeMap<lopdf::ObjectId, lopdf::ObjectId>,
) -> Result<lopdf::Dictionary, String> {
    let mut copied_dict = lopdf::Dictionary::new();
    for (key, value) in dict.iter() {
        copied_dict.set(key.clone(), copy_object(src, dst, value, copied)?);
    }
    Ok(copied_dict)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tools::office::test_fixtures::{
        office_params, write_encrypted_test_pdf, write_test_pdf,
    };

    fn params(operation: &str, path: &Path) -> OfficeParams {
        let mut params = office_params(operation, path);
        params.file_type = Some("pdf".to_string());
        params
    }

    fn load(path: &Path) -> lopdf::Document {
        lopdf::Document::load(path).expect("load fixture")
    }

    fn text_of_page(doc: &lopdf::Document, page_no: u32) -> String {
        doc.extract_text(&[page_no])
            .unwrap_or_default()
            .trim()
            .to_string()
    }

    fn all_texts(doc: &lopdf::Document) -> Vec<String> {
        (1..=doc.get_pages().len() as u32)
            .map(|page_no| text_of_page(doc, page_no))
            .collect()
    }

    /// Every `/Pages` node's `/Count` must equal the number of reachable
    /// pages beneath it (plan §3.3-1) and every page must point back to its
    /// node (plan §3.3-2).
    fn assert_page_tree_invariants(doc: &lopdf::Document) {
        fn reachable_pages(doc: &lopdf::Document, node: lopdf::ObjectId) -> usize {
            let kids = kids(doc, node).expect("/Kids");
            let mut total = 0;
            for kid in kids {
                let id = kid.as_reference().expect("kid reference");
                let dict = doc.get_dictionary(id).expect("kid dictionary");
                if dict.has_type(b"Page") {
                    assert_eq!(
                        dict.get(b"Parent")
                            .and_then(lopdf::Object::as_reference)
                            .ok(),
                        Some(node),
                        "page {id:?} must point back to its node"
                    );
                    total += 1;
                } else {
                    total += reachable_pages(doc, id);
                }
            }
            let count = doc
                .get_dictionary(node)
                .and_then(|dict| dict.get(b"Count"))
                .and_then(lopdf::Object::as_i64)
                .expect("/Count");
            assert_eq!(count as usize, total, "node {node:?} /Count mismatch");
            total
        }

        let root = doc
            .catalog()
            .and_then(|catalog| catalog.get(b"Pages"))
            .and_then(lopdf::Object::as_reference)
            .expect("catalog /Pages");
        let total = reachable_pages(doc, root);
        assert_eq!(total, doc.get_pages().len());
    }

    #[test]
    fn test_pdf_rotate_page_values_scope_and_errors() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("rotate.pdf");
        write_test_pdf(&path, &["A", "B", "C"]);

        let mut op = params("pdf_rotate_page", &path);
        op.page_index = Some(1);
        op.rotation = Some(90);
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_rotate_page",
            temp_dir.path(),
        );
        assert!(result.success, "{:?}", result.error);
        assert!(result.preview.unwrap_or_default()[0].contains("Rotated page 2 to 90 degrees."));

        let doc = load(&path);
        let ids: Vec<_> = doc.get_pages().into_values().collect();
        assert_eq!(
            doc.get_dictionary(ids[1])
                .unwrap()
                .get(b"Rotate")
                .and_then(lopdf::Object::as_i64)
                .ok(),
            Some(90)
        );
        assert!(doc.get_dictionary(ids[0]).unwrap().get(b"Rotate").is_err());
        assert_page_tree_invariants(&doc);

        // Negative values normalize and overwrite an existing /Rotate.
        let mut op = params("pdf_rotate_page", &path);
        op.page_index = Some(1);
        op.rotation = Some(-90);
        assert!(
            super::super::edit_pdf::edit_pdf_complex(
                &path,
                &op,
                "pdf_rotate_page",
                temp_dir.path()
            )
            .success
        );
        let doc = load(&path);
        let ids: Vec<_> = doc.get_pages().into_values().collect();
        assert_eq!(
            doc.get_dictionary(ids[1])
                .unwrap()
                .get(b"Rotate")
                .and_then(lopdf::Object::as_i64)
                .ok(),
            Some(270)
        );

        // Non-multiples of 90 and out-of-range pages fail without a write.
        let before = std::fs::read(&path).unwrap();
        let mut op = params("pdf_rotate_page", &path);
        op.page_index = Some(0);
        op.rotation = Some(45);
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_rotate_page",
            temp_dir.path(),
        );
        assert!(!result.success);
        assert!(result.error.unwrap().contains("not a multiple of 90"));
        let mut op = params("pdf_rotate_page", &path);
        op.page_index = Some(9);
        op.rotation = Some(90);
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_rotate_page",
            temp_dir.path(),
        );
        assert!(!result.success);
        assert!(result.error.unwrap().contains("page_index 9 out of range"));
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn test_pdf_insert_page_positions_and_geometry() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("insert.pdf");
        write_test_pdf(&path, &["A", "B"]);

        // Middle insertion: A, blank, B.
        let mut op = params("pdf_insert_page", &path);
        op.page_index = Some(1);
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_insert_page",
            temp_dir.path(),
        );
        assert!(result.success, "{:?}", result.error);
        assert!(result.preview.unwrap_or_default()[0].contains("position 1 (3 pages)"));

        let doc = load(&path);
        assert_eq!(doc.get_pages().len(), 3);
        assert_eq!(all_texts(&doc), vec!["A", "", "B"]);
        let ids: Vec<_> = doc.get_pages().into_values().collect();
        let blank = doc.get_dictionary(ids[1]).unwrap();
        let neighbour = doc.get_dictionary(ids[0]).unwrap();
        assert_eq!(
            blank.get(b"MediaBox").unwrap(),
            neighbour.get(b"MediaBox").unwrap()
        );
        assert!(!blank.has(b"Contents"), "blank page must have no /Contents");
        assert!(!blank.has(b"Annots"), "blank page must have no /Annots");
        assert_page_tree_invariants(&doc);

        // Append: page_index == page_count.
        let mut op = params("pdf_insert_page", &path);
        op.page_index = Some(3);
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_insert_page",
            temp_dir.path(),
        );
        assert!(result.success, "{:?}", result.error);
        let doc = load(&path);
        assert_eq!(doc.get_pages().len(), 4);
        assert_eq!(all_texts(&doc), vec!["A", "", "B", ""]);
        assert_page_tree_invariants(&doc);

        // Prepend: page_index == 0.
        let mut op = params("pdf_insert_page", &path);
        op.page_index = Some(0);
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_insert_page",
            temp_dir.path(),
        );
        assert!(result.success, "{:?}", result.error);
        let doc = load(&path);
        assert_eq!(all_texts(&doc), vec!["", "A", "", "B", ""]);
        assert_page_tree_invariants(&doc);

        // Out-of-range position fails without touching the file.
        let before = std::fs::read(&path).unwrap();
        let mut op = params("pdf_insert_page", &path);
        op.page_index = Some(6);
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_insert_page",
            temp_dir.path(),
        );
        assert!(!result.success);
        assert!(result
            .error
            .unwrap()
            .contains("page_index 6 out of range (0-5)"));
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn test_pdf_insert_page_empty_document_is_rejected() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("empty.pdf");
        // A document without any page: catalog -> empty pages tree.
        let mut doc = lopdf::Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let mut pages = lopdf::Dictionary::new();
        pages.set("Type", "Pages");
        pages.set("Kids", Vec::<lopdf::Object>::new());
        pages.set("Count", 0i64);
        doc.objects
            .insert(pages_id, lopdf::Object::Dictionary(pages));
        let mut catalog = lopdf::Dictionary::new();
        catalog.set("Type", "Catalog");
        catalog.set("Pages", pages_id);
        let catalog_id = doc.add_object(lopdf::Object::Dictionary(catalog));
        doc.trailer.set("Root", catalog_id);
        doc.save(&path).unwrap();
        let before = std::fs::read(&path).unwrap();

        let mut op = params("pdf_insert_page", &path);
        op.page_index = Some(0);
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_insert_page",
            temp_dir.path(),
        );
        assert!(!result.success);
        assert!(
            result.error.unwrap().contains("operation=\"create\""),
            "the empty-document error should point at create"
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn test_pdf_move_page_orders_and_errors() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("move.pdf");
        write_test_pdf(&path, &["A", "B", "C"]);

        // Front to back.
        let mut op = params("pdf_move_page", &path);
        op.page_index = Some(0);
        op.to_index = Some(2);
        let result =
            super::super::edit_pdf::edit_pdf_complex(&path, &op, "pdf_move_page", temp_dir.path());
        assert!(result.success, "{:?}", result.error);
        assert!(result.preview.unwrap_or_default()[0].contains("Moved page 0 to position 2."));
        let doc = load(&path);
        assert_eq!(all_texts(&doc), vec!["B", "C", "A"]);
        assert_page_tree_invariants(&doc);

        // Back to front.
        let mut op = params("pdf_move_page", &path);
        op.page_index = Some(2);
        op.to_index = Some(0);
        let result =
            super::super::edit_pdf::edit_pdf_complex(&path, &op, "pdf_move_page", temp_dir.path());
        assert!(result.success, "{:?}", result.error);
        let doc = load(&path);
        assert_eq!(all_texts(&doc), vec!["A", "B", "C"]);
        assert_page_tree_invariants(&doc);

        // Middle to the end and back.
        let mut op = params("pdf_move_page", &path);
        op.page_index = Some(1);
        op.to_index = Some(2);
        assert!(
            super::super::edit_pdf::edit_pdf_complex(&path, &op, "pdf_move_page", temp_dir.path())
                .success
        );
        let doc = load(&path);
        assert_eq!(all_texts(&doc), vec!["A", "C", "B"]);

        // Same position: success without a rewrite (bytes unchanged).
        let before = std::fs::read(&path).unwrap();
        let mut op = params("pdf_move_page", &path);
        op.page_index = Some(1);
        op.to_index = Some(1);
        let result =
            super::super::edit_pdf::edit_pdf_complex(&path, &op, "pdf_move_page", temp_dir.path());
        assert!(result.success, "{:?}", result.error);
        assert!(
            result.preview.unwrap_or_default()[0].contains("nothing to move"),
            "the no-op must be explained"
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);

        // Out-of-range indices fail without touching the file.
        let mut op = params("pdf_move_page", &path);
        op.page_index = Some(3);
        op.to_index = Some(0);
        let result =
            super::super::edit_pdf::edit_pdf_complex(&path, &op, "pdf_move_page", temp_dir.path());
        assert!(!result.success);
        assert!(result.error.unwrap().contains("page_index 3 out of range"));
        let mut op = params("pdf_move_page", &path);
        op.page_index = Some(0);
        op.to_index = Some(3);
        let result =
            super::super::edit_pdf::edit_pdf_complex(&path, &op, "pdf_move_page", temp_dir.path());
        assert!(!result.success);
        assert!(result.error.unwrap().contains("to_index 3 out of range"));
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    /// A nested page tree: moving a page across two `/Pages` nodes must
    /// repoint `/Parent` and keep every `/Count` on both chains.
    #[test]
    fn test_pdf_move_page_across_nested_trees() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("nested.pdf");
        let mut doc = lopdf::Document::with_version("1.5");
        let root_id = doc.new_object_id();

        let mut leaf_a = lopdf::Dictionary::new();
        leaf_a.set("Type", "Pages");
        leaf_a.set("Parent", root_id);
        let mut leaf_b = leaf_a.clone();
        leaf_b.set("Parent", root_id);
        let leaf_a_id = doc.add_object(lopdf::Object::Dictionary(leaf_a));
        let leaf_b_id = doc.add_object(lopdf::Object::Dictionary(leaf_b));

        let page_ids = (0..3)
            .map(|index| {
                let mut page = lopdf::Dictionary::new();
                page.set("Type", "Page");
                page.set(
                    "MediaBox",
                    lopdf::Object::Array(vec![
                        lopdf::Object::Integer(0),
                        lopdf::Object::Integer(0),
                        lopdf::Object::Integer(595),
                        lopdf::Object::Integer(842),
                    ]),
                );
                let parent = if index < 2 { leaf_a_id } else { leaf_b_id };
                page.set("Parent", parent);
                doc.add_object(lopdf::Object::Dictionary(page))
            })
            .collect::<Vec<_>>();

        doc.get_dictionary_mut(leaf_a_id).unwrap().set(
            "Kids",
            vec![
                lopdf::Object::Reference(page_ids[0]),
                lopdf::Object::Reference(page_ids[1]),
            ],
        );
        doc.get_dictionary_mut(leaf_a_id)
            .unwrap()
            .set("Count", 2i64);
        doc.get_dictionary_mut(leaf_b_id)
            .unwrap()
            .set("Kids", vec![lopdf::Object::Reference(page_ids[2])]);
        doc.get_dictionary_mut(leaf_b_id)
            .unwrap()
            .set("Count", 1i64);
        let mut root = lopdf::Dictionary::new();
        root.set("Type", "Pages");
        root.set(
            "Kids",
            vec![
                lopdf::Object::Reference(leaf_a_id),
                lopdf::Object::Reference(leaf_b_id),
            ],
        );
        root.set("Count", 3i64);
        doc.objects.insert(root_id, lopdf::Object::Dictionary(root));
        let mut catalog = lopdf::Dictionary::new();
        catalog.set("Type", "Catalog");
        catalog.set("Pages", root_id);
        let catalog_id = doc.add_object(lopdf::Object::Dictionary(catalog));
        doc.trailer.set("Root", catalog_id);
        doc.save(&path).unwrap();

        // Move the last page (inside leaf B) to the front.
        let mut op = params("pdf_move_page", &path);
        op.page_index = Some(2);
        op.to_index = Some(0);
        let result =
            super::super::edit_pdf::edit_pdf_complex(&path, &op, "pdf_move_page", temp_dir.path());
        assert!(result.success, "{:?}", result.error);

        let doc = load(&path);
        assert_eq!(doc.get_pages().len(), 3);
        let leaf_counts: Vec<i64> = [leaf_a_id, leaf_b_id]
            .iter()
            .map(|id| {
                doc.get_dictionary(*id)
                    .unwrap()
                    .get(b"Count")
                    .and_then(lopdf::Object::as_i64)
                    .unwrap()
            })
            .collect();
        assert_eq!(leaf_counts, vec![3, 0]);
        assert_page_tree_invariants(&doc);
    }

    #[test]
    fn test_pdf_delete_pages_multi_and_errors() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("delete.pdf");
        write_test_pdf(&path, &["A", "B", "C", "D"]);

        let mut op = params("pdf_delete_page", &path);
        op.page_indices = Some(vec![0, 2]);
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_delete_page",
            temp_dir.path(),
        );
        assert!(result.success, "{:?}", result.error);
        assert!(result.preview.unwrap_or_default()[0]
            .contains("Deleted 2 page(s) from PDF (4 pages before)."));
        let doc = load(&path);
        assert_eq!(all_texts(&doc), vec!["B", "D"]);
        assert_page_tree_invariants(&doc);

        // Duplicates, out-of-range indices and page_index+page_indices are
        // rejected without touching the file.
        let before = std::fs::read(&path).unwrap();
        let mut op = params("pdf_delete_page", &path);
        op.page_indices = Some(vec![0, 0]);
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_delete_page",
            temp_dir.path(),
        );
        assert!(!result.success);
        assert!(result.error.unwrap().contains("duplicate index 0"));
        let mut op = params("pdf_delete_page", &path);
        op.page_indices = Some(vec![5]);
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_delete_page",
            temp_dir.path(),
        );
        assert!(!result.success);
        assert!(result.error.unwrap().contains("out-of-range index 5 (0-1)"));
        let mut op = params("pdf_delete_page", &path);
        op.page_indices = Some(vec![0]);
        op.page_index = Some(0);
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_delete_page",
            temp_dir.path(),
        );
        assert!(!result.success);
        assert!(result.error.unwrap().contains("mutually exclusive"));
        assert_eq!(std::fs::read(&path).unwrap(), before);

        // P2-3 (fix round): deleting every page is refused — a PDF keeps at
        // least one page and the file is left untouched.
        let before = std::fs::read(&path).unwrap();
        let mut op = params("pdf_delete_page", &path);
        op.page_indices = Some(vec![0, 1]);
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_delete_page",
            temp_dir.path(),
        );
        assert!(!result.success);
        assert!(
            result
                .error
                .unwrap_or_default()
                .contains("Refusing to delete every page"),
            "the zero-page outcome must be rejected loudly"
        );
        let doc = load(&path);
        assert_eq!(doc.get_pages().len(), 2);
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn test_pdf_extract_pages_single_file_subset_and_order() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("source.pdf");
        let out = temp_dir.path().join("extract.pdf");
        write_test_pdf(&path, &["A", "B", "C"]);

        // A reordered subset: C then A.
        let mut op = params("pdf_extract_pages", &path);
        op.page_indices = Some(vec![2, 0]);
        op.output_path = Some(out.to_string_lossy().to_string());
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_extract_pages",
            temp_dir.path(),
        );
        assert!(result.success, "{:?}", result.error);
        assert!(
            result.preview.unwrap_or_default()[0].contains("Extracted 2 page(s) to"),
            "preview must report the extraction"
        );
        let doc = load(&out);
        assert_eq!(doc.get_pages().len(), 2);
        assert_eq!(all_texts(&doc), vec!["C", "A"]);
        assert_page_tree_invariants(&doc);
        // The source is untouched.
        assert_eq!(all_texts(&load(&path)), vec!["A", "B", "C"]);

        // No page_indices means every page, in order.
        let all_out = temp_dir.path().join("all.pdf");
        let mut op = params("pdf_extract_pages", &path);
        op.output_path = Some(all_out.to_string_lossy().to_string());
        assert!(
            super::super::edit_pdf::edit_pdf_complex(
                &path,
                &op,
                "pdf_extract_pages",
                temp_dir.path()
            )
            .success
        );
        assert_eq!(all_texts(&load(&all_out)), vec!["A", "B", "C"]);

        // Error cases: duplicate / out-of-range indices, both or neither
        // output modes.
        let mut op = params("pdf_extract_pages", &path);
        op.page_indices = Some(vec![1, 1]);
        op.output_path = Some(
            temp_dir
                .path()
                .join("dup.pdf")
                .to_string_lossy()
                .to_string(),
        );
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_extract_pages",
            temp_dir.path(),
        );
        assert!(!result.success);
        assert!(result.error.unwrap().contains("duplicate index 1"));

        let mut op = params("pdf_extract_pages", &path);
        op.output_path = Some(temp_dir.path().join("x.pdf").to_string_lossy().to_string());
        op.output_dir = Some(temp_dir.path().join("xdir").to_string_lossy().to_string());
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_extract_pages",
            temp_dir.path(),
        );
        assert!(!result.success);
        assert!(result.error.unwrap().contains("mutually exclusive"));

        let op = params("pdf_extract_pages", &path);
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_extract_pages",
            temp_dir.path(),
        );
        assert!(!result.success);
        assert!(result.error.unwrap().contains("exactly one of output_path"));
    }

    /// P2-3 (r6-pdf-a review): the extraction closure must carry image XObjects
    /// and `/Annots` (plan §6.1 extraction row + R4 mitigation).
    #[test]
    fn test_pdf_extract_pages_copies_image_and_annotation() {
        use lopdf::{Dictionary, Object, Stream};

        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("rich.pdf");
        let out = temp_dir.path().join("rich-extract.pdf");

        // Page 1 carries an inline image XObject + an annotation; page 2 is plain.
        let mut doc = lopdf::Document::with_version("1.5");
        let pages_id = doc.new_object_id();

        let mut image_dict = Dictionary::new();
        image_dict.set("Type", "XObject");
        image_dict.set("Subtype", "Image");
        image_dict.set("Width", 2i64);
        image_dict.set("Height", 2i64);
        image_dict.set("ColorSpace", "DeviceGray");
        image_dict.set("BitsPerComponent", 8i64);
        let image_id = doc.add_object(Object::Stream(Stream::new(
            image_dict,
            vec![0u8, 85, 170, 255],
        )));

        let mut fonts = Dictionary::new();
        let mut helvetica = Dictionary::new();
        helvetica.set("Type", "Font");
        helvetica.set("Subtype", "Type1");
        helvetica.set("BaseFont", "Helvetica");
        helvetica.set("Encoding", "WinAnsiEncoding");
        fonts.set("F1", doc.add_object(Object::Dictionary(helvetica)));
        let mut resources = Dictionary::new();
        resources.set("Font", Object::Dictionary(fonts));
        let mut xobjects = Dictionary::new();
        xobjects.set("Im1", image_id);
        resources.set("XObject", Object::Dictionary(xobjects));

        let mut page_ids = Vec::new();
        for (index, text) in ["chart", "plain"].iter().enumerate() {
            let content_id = doc.add_object(Object::Stream(Stream::new(
                Dictionary::new(),
                format!("BT /F1 12 Tf 72 700 Td ({}) Tj ET", text).into_bytes(),
            )));
            let mut page = Dictionary::new();
            page.set("Type", "Page");
            page.set("Parent", pages_id);
            page.set(
                "MediaBox",
                vec![
                    Object::Integer(0),
                    Object::Integer(0),
                    Object::Integer(595),
                    Object::Integer(842),
                ],
            );
            if index == 0 {
                page.set("Resources", Object::Dictionary(resources.clone()));
            }
            page.set("Contents", content_id);
            page_ids.push(doc.add_object(Object::Dictionary(page)));
        }

        // The annotation lives on page 1 and points back at it via `/P` — the
        // back-reference the extraction closure has to rewrite.
        let mut annot = Dictionary::new();
        annot.set("Type", "Annot");
        annot.set("Subtype", "Text");
        annot.set("P", page_ids[0]);
        annot.set(
            "Rect",
            vec![
                Object::Integer(10),
                Object::Integer(10),
                Object::Integer(30),
                Object::Integer(30),
            ],
        );
        annot.set(
            "Contents",
            Object::string_literal("note".as_bytes().to_vec()),
        );
        let annot_id = doc.add_object(Object::Dictionary(annot));
        doc.get_dictionary_mut(page_ids[0])
            .expect("page 1")
            .set("Annots", vec![Object::Reference(annot_id)]);

        let mut pages = Dictionary::new();
        pages.set("Type", "Pages");
        pages.set(
            "Kids",
            page_ids
                .iter()
                .map(|id| Object::Reference(*id))
                .collect::<Vec<_>>(),
        );
        pages.set("Count", page_ids.len() as i64);
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let mut catalog = Dictionary::new();
        catalog.set("Type", "Catalog");
        catalog.set("Pages", pages_id);
        let catalog_id = doc.add_object(Object::Dictionary(catalog));
        doc.trailer.set("Root", catalog_id);
        doc.save(&path).unwrap();

        let mut op = params("pdf_extract_pages", &path);
        op.page_indices = Some(vec![0]);
        op.output_path = Some(out.to_string_lossy().to_string());
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_extract_pages",
            temp_dir.path(),
        );
        assert!(result.success, "{:?}", result.error);

        let extracted = load(&out);
        assert_eq!(extracted.get_pages().len(), 1);
        assert_eq!(all_texts(&extracted), vec!["chart"]);
        assert_page_tree_invariants(&extracted);

        // The image XObject survived as a decodable stream.
        let image = extracted
            .objects
            .values()
            .find_map(|object| object.as_stream().ok())
            .filter(|stream| {
                stream
                    .dict
                    .get(b"Subtype")
                    .and_then(Object::as_name)
                    .is_ok_and(|name| name == b"Image")
            })
            .expect("image XObject must be copied");
        assert_eq!(image.content.len(), 4, "image payload must be copied");
        assert_eq!(
            image
                .dict
                .get(b"Subtype")
                .and_then(Object::as_name)
                .unwrap(),
            b"Image".as_slice()
        );
        // The annotation survived and points at the new page (`/P` back-ref).
        let annots = extracted
            .get_page_annotations(extracted.get_pages()[&1])
            .expect("page annotations");
        assert_eq!(annots.len(), 1, "annotation must be copied");
        assert_eq!(
            String::from_utf8_lossy(annots[0].get(b"Contents").and_then(Object::as_str).unwrap()),
            "note"
        );
        assert_eq!(
            annots[0].get(b"P").and_then(Object::as_reference).unwrap(),
            extracted.get_pages()[&1]
        );
    }

    #[test]
    fn test_pdf_extract_pages_split_mode_and_no_overwrite() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("split.pdf");
        let out_dir = temp_dir.path().join("out/sub");
        write_test_pdf(&path, &["A", "B", "C"]);

        let mut op = params("pdf_extract_pages", &path);
        op.page_indices = Some(vec![0, 2]);
        op.output_dir = Some(out_dir.to_string_lossy().to_string());
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_extract_pages",
            temp_dir.path(),
        );
        assert!(result.success, "{:?}", result.error);
        assert!(
            result.preview.unwrap_or_default()[0].contains("Split 2 page(s) into"),
            "preview must report the split"
        );

        let first = out_dir.join("split_page_1.pdf");
        let third = out_dir.join("split_page_3.pdf");
        assert!(
            first.exists() && third.exists(),
            "source page number + 1 naming"
        );
        assert!(!out_dir.join("split_page_2.pdf").exists());
        assert_eq!(all_texts(&load(&first)), vec!["A"]);
        assert_eq!(all_texts(&load(&third)), vec!["C"]);

        // An existing target file blocks the whole operation.
        let mut op = params("pdf_extract_pages", &path);
        op.page_indices = Some(vec![1]);
        op.output_dir = Some(out_dir.to_string_lossy().to_string());
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_extract_pages",
            temp_dir.path(),
        );
        assert!(result.success, "{:?}", result.error);
        assert!(out_dir.join("split_page_2.pdf").exists());

        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_extract_pages",
            temp_dir.path(),
        );
        assert!(!result.success);
        assert!(result.error.unwrap().contains("already exists"));
    }

    /// Encrypted inputs: the extraction works with the right password, the
    /// output is not encrypted and the preview says so; the password never
    /// appears in any result field.
    #[test]
    fn test_pdf_page_ops_encrypted_inputs_and_password_never_echoed() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let path = temp_dir.path().join("enc.pdf");
        write_encrypted_test_pdf(&path, &["A", "B"], "hunter2-secret", "owner-secret");

        // Without a password the write is rejected and the file is untouched.
        let before = std::fs::read(&path).unwrap();
        let mut op = params("pdf_rotate_page", &path);
        op.page_index = Some(0);
        op.rotation = Some(90);
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_rotate_page",
            temp_dir.path(),
        );
        assert!(!result.success);
        let error = result.error.clone().unwrap_or_default();
        assert!(error.contains("requires a password"), "{error}");
        assert!(!error.contains("hunter2-secret"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), before);

        // A wrong password must not echo the value either.
        let mut op = params("pdf_rotate_page", &path);
        op.page_index = Some(0);
        op.rotation = Some(90);
        op.password = Some("hunter2-secret-wrong".to_string());
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_rotate_page",
            temp_dir.path(),
        );
        assert!(!result.success);
        let error = result.error.unwrap_or_default();
        assert!(error.contains("Incorrect password"), "{error}");
        assert!(!error.contains("hunter2-secret"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), before);

        // The right password rotates, decrypts and reports both.
        let mut op = params("pdf_rotate_page", &path);
        op.page_index = Some(0);
        op.rotation = Some(90);
        op.password = Some("hunter2-secret".to_string());
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_rotate_page",
            temp_dir.path(),
        );
        assert!(result.success, "{:?}", result.error);
        let serialized = serde_json::to_string(&result).unwrap();
        assert!(!serialized.contains("hunter2-secret"), "{serialized}");
        let preview = result.preview.unwrap_or_default().join(" ");
        assert!(preview.contains("not encrypted"), "{preview}");

        let data = std::fs::read(&path).unwrap();
        let doc = lopdf::Document::load_mem(&data).unwrap();
        assert!(!doc.is_encrypted() && !doc.was_encrypted());
        assert_eq!(all_texts(&doc), vec!["A", "B"]);

        // Extraction from the encrypted source (needs the password) writes an
        // unencrypted output.
        let out = temp_dir.path().join("enc-extract.pdf");
        let mut op = params("pdf_extract_pages", &path);
        op.page_indices = Some(vec![1]);
        op.output_path = Some(out.to_string_lossy().to_string());
        op.password = Some("hunter2-secret".to_string());
        let result = super::super::edit_pdf::edit_pdf_complex(
            &path,
            &op,
            "pdf_extract_pages",
            temp_dir.path(),
        );
        assert!(result.success, "{:?}", result.error);
        let serialized = serde_json::to_string(&result).unwrap();
        assert!(!serialized.contains("hunter2-secret"), "{serialized}");
        let extracted = load(&out);
        assert!(!extracted.is_encrypted() && !extracted.was_encrypted());
        assert_eq!(all_texts(&extracted), vec!["B"]);
    }

    /// The five encryption states of plan §2.5 (non-standard `/Filter` and an
    /// unsupported `/V` are reported before any password prompt).
    #[test]
    fn test_pdf_encryption_prechecks() {
        let temp_dir = tempfile::TempDir::new().unwrap();

        let fake = temp_dir.path().join("pkcs.pdf");
        crate::mcp::tools::office::test_fixtures::write_fake_encrypt_pdf(&fake, "Adobe.PubSec", 4);
        let data = std::fs::read(&fake).unwrap();
        let error = crate::utils::office_extract::load_pdf(&data, Some("any"))
            .expect_err("non-standard handler must be rejected");
        assert_eq!(
            error.message(),
            "Unsupported encryption: the PDF uses a non-standard security handler (public-key/certificate security is not supported)."
        );

        let bad_version = temp_dir.path().join("v3.pdf");
        crate::mcp::tools::office::test_fixtures::write_fake_encrypt_pdf(
            &bad_version,
            "Standard",
            3,
        );
        let data = std::fs::read(&bad_version).unwrap();
        let error = crate::utils::office_extract::load_pdf(&data, None)
            .expect_err("unsupported /V must be rejected");
        assert_eq!(error.message(), "Unsupported encryption version (V=3).");
    }
}
