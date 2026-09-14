use crate::mcp::tools::edit::FileEditResult;
use crate::mcp::tools::office::{
    docx_content::TableOptions, pptx_content, pptx_package, target_name, BackgroundSpec,
    FormatTarget, OfficeParams, ParagraphFormatSpec, Placement, TextFormatSpec,
};
use crate::tool_err;
use crate::utils::file_utils::{ensure_path_within_working_dir, strip_unc_prefix};
use std::path::Path;

/// DrawingML EMU per inch.
const EMU_PER_INCH: f64 = 914_400.0;
/// Current fixed geometry of `insert_image` (EMU): off x, off y, ext cx, ext cy.
const IMAGE_DEFAULT_GEOMETRY: (u32, u32, u32, u32) = (1_000_000, 1_000_000, 5_000_000, 3_000_000);
/// Fixed `insert_table` origin (EMU); the default height is per-row.
const TABLE_DEFAULT_LEFT_TOP: (u32, u32) = (1_000_000, 1_000_000);
/// Fixed `insert_table` width and per-row height (EMU).
const TABLE_DEFAULT_WIDTH: u32 = 5_000_000;
const TABLE_DEFAULT_ROW_HEIGHT: u32 = 400_000;

/// Converts one optional `placement` side to EMU. Sides that are not given
/// keep the operation's current default, so a call without `placement`
/// reproduces the former geometry byte for byte.
fn placement_emu(
    value: Option<f64>,
    default: u32,
    field: &str,
    allow_zero: bool,
) -> Result<u32, String> {
    let Some(value) = value else {
        return Ok(default);
    };
    let lower = if allow_zero { 0.0 } else { f64::EPSILON };
    if !value.is_finite() || value < lower || value > 100.0 {
        return Err(format!(
            "invalid placement.{field} {value}: use a value between {} and 100 inches.",
            if allow_zero { "0" } else { "0 (exclusive)" }
        ));
    }
    Ok((value * EMU_PER_INCH).round() as u32)
}

/// Resolves a `placement` against the operation's default geometry (inches →
/// EMU).
fn resolve_placement(
    placement: Option<&Placement>,
    defaults: (u32, u32, u32, u32),
) -> Result<(u32, u32, u32, u32), String> {
    let (default_left, default_top, default_width, default_height) = defaults;
    Ok((
        placement_emu(placement.and_then(|p| p.left), default_left, "left", true)?,
        placement_emu(placement.and_then(|p| p.top), default_top, "top", true)?,
        placement_emu(
            placement.and_then(|p| p.width),
            default_width,
            "width",
            false,
        )?,
        placement_emu(
            placement.and_then(|p| p.height),
            default_height,
            "height",
            false,
        )?,
    ))
}

// ---- PPTX string replace ----

/// PPTX text replacement for `operation=replace_text` (fix2-office 批 6a).
///
/// The replacement runs on the slide XML parts through the same XML channel as
/// `office_replace`: only the slides that actually contain a match are
/// rewritten, and every other package part (media, charts, notes, layouts,
/// masters, rels, document properties) is carried over byte for byte. Before
/// this batch the call went through `Presentation::from_path` + `save()`, which
/// rebuilt the whole deck and dropped every part the slide model does not
/// represent (P0-D).
///
/// `slide_index = None` keeps the historical scope of all slides; an explicit
/// index (0-based, same numbering as the other PPTX operations) narrows the
/// replacement to that slide and fails loudly when out of range.
///
/// Returns the summary message, the total replacement count and one preview
/// line per scanned slide.
/// D10: `occurrence` is 1 = replace the first match (the default) and 0 =
/// replace every match; the walk stops once the request is satisfied.
pub(crate) fn edit_pptx_replace_text(
    path: &Path,
    old_str: &str,
    new_str: &str,
    slide_index: Option<usize>,
    occurrence: usize,
) -> Result<(String, usize, Vec<String>), String> {
    let mut package = open_pptx(path)?;
    let slide_count = count_slides(&package);

    let targets: Vec<usize> = match slide_index {
        Some(idx) => {
            if idx >= slide_count {
                return Err(format!(
                    "slide_index {} out of range (0-{})",
                    idx,
                    slide_count.saturating_sub(1)
                ));
            }
            vec![idx]
        }
        None => (0..slide_count).collect(),
    };

    let mut replaced_count: usize = 0;
    let mut preview = Vec::with_capacity(targets.len());
    let mut modified = false;
    let mut budget: ReplaceBudget = (occurrence != 0).then_some(occurrence);

    for slide_idx in targets {
        if budget == Some(0) {
            break;
        }
        let original_xml = get_slide_xml(&package, slide_idx)?;
        let mut root = ppt_rs::oxml::xmlchemy::XmlParser::parse_str(&original_xml)
            .map_err(|e| tool_err!("parse slide XML", e))?;

        let mut slide_replacements: usize = 0;
        replace_text_in_element(&mut root, old_str, new_str, &mut slide_replacements, &mut budget);
        if slide_replacements > 0 {
            let new_xml = serialize_slide_xml(&root, &original_xml);
            set_slide_xml(&mut package, slide_idx, new_xml);
            modified = true;
        }

        replaced_count += slide_replacements;
        preview.push(format!(
            "Slide {}: {} replacement(s).",
            slide_idx, slide_replacements
        ));
        if slide_replacements == 0 {
            if let Some(excerpt) = split_run_excerpt(&root, old_str) {
                preview.push(format!(
                    "Slide {}: no direct match — the search text is split across formatting runs ({}); matching is per run, so nothing was replaced in this slide.",
                    slide_idx, excerpt
                ));
            }
        }
    }

    if modified {
        save_pptx(&package, path)?;
    }

    Ok((
        format!(
            "Replaced {} occurrence(s) of '{}' -> '{}' in PPTX file.",
            replaced_count, old_str, new_str
        ),
        replaced_count,
        preview,
    ))
}

/// Excerpt of a search text that sits in a single paragraph but straddles a run
/// boundary — the one shape the per-run matcher cannot rewrite (P2-1).
///
/// Returns the tail of the run before the boundary plus the head of the run
/// after it (each at most 20 chars) for the caller-facing hint, or `None` when
/// no paragraph concatenates into a match across runs.
fn split_run_excerpt(root: &ppt_rs::oxml::xmlchemy::XmlElement, find: &str) -> Option<String> {
    if root.local_name == "p" {
        let mut runs = Vec::new();
        collect_run_texts(root, &mut runs);
        if let Some(excerpt) = split_run_excerpt_in_paragraph(&runs, find) {
            return Some(excerpt);
        }
    }
    for child in &root.children {
        if let Some(excerpt) = split_run_excerpt(child, find) {
            return Some(excerpt);
        }
    }
    None
}

/// Per-paragraph half of [`split_run_excerpt`]: looks for a run boundary that
/// falls strictly inside the match, so both fragments are non-empty.
fn split_run_excerpt_in_paragraph(runs: &[String], find: &str) -> Option<String> {
    let joined = runs.concat();
    let match_start = joined.find(find)?;
    let match_end = match_start + find.len();

    let mut offset = 0;
    for (index, run) in runs.iter().enumerate() {
        let next = offset + run.len();
        if offset < match_end && next > match_start && next < match_end {
            let tail: String = run.chars().rev().take(20).collect();
            let before: String = tail.chars().rev().collect();
            let after: String = runs.get(index + 1)?.chars().take(20).collect();
            return Some(format!("{} + {}", before, after));
        }
        offset = next;
    }
    None
}

/// Collects the text of every `a:t` descendant in document order.
fn collect_run_texts(elem: &ppt_rs::oxml::xmlchemy::XmlElement, out: &mut Vec<String>) {
    if elem.local_name == "t" {
        out.push(elem.text.clone());
        return;
    }
    for child in &elem.children {
        collect_run_texts(child, out);
    }
}

// ---- PPTX complex edit dispatch ----

pub(crate) fn edit_pptx_complex(
    path: &Path,
    op: &OfficeParams,
    mode: &str,
    working_dir: &Path,
) -> FileEditResult {
    let display_path = strip_unc_prefix(&path.to_string_lossy());

    match mode {
        "office_replace" => edit_pptx_replace(path, &display_path, op),
        "office_delete" => edit_pptx_delete(path, &display_path, op),
        "office_insert" => edit_pptx_insert(path, &display_path, op),
        "office_format" => edit_pptx_format(path, &display_path, op),
        "office_insert_table" => edit_pptx_insert_table(path, &display_path, op),
        "office_insert_image" => edit_pptx_insert_image(path, &display_path, op, working_dir),
        "delete_slide" => match op.slide_index {
            Some(idx) => edit_pptx_delete_slide(path, &display_path, idx),
            None => pptx_error(
                &display_path,
                "delete_slide",
                "slide_index is required for delete_slide",
            ),
        },
        "add_slide" => edit_pptx_add_slide(path, &display_path, op, working_dir),
        "move_slide" => edit_pptx_move_slide(path, &display_path, op),
        "set_notes" => edit_pptx_set_notes(path, &display_path, op),
        "set_chart_data" => edit_pptx_set_chart_data(path, &display_path, op),
        _ => pptx_error(
            &display_path,
            mode,
            &format!("Unknown PPTX edit mode: {}", mode),
        ),
    }
}

// ---- fix2-office 批 5: package-level slide structure ----

/// `operation="add_slide"`: one new page (built from `elements`/`layout`, or
/// copied from `source_slide_index`) with an optional `notes` text.
///
/// All real work happens in [`pptx_package`], which edits the package
/// incrementally and keeps every other part byte-identical.
fn edit_pptx_add_slide(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
    working_dir: &Path,
) -> FileEditResult {
    let request = pptx_package::AddSlideRequest {
        slide_index: op.slide_index,
        layout: op.layout.as_deref(),
        elements: op
            .elements
            .as_deref()
            .filter(|elements| !elements.is_empty()),
        title: op.title.as_deref(),
        content: op.content.as_deref(),
        source_slide_index: op.source_slide_index,
        notes: op.notes.as_deref(),
    };
    match pptx_package::add_slide(path, &request, working_dir) {
        Ok(outcome) => {
            let mut preview = vec![format!(
                "Added a slide at position {} as {}{}.",
                outcome.slide_index,
                outcome.slide_part,
                match op.source_slide_index {
                    Some(source) => format!(" (copied from page {})", source),
                    None => String::new(),
                }
            )];
            if let Some(notes_part) = outcome.notes_part.as_deref() {
                preview.push(format!("Wrote speaker notes to {}.", notes_part));
            }
            if outcome.transferred_parts > 0 {
                preview.push(format!(
                    "Transferred {} media/chart part(s) into the deck.",
                    outcome.transferred_parts
                ));
            }
            FileEditResult {
                file: display_path.to_string(),
                success: true,
                error: None,
                mode: Some("add_slide".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: Some(1),
                deleted_lines: None,
                preview: Some(preview),
                total_lines: None,
                created: Some(false),
            }
        }
        Err(e) => pptx_error(display_path, "add_slide", &e),
    }
}

/// `operation="move_slide"`: reorders one `p:sldId` element of `p:sldIdLst`.
fn edit_pptx_move_slide(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    let from = op.slide_index.unwrap_or(0);
    let Some(to) = op.to_index else {
        return pptx_error(
            display_path,
            "move_slide",
            "to_index is required for move_slide (the position the slide moves to, 0-based)",
        );
    };
    match pptx_package::move_slide(path, from, to) {
        Ok(outcome) if !outcome.moved => FileEditResult {
            file: display_path.to_string(),
            success: true,
            error: None,
            mode: Some("move_slide".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: Some(vec![format!(
                "Slide {} is already at position {} of {}; nothing was written.",
                from, to, outcome.slide_count
            )]),
            total_lines: None,
            created: Some(false),
        },
        Ok(outcome) => FileEditResult {
            file: display_path.to_string(),
            success: true,
            error: None,
            mode: Some("move_slide".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: Some(vec![format!(
                "Moved slide {} to position {} of {} (page order comes from p:sldIdLst; part names are unchanged).",
                from, to, outcome.slide_count
            )]),
            total_lines: None,
            created: Some(false),
        },
        Err(e) => pptx_error(display_path, "move_slide", &e),
    }
}

/// `operation="set_notes"`: writes, updates or clears the speaker notes of one
/// page (`notes` empty = clear).
fn edit_pptx_set_notes(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    let Some(slide_index) = op.slide_index else {
        return pptx_error(
            display_path,
            "set_notes",
            "slide_index is required for set_notes",
        );
    };
    let Some(notes) = op.notes.as_deref() else {
        return pptx_error(
            display_path,
            "set_notes",
            "'notes' is required for set_notes (an empty string clears the notes)",
        );
    };
    match pptx_package::set_notes(path, slide_index, notes) {
        Ok(outcome) => {
            let summary = if outcome.created {
                format!(
                    "Notes written for slide {} (notes_written=true, new part {}).",
                    slide_index,
                    outcome.notes_part.as_deref().unwrap_or("")
                )
            } else if outcome.updated {
                format!(
                    "Notes updated for slide {} (notes_written=true, part {}).",
                    slide_index,
                    outcome.notes_part.as_deref().unwrap_or("")
                )
            } else if outcome.cleared {
                format!(
                    "Notes cleared for slide {} (notes_written=false, removed {}).",
                    slide_index,
                    outcome.notes_part.as_deref().unwrap_or("")
                )
            } else {
                format!(
                    "Slide {} has no notes to clear (notes_written=false); nothing was written.",
                    slide_index
                )
            };
            let mut preview = vec![summary];
            if outcome.master_added {
                preview.push(
                    "The deck had no notes master; a notes master and its relationship were added."
                        .to_string(),
                );
            }
            preview.push(format!(
                "slide_index={} notes_written={}",
                slide_index,
                !outcome.cleared && (outcome.created || outcome.updated)
            ));
            FileEditResult {
                file: display_path.to_string(),
                success: true,
                error: None,
                mode: Some("set_notes".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: Some(preview),
                total_lines: None,
                created: Some(false),
            }
        }
        Err(e) => pptx_error(display_path, "set_notes", &e),
    }
}

/// `operation="set_chart_data"` (r6-office-56, F-O7): replaces the data of the
/// chart addressed by `slide_index` + `shape_index` (the shape enumeration
/// `read_mode=outline` reports).
///
/// The chart part and its embedded workbook are the only parts rewritten; the
/// structural checks (family, series count, data point count) run before
/// anything is saved, so a rejected call leaves the file untouched.
fn edit_pptx_set_chart_data(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    let Some(spec) = op.chart_data.as_ref() else {
        return pptx_error(
            display_path,
            "set_chart_data",
            "chart_data{categories, series} is required for set_chart_data",
        );
    };
    let Some(slide_index) = op.slide_index else {
        return pptx_error(
            display_path,
            "set_chart_data",
            "slide_index is required for set_chart_data",
        );
    };
    let Some(shape_index) = op.shape_index else {
        return pptx_error(
            display_path,
            "set_chart_data",
            "shape_index is required for set_chart_data (the chart's shape index, the same order read_mode=outline reports)",
        );
    };

    let mut package = match open_pptx(path) {
        Ok(package) => package,
        Err(e) => return pptx_error(display_path, "set_chart_data", &e),
    };
    let slide_count = count_slides(&package);
    if slide_index >= slide_count {
        return pptx_error(
            display_path,
            "set_chart_data",
            &format!(
                "slide_index {} out of range (0-{})",
                slide_index,
                slide_count.saturating_sub(1)
            ),
        );
    }

    let update = (|| -> Result<pptx_content::ChartDataUpdate, String> {
        let slide_part = slide_part_path(&package, slide_index);
        let xml = get_slide_xml(&package, slide_index)?;
        let root = ppt_rs::oxml::xmlchemy::XmlParser::parse_str(&xml)
            .map_err(|e| tool_err!("parse slide XML", e))?;
        let chart_part = chart_part_of_shape(&package, &slide_part, &root, shape_index)?;
        pptx_content::update_chart_data(&mut package, &chart_part, spec)
    })();
    let update = match update {
        Ok(update) => update,
        Err(e) => return pptx_error(display_path, "set_chart_data", &e),
    };

    if let Err(e) = save_pptx(&package, path) {
        return pptx_error(display_path, "set_chart_data", &e);
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some("set_chart_data".to_string()),
        replacements: Some(0),
        lines: None,
        inserted_lines: None,
        deleted_lines: None,
        preview: Some(vec![format!(
            "Updated {} series x {} point(s) of the chart at slide {} shape {} ({} + {}).",
            update.series,
            update.points,
            slide_index,
            shape_index,
            update.chart_part,
            update.workbook_part
        )]),
        total_lines: None,
        created: Some(false),
    }
}

/// Chart part addressed by `shape_index` on one slide: the shape holds a
/// `c:chart` whose `r:id` resolves through the slide's relationship table.
fn chart_part_of_shape(
    package: &ppt_rs::opc::Package,
    slide_part: &str,
    root: &ppt_rs::oxml::xmlchemy::XmlElement,
    shape_index: usize,
) -> Result<String, String> {
    let nodes = pptx_content::shape_nodes(root)?;
    let count = nodes.len();
    let node = nodes.get(shape_index).ok_or_else(|| {
        format!("the slide has {count} shape(s); there is no shape at shape_index {shape_index}")
    })?;
    let rel_id = node
        .find_descendant("chart")
        .and_then(|chart| chart.attr("r:id"))
        .ok_or_else(|| {
            format!(
                "shape[{shape_index}] is a '{}' node, not a chart: it holds no c:chart reference (chart frames are the graphicFrame shapes read_mode=outline lists).",
                node.local_name
            )
        })?;
    let rels_part = pptx_package::rels_path_for_part(slide_part);
    let rels = package.get_part_string(&rels_part).ok_or_else(|| {
        format!("the slide part '{slide_part}' has no relationship table ('{rels_part}')")
    })?;
    for relationship in pptx_package::relationships(&rels) {
        if relationship.id != rel_id {
            continue;
        }
        if !relationship.rel_type.ends_with("/chart") {
            return Err(format!(
                "shape[{shape_index}] references '{rel_id}' ({}) which is not a chart relationship",
                relationship.target
            ));
        }
        let Some(target) = pptx_package::resolve_target(slide_part, &relationship.target) else {
            return Err(format!(
                "shape[{shape_index}] references the chart target '{}' which cannot be resolved",
                relationship.target
            ));
        };
        if !package.has_part(&target) {
            return Err(format!(
                "the chart part '{target}' referenced by shape[{shape_index}] is missing from the package"
            ));
        }
        return Ok(target);
    }
    Err(format!(
        "shape[{shape_index}] references the relationship '{rel_id}' which is missing from '{rels_part}'"
    ))
}

fn pptx_error(display_path: &str, mode: &str, err: &str) -> FileEditResult {
    FileEditResult {
        file: display_path.to_string(),
        success: false,
        error: Some(err.to_string()),
        mode: Some(mode.to_string()),
        replacements: None,
        lines: None,
        inserted_lines: None,
        deleted_lines: None,
        preview: None,
        total_lines: None,
        created: None,
    }
}

// ---- XML helpers ----

fn xml_element_to_string(elem: &ppt_rs::oxml::xmlchemy::XmlElement, original_xml: &str) -> String {
    let mut result = String::new();
    // `serialize_slide_xml` keeps the original root start tag verbatim, so its
    // namespace declarations are already in scope for the serialized body.
    let mut declared = root_namespace_declarations(original_xml);
    write_xml_element(elem, &mut result, &mut declared);
    result
}

/// The `xmlns:prefix="uri"` declarations on the original root start tag.
fn root_namespace_declarations(xml: &str) -> Vec<(String, String)> {
    let body = if xml.starts_with("<?xml") {
        match xml.find("?>") {
            Some(end) => &xml[end + 2..],
            None => xml,
        }
    } else {
        xml
    };
    let body = body.trim_start();
    let root_tag = match body.find('>') {
        Some(tag_end) => &body[..=tag_end],
        None => return Vec::new(),
    };
    let mut declarations = Vec::new();
    for piece in root_tag.split("xmlns:").skip(1) {
        let Some((prefix, value)) = piece.split_once('=') else {
            continue;
        };
        let value = value.trim_start();
        let Some(quote) = value.chars().next().filter(|c| *c == '"' || *c == '\'') else {
            continue;
        };
        let Some(end) = value[1..].find(quote) else {
            continue;
        };
        declarations.push((prefix.trim().to_string(), value[1..1 + end].to_string()));
    }
    declarations
}

fn write_xml_element(
    elem: &ppt_rs::oxml::xmlchemy::XmlElement,
    out: &mut String,
    declared: &mut Vec<(String, String)>,
) {
    out.push('<');
    out.push_str(&elem.tag);
    // Earlier `xml-rs` resolves namespace declarations into `namespace` instead
    // of reporting them as attributes, so an inline declaration (e.g. the
    // `xmlns:a16` on ppt-rs table rows or `xmlns:c` on a chart reference) has
    // to be written back or the serialized XML no longer parses.
    let mut declared_here = false;
    if let Some((prefix, _)) = elem.tag.split_once(':') {
        if let Some(namespace) = elem.namespace.as_deref() {
            let known = declared
                .iter()
                .any(|(known_prefix, uri)| known_prefix == prefix && uri == namespace);
            if !known {
                out.push_str(" xmlns:");
                out.push_str(prefix);
                out.push_str("=\"");
                out.push_str(&ppt_rs::core::escape_xml(namespace));
                out.push('"');
                declared.push((prefix.to_string(), namespace.to_string()));
                declared_here = true;
            }
        }
    }
    for (key, value) in &elem.attributes {
        // Namespace declarations are handled above; writing them twice would be
        // a well-formedness error.
        if key == "xmlns" || key.starts_with("xmlns:") {
            continue;
        }
        out.push(' ');
        out.push_str(key);
        out.push_str("=\"");
        out.push_str(&ppt_rs::core::escape_xml(value));
        out.push('"');
    }
    if elem.children.is_empty() && elem.text.is_empty() {
        out.push_str("/>");
    } else {
        out.push('>');
        if !elem.text.is_empty() {
            out.push_str(&ppt_rs::core::escape_xml(&elem.text));
        }
        for child in &elem.children {
            write_xml_element(child, out, declared);
        }
        out.push_str("</");
        out.push_str(&elem.tag);
        out.push('>');
    }
    if declared_here {
        declared.pop();
    }
}

/// Serializes a parsed slide tree back to a slide XML string, reusing the
/// original root start tag (namespace declarations and attribute order) and the
/// original XML declaration. Shared with the `elements` post-processing pass
/// (`office/pptx_content.rs`).
pub(crate) fn serialize_slide_xml(
    root: &ppt_rs::oxml::xmlchemy::XmlElement,
    original_xml: &str,
) -> String {
    let serialized = xml_element_to_string(root, original_xml);
    let mut decl = "";
    let mut after_decl = original_xml;
    if original_xml.starts_with("<?xml") {
        if let Some(end) = original_xml.find("?>") {
            decl = &original_xml[..end + 2];
            after_decl = &original_xml[end + 2..];
        }
    }
    let body = after_decl.trim_start();
    if let Some(tag_end) = body.find('>') {
        let original_root_start = &body[..=tag_end];
        if let Some(serialized_tag_end) = serialized.find('>') {
            let new_xml = format!(
                "{}{}",
                original_root_start,
                &serialized[serialized_tag_end + 1..]
            );
            if decl.is_empty() {
                return new_xml;
            } else {
                return format!("{}\n{}", decl, new_xml);
            }
        }
    }
    if decl.is_empty() {
        serialized
    } else {
        format!("{}\n{}", decl, serialized)
    }
}

// ---- Package helpers ----

pub(crate) fn open_pptx(path: &Path) -> Result<ppt_rs::opc::Package, String> {
    ppt_rs::opc::Package::open(path).map_err(|e| tool_err!("open PPTX", e))
}

pub(crate) fn save_pptx(package: &ppt_rs::opc::Package, path: &Path) -> Result<(), String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let temp =
        tempfile::NamedTempFile::new_in(parent).map_err(|e| tool_err!("create temp file", e))?;
    let temp_path = temp.into_temp_path();
    package
        .save(&temp_path)
        .map_err(|e| tool_err!("save PPTX", e))?;
    std::fs::rename(&temp_path, path).map_err(|e| super::save_failure(path, &e))
}

/// Page count of the deck: the `p:sldIdLst` length when the page list resolves
/// (the authoritative order), else the number of slide parts.
pub(crate) fn count_slides(package: &ppt_rs::opc::Package) -> usize {
    if let Some(paths) = pptx_package::slide_part_paths(package) {
        return paths.len();
    }
    package
        .part_paths()
        .iter()
        .filter(|p| {
            p.starts_with("ppt/slides/slide") && p.ends_with(".xml") && !p.contains("_rels")
        })
        .count()
}

/// Part name of the page at `slide_index`.
///
/// Page order comes from `p:sldIdLst` + `ppt/_rels/presentation.xml.rels`; the
/// historical `slide{index+1}.xml` naming is only a fallback for decks whose
/// page list cannot be resolved. (The two coincide until `add_slide` inserts a
/// slide in the middle of a deck — parts are never renumbered, so from then on
/// the `sldIdLst` order is what counts.)
fn slide_part_path(package: &ppt_rs::opc::Package, slide_index: usize) -> String {
    pptx_package::slide_part_paths(package)
        .and_then(|paths| paths.get(slide_index).cloned())
        .unwrap_or_else(|| format!("ppt/slides/slide{}.xml", slide_index + 1))
}

pub(crate) fn get_slide_xml(
    package: &ppt_rs::opc::Package,
    slide_index: usize,
) -> Result<String, String> {
    let path = slide_part_path(package, slide_index);
    package
        .get_part_string(&path)
        .ok_or_else(|| format!("Slide {} not found in PPTX", slide_index))
}

fn set_slide_xml(package: &mut ppt_rs::opc::Package, slide_index: usize, xml: String) {
    let path = slide_part_path(package, slide_index);
    package.add_part(path, xml.into_bytes());
}

// ---- office_replace ----

fn edit_pptx_replace(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    let find_text = match op.find_text.as_deref() {
        Some(t) if !t.is_empty() => t,
        _ => {
            return pptx_error(
                display_path,
                "office_replace",
                "find_text is required for office_replace mode",
            )
        }
    };
    let new_text = op.new_string.as_deref().unwrap_or("");
    let slide_idx = op.slide_index.unwrap_or(0);

    let (mut package, mut root, original_xml) =
        match open_slide_xml(path, display_path, "office_replace", slide_idx) {
            Ok(parts) => parts,
            Err(result) => return *result,
        };

    // F-P8: `shape_index` scopes the replacement to the addressed shape (the
    // find_text needle still applies inside it).
    let mut replaced_count = 0;
    let mut budget: ReplaceBudget = None;
    match op.shape_index {
        Some(shape_index) => {
            let shape = match pptx_content::shape_node_mut(&mut root, shape_index) {
                Ok(shape) => shape,
                Err(e) => return pptx_error(display_path, "office_replace", &e),
            };
            replace_text_in_element(shape, find_text, new_text, &mut replaced_count, &mut budget);
        }
        None => {
            replace_text_in_element(
                &mut root,
                find_text,
                new_text,
                &mut replaced_count,
                &mut budget,
            );
        }
    }

    if replaced_count == 0 {
        let detail = match op.shape_index {
            Some(shape_index) => format!("shape {shape_index} of slide {slide_idx}"),
            None => format!("slide {slide_idx}"),
        };
        return pptx_error(
            display_path,
            "office_replace",
            &format!("Could not find '{}' in {}", find_text, detail),
        );
    }

    if let Err(result) = commit_slide_xml(
        &mut package,
        slide_idx,
        &root,
        &original_xml,
        path,
        display_path,
        "office_replace",
    ) {
        return *result;
    }

    let scope = match op.shape_index {
        Some(shape_index) => format!("{} (shape {})", slide_idx, shape_index),
        None => slide_idx.to_string(),
    };
    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some("office_replace".to_string()),
        replacements: Some(replaced_count),
        lines: None,
        inserted_lines: None,
        deleted_lines: None,
        preview: Some(vec![format!(
            "Replaced {} occurrence(s) of '{}' -> '{}' in slide {}.",
            replaced_count, find_text, new_text, scope
        )]),
        total_lines: None,
        created: Some(false),
    }
}

/// Remaining replacements: `None` = unlimited (occurrence 0).
type ReplaceBudget = Option<usize>;

fn replace_text_in_element(
    elem: &mut ppt_rs::oxml::xmlchemy::XmlElement,
    find: &str,
    replace: &str,
    count: &mut usize,
    budget: &mut ReplaceBudget,
) {
    if *budget == Some(0) {
        return;
    }
    if elem.local_name == "t" && elem.text.contains(find) {
        let hits = elem.text.matches(find).count();
        let allowed = match budget {
            None => hits,
            Some(remaining) => hits.min(*remaining),
        };
        if allowed > 0 {
            if allowed == hits {
                elem.text = elem.text.replace(find, replace);
            } else {
                elem.text = elem.text.replacen(find, replace, allowed);
            }
            if let Some(remaining) = budget.as_mut() {
                *remaining -= allowed;
            }
            *count += allowed;
        }
    }
    for child in &mut elem.children {
        if *budget == Some(0) {
            break;
        }
        replace_text_in_element(child, find, replace, count, budget);
    }
}

// ---- office_delete ----

fn edit_pptx_delete(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    if let Some(shape_index) = op.shape_index {
        if op
            .find_text
            .as_deref()
            .is_some_and(|find_text| !find_text.trim().is_empty())
        {
            return pptx_error(
                display_path,
                "office_delete",
                "'find_text' and 'shape_index' are mutually exclusive for delete: shape_index addresses the shape directly.",
            );
        }
        return edit_pptx_delete_shape_by_index(path, display_path, op, shape_index);
    }
    if let Some(ref find_text) = op.find_text {
        if !find_text.is_empty() {
            return edit_pptx_delete_shape(path, display_path, op, find_text);
        }
    }
    // D21: `element_type` (and `table_index`) select a shape on the slide.
    // Both used to be ignored here, so `delete slide_index=3
    // element_type=table` removed the whole slide — far beyond the request.
    // Deleting a page is `delete_slide` (or `delete` with only slide_index).
    if op.element_type.is_some() || op.table_index.is_some() {
        return edit_pptx_delete_shape_by_type(path, display_path, op);
    }
    let slide_idx =
        match op.slide_index {
            Some(i) => i,
            None => return pptx_error(
                display_path,
                "office_delete",
                "Either find_text, shape_index, element_type, table_index or slide_index is required for office_delete mode",
            ),
        };
    edit_pptx_delete_slide(path, display_path, slide_idx)
}

/// `delete` with `element_type`/`table_index` (D21): removes the addressed
/// shape of the slide and never the slide itself.
fn edit_pptx_delete_shape_by_type(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
) -> FileEditResult {
    const MODE: &str = "office_delete";
    if op.table_index.is_some() && op.element_type.as_deref().is_some_and(|t| t != "table") {
        return pptx_error(
            display_path,
            MODE,
            "'table_index' addresses a table: pair it with element_type=\"table\" (or drop element_type).",
        );
    }
    let slide_idx = op.slide_index.unwrap_or(0);
    let (mut package, mut root, original_xml) =
        match open_slide_xml(path, display_path, MODE, slide_idx) {
            Ok(parts) => parts,
            Err(result) => return *result,
        };
    let element_type = op.element_type.as_deref().unwrap_or("table");
    let (target, label) = match element_type {
        "table" => {
            let table_index = op.table_index.unwrap_or(0);
            match pptx_content::table_shape_index(&root, table_index) {
                Ok(Some(index)) => (index, format!("table {table_index}")),
                Ok(None) => {
                    return pptx_error(
                        display_path,
                        MODE,
                        &format!(
                            "no table found on slide {}: the slide has {} shape(s) and none of them carries a table.",
                            slide_idx,
                            pptx_content::shape_node_count(&root).unwrap_or(0)
                        ),
                    )
                }
                Err(e) => return pptx_error(display_path, MODE, &e),
            }
        }
        "image" => match pptx_content::first_picture_shape_index(&root) {
            Ok(Some(index)) => (index, "picture".to_string()),
            Ok(None) => {
                return pptx_error(
                    display_path,
                    MODE,
                    &format!("no picture found on slide {}.", slide_idx),
                )
            }
            Err(e) => return pptx_error(display_path, MODE, &e),
        },
        "any" | "shape" => match pptx_content::first_sp_shape_index(&root) {
            Ok(Some(index)) => (index, "shape".to_string()),
            Ok(None) => {
                return pptx_error(
                    display_path,
                    MODE,
                    &format!("no shape node found on slide {}.", slide_idx),
                )
            }
            Err(e) => return pptx_error(display_path, MODE, &e),
        },
        other => {
            return pptx_error(
                display_path,
                MODE,
                &format!(
                    "element_type \"{}\" is not supported for PPTX delete: use table | image | shape | any (or shape_index for one exact node, or delete_slide/slide_index for a whole page).",
                    other
                ),
            )
        }
    };
    let name = match pptx_content::remove_shape_at(&mut root, target) {
        Ok(name) => name,
        Err(e) => return pptx_error(display_path, MODE, &e),
    };
    if let Err(result) = commit_slide_xml(
        &mut package,
        slide_idx,
        &root,
        &original_xml,
        path,
        display_path,
        MODE,
    ) {
        return *result;
    }
    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some(MODE.to_string()),
        replacements: Some(0),
        lines: None,
        inserted_lines: None,
        deleted_lines: Some(1),
        preview: Some(vec![format!(
            "Deleted {}{} from slide {} (the slide itself is unchanged).",
            label,
            if name.is_empty() {
                String::new()
            } else {
                format!(" (shape '{}')", name)
            },
            slide_idx
        )]),
        total_lines: None,
        created: Some(false),
    }
}

/// `delete` with `shape_index` (F-P8): removes the addressed shape node.
fn edit_pptx_delete_shape_by_index(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
    shape_index: usize,
) -> FileEditResult {
    let mode = "office_delete";
    let slide_idx = op.slide_index.unwrap_or(0);
    let (mut package, mut root, original_xml) =
        match open_slide_xml(path, display_path, mode, slide_idx) {
            Ok(parts) => parts,
            Err(result) => return *result,
        };
    if let Err(e) = pptx_content::remove_shape_node(&mut root, shape_index) {
        return pptx_error(display_path, mode, &e);
    }
    if let Err(result) = commit_slide_xml(
        &mut package,
        slide_idx,
        &root,
        &original_xml,
        path,
        display_path,
        mode,
    ) {
        return *result;
    }
    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some(mode.to_string()),
        replacements: Some(0),
        lines: None,
        inserted_lines: None,
        deleted_lines: Some(1),
        preview: Some(vec![format!(
            "Deleted the shape at shape_index {} from slide {}.",
            shape_index, slide_idx
        )]),
        total_lines: None,
        created: Some(false),
    }
}

fn edit_pptx_delete_shape(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
    find_text: &str,
) -> FileEditResult {
    let slide_idx = op.slide_index.unwrap_or(0);

    let mut package = match open_pptx(path) {
        Ok(p) => p,
        Err(e) => return pptx_error(display_path, "office_delete", &e),
    };
    let slide_count = count_slides(&package);
    if slide_idx >= slide_count {
        return pptx_error(
            display_path,
            "office_delete",
            &format!(
                "slide_index {} out of range (0-{})",
                slide_idx,
                slide_count.saturating_sub(1)
            ),
        );
    }

    let original_xml = match get_slide_xml(&package, slide_idx) {
        Ok(xml) => xml,
        Err(e) => return pptx_error(display_path, "office_delete", &e),
    };

    let mut root = match ppt_rs::oxml::xmlchemy::XmlParser::parse_str(&original_xml) {
        Ok(r) => r,
        Err(e) => {
            return pptx_error(
                display_path,
                "office_delete",
                &tool_err!("parse slide XML", e),
            )
        }
    };

    let removed = remove_shape_containing_text(&mut root, find_text);

    if !removed {
        return pptx_error(
            display_path,
            "office_delete",
            &format!(
                "Could not find shape containing '{}' in slide {}",
                find_text, slide_idx
            ),
        );
    }

    let new_xml = serialize_slide_xml(&root, &original_xml);
    set_slide_xml(&mut package, slide_idx, new_xml);

    if let Err(e) = save_pptx(&package, path) {
        return pptx_error(display_path, "office_delete", &e);
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some("office_delete".to_string()),
        replacements: Some(0),
        lines: None,
        inserted_lines: None,
        deleted_lines: Some(1),
        preview: Some(vec![format!(
            "Deleted shape containing '{}' from slide {}.",
            find_text, slide_idx
        )]),
        total_lines: None,
        created: Some(false),
    }
}

fn remove_shape_containing_text(
    elem: &mut ppt_rs::oxml::xmlchemy::XmlElement,
    find_text: &str,
) -> bool {
    if elem.local_name == "spTree" {
        let mut removed = false;
        let mut i = 0;
        while i < elem.children.len() {
            let child_text = elem.children[i].text_content();
            if child_text.contains(find_text) {
                elem.children.remove(i);
                removed = true;
                continue;
            }
            i += 1;
        }
        return removed;
    }
    for child in &mut elem.children {
        if remove_shape_containing_text(child, find_text) {
            return true;
        }
    }
    false
}

/// `delete_slide`: removes the addressed page through `p:sldIdLst` (batch 5
/// 寻址口径 + 修正轮 P0-1) — the part set, `p:sldIdLst`, the presentation
/// relationships and `[Content_Types].xml` are edited in place without
/// renumbering, the page's notes part is dropped when it becomes an orphan and
/// the result is validated before the write.
fn edit_pptx_delete_slide(path: &Path, display_path: &str, slide_idx: usize) -> FileEditResult {
    let mode = "office_delete";
    match pptx_package::delete_slide(path, slide_idx) {
        Ok(outcome) => FileEditResult {
            file: display_path.to_string(),
            success: true,
            error: None,
            mode: Some(mode.to_string()),
            replacements: Some(0),
            lines: None,
            inserted_lines: None,
            deleted_lines: Some(1),
            preview: Some(vec![match outcome.notes_part.as_deref() {
                Some(notes) => format!(
                    "Deleted slide {} ({}) and its notes part ({}) from PPTX.",
                    slide_idx, outcome.slide_part, notes
                ),
                None => format!(
                    "Deleted slide {} ({}) from PPTX.",
                    slide_idx, outcome.slide_part
                ),
            }]),
            total_lines: None,
            created: Some(false),
        },
        Err(e) => pptx_error(display_path, mode, &e),
    }
}

// ---- office_insert ----

fn edit_pptx_insert(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    let text = match op.markdown.as_deref().or(op.new_string.as_deref()) {
        Some(t) if !t.is_empty() => t,
        _ => {
            return pptx_error(
                display_path,
                "office_insert",
                "markdown or new_string is required for office_insert mode",
            )
        }
    };
    let location = op.location.as_deref().unwrap_or("after");
    if location == "placeholder" {
        return insert_pptx_placeholder(path, display_path, op, text);
    }
    let slide_idx = op.slide_index.unwrap_or(0);
    let find_text = op.find_text.as_deref().unwrap_or("");

    let mut package = match open_pptx(path) {
        Ok(p) => p,
        Err(e) => return pptx_error(display_path, "office_insert", &e),
    };
    let slide_count = count_slides(&package);
    if slide_idx >= slide_count {
        return pptx_error(
            display_path,
            "office_insert",
            &format!(
                "slide_index {} out of range (0-{})",
                slide_idx,
                slide_count.saturating_sub(1)
            ),
        );
    }

    let original_xml = match get_slide_xml(&package, slide_idx) {
        Ok(xml) => xml,
        Err(e) => return pptx_error(display_path, "office_insert", &e),
    };

    let mut root = match ppt_rs::oxml::xmlchemy::XmlParser::parse_str(&original_xml) {
        Ok(r) => r,
        Err(e) => {
            return pptx_error(
                display_path,
                "office_insert",
                &tool_err!("parse slide XML", e),
            )
        }
    };

    let shape_id = find_max_shape_id(&root);
    let new_shape = create_text_shape_element(text, shape_id);

    let inserted = if find_text.is_empty() {
        insert_shape_at_end(&mut root, new_shape)
    } else {
        insert_shape_relative_to_text(&mut root, find_text, location, new_shape)
    };

    if !inserted {
        return pptx_error(
            display_path,
            "office_insert",
            &format!(
                "Could not find position to insert text in slide {}",
                slide_idx
            ),
        );
    }

    let new_xml = serialize_slide_xml(&root, &original_xml);
    set_slide_xml(&mut package, slide_idx, new_xml);

    if let Err(e) = save_pptx(&package, path) {
        return pptx_error(display_path, "office_insert", &e);
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some("office_insert".to_string()),
        replacements: Some(0),
        lines: None,
        inserted_lines: Some(1),
        deleted_lines: None,
        preview: Some(vec![format!("Inserted text into slide {}.", slide_idx)]),
        total_lines: None,
        created: Some(false),
    }
}

/// `location="placeholder"` (r6-office-56, F-O14): writes `element_type`'s
/// `p:ph` placeholder body of the addressed page instead of adding a new text
/// box. Decks built by other tools carry the usual title/body placeholders;
/// this tool's own pages use plain text boxes.
fn insert_pptx_placeholder(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
    text: &str,
) -> FileEditResult {
    let Some(selector) =
        crate::mcp::tools::office::docx_content::non_empty(op.element_type.as_deref())
    else {
        return pptx_error(
            display_path,
            "office_insert",
            "element_type is required for location=\"placeholder\": pass a placeholder type (title | body | ctrTitle | subTitle | obj | …) or idx=<n>.",
        );
    };
    if let Some(find_text) =
        crate::mcp::tools::office::docx_content::non_empty(op.find_text.as_deref())
    {
        return pptx_error(
            display_path,
            "office_insert",
            &format!(
                "find_text ('{find_text}') is not used with location=\"placeholder\": the placeholder is addressed by element_type."
            ),
        );
    }
    if let Some(shape_index) = op.shape_index {
        return pptx_error(
            display_path,
            "office_insert",
            &format!(
                "shape_index ({shape_index}) is not used with location=\"placeholder\": the placeholder is addressed by element_type."
            ),
        );
    }
    let slide_idx = op.slide_index.unwrap_or(0);
    let mut package = match open_pptx(path) {
        Ok(package) => package,
        Err(e) => return pptx_error(display_path, "office_insert", &e),
    };
    let slide_count = count_slides(&package);
    if slide_idx >= slide_count {
        return pptx_error(
            display_path,
            "office_insert",
            &format!(
                "slide_index {} out of range (0-{})",
                slide_idx,
                slide_count.saturating_sub(1)
            ),
        );
    }
    let original_xml = match get_slide_xml(&package, slide_idx) {
        Ok(xml) => xml,
        Err(e) => return pptx_error(display_path, "office_insert", &e),
    };
    let mut root = match ppt_rs::oxml::xmlchemy::XmlParser::parse_str(&original_xml) {
        Ok(root) => root,
        Err(e) => {
            return pptx_error(
                display_path,
                "office_insert",
                &tool_err!("parse slide XML", e),
            )
        }
    };
    let filled = match fill_placeholder(&mut root, selector, text) {
        Ok(filled) => filled,
        Err(e) => return pptx_error(display_path, "office_insert", &e),
    };

    let new_xml = serialize_slide_xml(&root, &original_xml);
    set_slide_xml(&mut package, slide_idx, new_xml);
    if let Err(e) = save_pptx(&package, path) {
        return pptx_error(display_path, "office_insert", &e);
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some("office_insert".to_string()),
        replacements: Some(0),
        lines: None,
        inserted_lines: Some(text.lines().count().max(1)),
        deleted_lines: None,
        preview: Some(vec![format!(
            "Filled the {filled} placeholder on slide {}.",
            slide_idx
        )]),
        total_lines: None,
        created: Some(false),
    }
}

/// A `p:ph` selector: a placeholder type name (`title`, `body`, …) or an
/// explicit `idx=<n>` (a bare number is read as an index).
enum PlaceholderSelector {
    Type(String),
    Idx(usize),
}

/// Parses `element_type` of `location="placeholder"`: `idx=<n>`, `type=<name>`
/// or a bare `<name>`/`<n>`.
fn parse_placeholder_selector(value: &str) -> PlaceholderSelector {
    let key = value.trim().to_ascii_lowercase();
    if let Some(index) = key.strip_prefix("idx=") {
        if let Ok(index) = index.trim().parse::<usize>() {
            return PlaceholderSelector::Idx(index);
        }
    }
    if let Some(name) = key.strip_prefix("type=") {
        return PlaceholderSelector::Type(name.trim().to_string());
    }
    match key.parse::<usize>() {
        Ok(index) => PlaceholderSelector::Idx(index),
        Err(_) => PlaceholderSelector::Type(key),
    }
}

/// Writes `text` into the addressed `p:ph` placeholder of the slide (F-O14).
///
/// The placeholder is located by its `p:ph@type` (an absent type is `obj`, the
/// OOXML default) or its `p:ph@idx`, over the same shape enumeration
/// `read_mode=outline` reports. The body keeps the placeholder's own first
/// paragraph as a template, so its font survives; a missing placeholder fails
/// with the list of available types.
fn fill_placeholder(
    root: &mut ppt_rs::oxml::xmlchemy::XmlElement,
    selector: &str,
    text: &str,
) -> Result<String, String> {
    let selector = parse_placeholder_selector(selector);
    let nodes = pptx_content::shape_nodes(root)?;
    let mut available: Vec<String> = Vec::new();
    let mut target: Option<(usize, String)> = None;
    for (index, node) in nodes.iter().enumerate() {
        let Some(placeholder) = node.find_descendant("nvPr").and_then(|nv| nv.find("ph")) else {
            continue;
        };
        let kind = placeholder
            .attr("type")
            .map(str::to_string)
            .unwrap_or_else(|| "obj".to_string());
        let idx = placeholder
            .attr("idx")
            .and_then(|value| value.parse::<usize>().ok());
        available.push(format!(
            "type={kind} idx={}",
            idx.map(|value| value.to_string())
                .unwrap_or_else(|| "(none)".to_string())
        ));
        let matched = match &selector {
            PlaceholderSelector::Idx(wanted) => idx == Some(*wanted),
            PlaceholderSelector::Type(wanted) => kind.eq_ignore_ascii_case(wanted),
        };
        if matched && target.is_none() {
            target = Some((
                index,
                format!(
                    "type={kind} idx={}",
                    idx.map(|value| value.to_string())
                        .unwrap_or_else(|| "(none)".to_string())
                ),
            ));
        }
    }
    let Some((target, label)) = target else {
        let wanted = match &selector {
            PlaceholderSelector::Idx(index) => format!("idx={index}"),
            PlaceholderSelector::Type(kind) => format!("type={kind}"),
        };
        let available = if available.is_empty() {
            "the slide has no p:ph placeholder".to_string()
        } else {
            format!("available: {}", available.join(" | "))
        };
        return Err(format!(
            "no placeholder matches '{wanted}' on this slide; {available}."
        ));
    };

    let sp_tree = pptx_content::slide_sp_tree_mut(root)?;
    let position = sp_tree
        .children
        .iter()
        .enumerate()
        .filter(|(_, child)| pptx_content::is_shape_node(child))
        .nth(target)
        .map(|(position, _)| position)
        .ok_or_else(|| {
            "the addressed placeholder shape is no longer in the shape tree".to_string()
        })?;
    write_placeholder_text(&mut sp_tree.children[position], text)?;
    Ok(label)
}

/// Writes `text` into a shape's `p:txBody`, keeping the placeholder's first
/// paragraph as a template (one paragraph per line).
fn write_placeholder_text(
    shape: &mut ppt_rs::oxml::xmlchemy::XmlElement,
    text: &str,
) -> Result<(), String> {
    use ppt_rs::oxml::xmlchemy::XmlElement;

    if !shape
        .children
        .iter()
        .any(|child| child.local_name == "txBody")
    {
        let position = shape
            .children
            .iter()
            .position(|child| child.local_name == "spPr")
            .map(|position| position + 1)
            .unwrap_or(shape.children.len());
        let mut body = XmlElement::new("p:txBody");
        let mut body_pr = XmlElement::new("a:bodyPr");
        body_pr.set_attr("wrap", "square");
        body_pr.set_attr("rtlCol", "0");
        body.add_child(body_pr);
        body.add_child(XmlElement::new("a:lstStyle"));
        shape.children.insert(position, body);
    }
    let body = shape
        .children
        .iter_mut()
        .find(|child| child.local_name == "txBody")
        .ok_or_else(|| "the placeholder shape has no p:txBody".to_string())?;

    let template = body
        .children
        .iter()
        .find(|child| child.local_name == "p")
        .cloned();
    body.children.retain(|child| child.local_name != "p");
    for line in text.split('\n') {
        let mut paragraph = match template.clone() {
            Some(template) => template,
            None => {
                let mut paragraph = XmlElement::new("a:p");
                paragraph.add_child(XmlElement::new("a:r"));
                paragraph
            }
        };
        set_paragraph_text(&mut paragraph, line);
        body.add_child(paragraph);
    }
    Ok(())
}

/// Sets the text of one `a:p`, keeping its first run (and that run's
/// properties) and dropping every other run.
fn set_paragraph_text(paragraph: &mut ppt_rs::oxml::xmlchemy::XmlElement, text: &str) {
    use ppt_rs::oxml::xmlchemy::XmlElement;

    let mut kept_run = false;
    paragraph
        .children
        .retain(|child| match child.local_name.as_str() {
            "r" => {
                let keep = !kept_run;
                kept_run = keep;
                keep
            }
            "pPr" | "endParaRPr" => true,
            _ => false,
        });
    if !kept_run {
        // CT_TextParagraph order: `a:pPr` first, then the run, then
        // `a:endParaRPr` (P2-2) — an external deck's empty placeholder
        // paragraph often carries only those two.
        let position = paragraph
            .children
            .iter()
            .position(|child| child.local_name == "endParaRPr")
            .unwrap_or(paragraph.children.len());
        paragraph.children.insert(position, XmlElement::new("a:r"));
    }
    if let Some(run) = paragraph
        .children
        .iter_mut()
        .find(|child| child.local_name == "r")
    {
        match run
            .children
            .iter_mut()
            .find(|child| child.local_name == "t")
        {
            Some(content) => content.text = text.to_string(),
            None => {
                let mut content = XmlElement::new("a:t");
                content.text = text.to_string();
                run.add_child(content);
            }
        }
    }
}

fn find_max_shape_id(root: &ppt_rs::oxml::xmlchemy::XmlElement) -> u32 {
    let mut max_id = 2;
    for elem in root.find_all_descendants("cNvPr") {
        if let Some(id_str) = elem.attr("id") {
            if let Ok(id) = id_str.parse::<u32>() {
                if id > max_id {
                    max_id = id;
                }
            }
        }
    }
    max_id + 1
}

fn create_text_shape_element(text: &str, shape_id: u32) -> ppt_rs::oxml::xmlchemy::XmlElement {
    use ppt_rs::oxml::xmlchemy::XmlElement;
    let mut sp = XmlElement::new("p:sp");

    let mut nv_sp_pr = XmlElement::new("p:nvSpPr");
    let mut c_nv_pr = XmlElement::new("p:cNvPr");
    c_nv_pr.set_attr("id", &shape_id.to_string());
    c_nv_pr.set_attr("name", &format!("TextBox {}", shape_id));
    nv_sp_pr.add_child(c_nv_pr);
    let mut c_nv_sp_pr = XmlElement::new("p:cNvSpPr");
    c_nv_sp_pr.set_attr("txBox", "1");
    nv_sp_pr.add_child(c_nv_sp_pr);
    nv_sp_pr.add_child(XmlElement::new("p:nvPr"));
    sp.add_child(nv_sp_pr);

    let mut sp_pr = XmlElement::new("p:spPr");
    let mut xfrm = XmlElement::new("a:xfrm");
    let mut off = XmlElement::new("a:off");
    off.set_attr("x", "1000000");
    off.set_attr("y", "1000000");
    xfrm.add_child(off);
    let mut ext = XmlElement::new("a:ext");
    ext.set_attr("cx", "5000000");
    ext.set_attr("cy", "500000");
    xfrm.add_child(ext);
    sp_pr.add_child(xfrm);
    let mut prst_geom = XmlElement::new("a:prstGeom");
    prst_geom.set_attr("prst", "rect");
    prst_geom.add_child(XmlElement::new("a:avLst"));
    sp_pr.add_child(prst_geom);
    sp_pr.add_child(XmlElement::new("a:noFill"));
    sp.add_child(sp_pr);

    let mut tx_body = XmlElement::new("p:txBody");
    let mut body_pr = XmlElement::new("a:bodyPr");
    body_pr.set_attr("wrap", "square");
    body_pr.set_attr("rtlCol", "0");
    body_pr.add_child(XmlElement::new("a:spAutoFit"));
    tx_body.add_child(body_pr);
    tx_body.add_child(XmlElement::new("a:lstStyle"));

    let mut p = XmlElement::new("a:p");
    let mut r = XmlElement::new("a:r");
    let mut r_pr = XmlElement::new("a:rPr");
    r_pr.set_attr("lang", "en-US");
    r.add_child(r_pr);
    let mut t = XmlElement::new("a:t");
    t.text = text.to_string();
    r.add_child(t);
    p.add_child(r);
    tx_body.add_child(p);
    sp.add_child(tx_body);

    sp
}

fn insert_shape_at_end(
    root: &mut ppt_rs::oxml::xmlchemy::XmlElement,
    shape: ppt_rs::oxml::xmlchemy::XmlElement,
) -> bool {
    if root.local_name == "spTree" {
        root.add_child(shape);
        return true;
    }
    for child in &mut root.children {
        if insert_shape_at_end(child, shape.clone()) {
            return true;
        }
    }
    false
}

fn insert_shape_relative_to_text(
    root: &mut ppt_rs::oxml::xmlchemy::XmlElement,
    find_text: &str,
    location: &str,
    shape: ppt_rs::oxml::xmlchemy::XmlElement,
) -> bool {
    if root.local_name == "spTree" {
        if let Some(idx) = root
            .children
            .iter()
            .position(|c| c.text_content().contains(find_text))
        {
            let insert_idx = if location == "before" { idx } else { idx + 1 };
            root.children.insert(insert_idx, shape);
            return true;
        }
    }
    for child in &mut root.children {
        if insert_shape_relative_to_text(child, find_text, location, shape.clone()) {
            return true;
        }
    }
    false
}

// ---- office_format ----

// ---- office_format (fix2-office 批 6: F-P7/F-P8/F-P10/F-P11) ----

/// Where a PPTX format call points: a text anchor, a shape index (F-P8) or
/// nothing (the hyperlink list action, F-P10).
enum FormatLocator<'a> {
    Text(&'a str),
    Shape(usize),
    None,
}

/// Result of the slide-level helpers: `FileEditResult` is the office layer's
/// established error shape, boxed so the `Ok` path of the helpers stays small
/// (`clippy::result_large_err`).
type SlideEditResult<T> = Result<T, Box<FileEditResult>>;

fn format_locator<'a>(
    op: &'a OfficeParams,
    display_path: &str,
    mode: &str,
) -> SlideEditResult<FormatLocator<'a>> {
    let find_text = op
        .find_text
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    if find_text.is_some() && op.shape_index.is_some() {
        return Err(Box::new(pptx_error(
            display_path,
            mode,
            "'find_text' and 'shape_index' are mutually exclusive: shape_index addresses the shape directly.",
        )));
    }
    Ok(match (find_text, op.shape_index) {
        (Some(text), _) => FormatLocator::Text(text),
        (None, Some(index)) => FormatLocator::Shape(index),
        (None, None) => FormatLocator::None,
    })
}

fn edit_pptx_format(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    let mode = "office_format";
    let slide_idx = op.slide_index.unwrap_or(0);
    let locator = match format_locator(op, display_path, mode) {
        Ok(locator) => locator,
        Err(result) => return *result,
    };
    if let Some(format_type) = op
        .format_type
        .as_deref()
        .map(str::trim)
        .filter(|format_type| !format_type.is_empty())
    {
        if format_type.eq_ignore_ascii_case("hyperlink") {
            return edit_pptx_format_hyperlink(path, display_path, op, slide_idx, &locator);
        }
        let format_type =
            match format_type {
                "bold" | "italic" | "underline" | "strikethrough" => format_type,
                _ => return pptx_error(
                    display_path,
                    mode,
                    "format_type must be one of: bold, italic, underline, strikethrough, hyperlink",
                ),
            };
        if matches!(locator, FormatLocator::None) {
            return pptx_error(
                display_path,
                mode,
                "find_text or shape_index is required for office_format",
            );
        }
        return edit_pptx_format_shortcut(path, display_path, slide_idx, &locator, format_type);
    }
    let Some(options) = op.format_options.as_ref() else {
        return pptx_error(
            display_path,
            mode,
            "format_type or format_options is required for office_format",
        );
    };
    let target = match super::resolve_format_target(options) {
        Ok(target) => target,
        Err(e) => return pptx_error(display_path, mode, &e),
    };
    match target {
        FormatTarget::Text => match options.text.as_ref() {
            Some(spec) => edit_pptx_format_text(path, display_path, slide_idx, &locator, spec),
            None => pptx_error(
                display_path,
                mode,
                "target=\"text\" requires format_options.text",
            ),
        },
        FormatTarget::Paragraph => match options.paragraph.as_ref() {
            Some(spec) => edit_pptx_format_paragraph(path, display_path, slide_idx, &locator, spec),
            None => pptx_error(
                display_path,
                mode,
                "target=\"paragraph\" requires format_options.paragraph",
            ),
        },
        FormatTarget::Table => match options.table.as_ref() {
            Some(spec) => edit_pptx_format_table(
                path,
                display_path,
                slide_idx,
                op,
                spec,
                options.text.as_ref(),
            ),
            None => pptx_error(
                display_path,
                mode,
                "target=\"table\" requires format_options.table",
            ),
        },
        FormatTarget::Background => {
            if !matches!(locator, FormatLocator::None) {
                return pptx_error(
                    display_path,
                    mode,
                    "find_text/shape_index are not used by target=\"background\": the background belongs to the whole slide (slide_index).",
                );
            }
            match options.background.as_ref() {
                Some(spec) => edit_pptx_format_background(path, display_path, slide_idx, spec),
                None => pptx_error(
                    display_path,
                    mode,
                    "target=\"background\" requires format_options.background",
                ),
            }
        }
        other => pptx_error(
            display_path,
            mode,
            &format!(
                "target=\"{}\" is only supported for file_type=\"docx\".",
                target_name(other)
            ),
        ),
    }
}

/// Opens one slide of `path` for an XML-level edit (bounds-checked and parsed).
fn open_slide_xml(
    path: &Path,
    display_path: &str,
    mode: &str,
    slide_index: usize,
) -> SlideEditResult<(
    ppt_rs::opc::Package,
    ppt_rs::oxml::xmlchemy::XmlElement,
    String,
)> {
    let package = open_pptx(path).map_err(|e| Box::new(pptx_error(display_path, mode, &e)))?;
    let slide_count = count_slides(&package);
    if slide_index >= slide_count {
        return Err(Box::new(pptx_error(
            display_path,
            mode,
            &format!(
                "slide_index {} out of range (0-{})",
                slide_index,
                slide_count.saturating_sub(1)
            ),
        )));
    }
    let original_xml = get_slide_xml(&package, slide_index)
        .map_err(|e| Box::new(pptx_error(display_path, mode, &e)))?;
    let root = ppt_rs::oxml::xmlchemy::XmlParser::parse_str(&original_xml).map_err(|e| {
        Box::new(pptx_error(
            display_path,
            mode,
            &tool_err!("parse slide XML", e),
        ))
    })?;
    Ok((package, root, original_xml))
}

/// Serializes the edited slide back and saves the package (atomic rename).
fn commit_slide_xml(
    package: &mut ppt_rs::opc::Package,
    slide_index: usize,
    root: &ppt_rs::oxml::xmlchemy::XmlElement,
    original_xml: &str,
    path: &Path,
    display_path: &str,
    mode: &str,
) -> SlideEditResult<()> {
    let new_xml = serialize_slide_xml(root, original_xml);
    set_slide_xml(package, slide_index, new_xml);
    save_pptx(package, path).map_err(|e| Box::new(pptx_error(display_path, mode, &e)))
}

/// Applies `visit` to every `a:r` run under `elem` (document order); the
/// closure returns whether the run counted as touched.
fn for_each_run(
    elem: &mut ppt_rs::oxml::xmlchemy::XmlElement,
    visit: &mut dyn FnMut(&mut ppt_rs::oxml::xmlchemy::XmlElement) -> Result<bool, String>,
) -> Result<usize, String> {
    let mut count = 0;
    if elem.local_name == "r" && visit(elem)? {
        count += 1;
    }
    for child in &mut elem.children {
        count += for_each_run(child, visit)?;
    }
    Ok(count)
}

/// Applies `visit` to every `a:p` paragraph under `elem` (document order); the
/// closure returns whether the paragraph counted as touched.
fn for_each_paragraph(
    elem: &mut ppt_rs::oxml::xmlchemy::XmlElement,
    visit: &mut dyn FnMut(&mut ppt_rs::oxml::xmlchemy::XmlElement) -> Result<bool, String>,
) -> Result<usize, String> {
    let mut count = 0;
    if elem.local_name == "p" && visit(elem)? {
        count += 1;
    }
    for child in &mut elem.children {
        count += for_each_paragraph(child, visit)?;
    }
    Ok(count)
}

/// Runs `visit` over the runs the locator addresses (text match or every run
/// of the addressed shape); returns how many were touched.
fn for_locator_runs<F>(
    root: &mut ppt_rs::oxml::xmlchemy::XmlElement,
    locator: &FormatLocator<'_>,
    visit: &mut F,
) -> Result<usize, String>
where
    F: FnMut(&mut ppt_rs::oxml::xmlchemy::XmlElement) -> Result<(), String>,
{
    match locator {
        FormatLocator::Text(find_text) => {
            let mut filtered = |run: &mut ppt_rs::oxml::xmlchemy::XmlElement| {
                if run.text_content().contains(find_text) {
                    visit(run)?;
                    Ok(true)
                } else {
                    Ok(false)
                }
            };
            for_each_run(root, &mut filtered)
        }
        FormatLocator::Shape(shape_index) => {
            let shape = pptx_content::shape_node_mut(root, *shape_index)?;
            let mut all = |run: &mut ppt_rs::oxml::xmlchemy::XmlElement| {
                visit(run)?;
                Ok(true)
            };
            for_each_run(shape, &mut all)
        }
        FormatLocator::None => Ok(0),
    }
}

/// Runs `visit` over the paragraphs the locator addresses (a paragraph counts
/// when one of its runs matches find_text, or every paragraph of the
/// addressed shape).
fn for_locator_paragraphs<F>(
    root: &mut ppt_rs::oxml::xmlchemy::XmlElement,
    locator: &FormatLocator<'_>,
    visit: &mut F,
) -> Result<usize, String>
where
    F: FnMut(&mut ppt_rs::oxml::xmlchemy::XmlElement) -> Result<(), String>,
{
    match locator {
        FormatLocator::Text(find_text) => {
            let mut filtered = |paragraph: &mut ppt_rs::oxml::xmlchemy::XmlElement| {
                let matching = paragraph
                    .find_all_descendants("r")
                    .iter()
                    .any(|run| run.text_content().contains(find_text));
                if matching {
                    visit(paragraph)?;
                    Ok(true)
                } else {
                    Ok(false)
                }
            };
            for_each_paragraph(root, &mut filtered)
        }
        FormatLocator::Shape(shape_index) => {
            let shape = pptx_content::shape_node_mut(root, *shape_index)?;
            let mut all = |paragraph: &mut ppt_rs::oxml::xmlchemy::XmlElement| {
                visit(paragraph)?;
                Ok(true)
            };
            for_each_paragraph(shape, &mut all)
        }
        FormatLocator::None => Ok(0),
    }
}

/// Caller-facing description of a locator (preview/error text).
fn locator_detail(locator: &FormatLocator<'_>) -> String {
    match locator {
        FormatLocator::Text(find_text) => format!("'{find_text}'"),
        FormatLocator::Shape(index) => format!("shape {index}"),
        FormatLocator::None => "no target".to_string(),
    }
}

/// Failure message when a locator matched nothing.
fn locate_failure(locator: &FormatLocator<'_>, slide_idx: usize) -> String {
    match locator {
        FormatLocator::Text(find_text) => {
            format!("Could not find '{find_text}' in slide {slide_idx}")
        }
        FormatLocator::Shape(index) => format!(
            "The shape at shape_index {index} of slide {slide_idx} has no matching text run."
        ),
        FormatLocator::None => "No target was located.".to_string(),
    }
}

fn edit_pptx_format_shortcut(
    path: &Path,
    display_path: &str,
    slide_idx: usize,
    locator: &FormatLocator<'_>,
    format_type: &str,
) -> FileEditResult {
    let mode = "office_format";
    let (mut package, mut root, original_xml) =
        match open_slide_xml(path, display_path, mode, slide_idx) {
            Ok(parts) => parts,
            Err(result) => return *result,
        };
    let mut apply = |run: &mut ppt_rs::oxml::xmlchemy::XmlElement| {
        apply_shortcut_to_run(run, format_type);
        Ok(())
    };
    let count = match for_locator_runs(&mut root, locator, &mut apply) {
        Ok(count) => count,
        Err(e) => return pptx_error(display_path, mode, &e),
    };
    if count == 0 {
        return pptx_error(display_path, mode, &locate_failure(locator, slide_idx));
    }
    if let Err(result) = commit_slide_xml(
        &mut package,
        slide_idx,
        &root,
        &original_xml,
        path,
        display_path,
        mode,
    ) {
        return *result;
    }
    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some(mode.to_string()),
        replacements: Some(count),
        lines: None,
        inserted_lines: None,
        deleted_lines: None,
        preview: Some(vec![format!(
            "Applied format '{}' to {} in slide {} ({} run(s)).",
            format_type,
            locator_detail(locator),
            slide_idx,
            count
        )]),
        total_lines: None,
        created: Some(false),
    }
}

fn edit_pptx_format_text(
    path: &Path,
    display_path: &str,
    slide_idx: usize,
    locator: &FormatLocator<'_>,
    spec: &TextFormatSpec,
) -> FileEditResult {
    let mode = "office_format";
    let (mut package, mut root, original_xml) =
        match open_slide_xml(path, display_path, mode, slide_idx) {
            Ok(parts) => parts,
            Err(result) => return *result,
        };
    let mut apply = |run: &mut ppt_rs::oxml::xmlchemy::XmlElement| {
        pptx_content::apply_text_spec_to_run(run, spec)
    };
    let count = match for_locator_runs(&mut root, locator, &mut apply) {
        Ok(count) => count,
        Err(e) => return pptx_error(display_path, mode, &e),
    };
    if count == 0 {
        return pptx_error(display_path, mode, &locate_failure(locator, slide_idx));
    }
    if let Err(result) = commit_slide_xml(
        &mut package,
        slide_idx,
        &root,
        &original_xml,
        path,
        display_path,
        mode,
    ) {
        return *result;
    }
    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some(mode.to_string()),
        replacements: Some(count),
        lines: None,
        inserted_lines: None,
        deleted_lines: None,
        preview: Some(vec![format!(
            "Applied text formatting to {} in slide {} ({} run(s)).",
            locator_detail(locator),
            slide_idx,
            count
        )]),
        total_lines: None,
        created: Some(false),
    }
}

fn edit_pptx_format_paragraph(
    path: &Path,
    display_path: &str,
    slide_idx: usize,
    locator: &FormatLocator<'_>,
    spec: &ParagraphFormatSpec,
) -> FileEditResult {
    let mode = "office_format";
    let (mut package, mut root, original_xml) =
        match open_slide_xml(path, display_path, mode, slide_idx) {
            Ok(parts) => parts,
            Err(result) => return *result,
        };
    let mut apply = |paragraph: &mut ppt_rs::oxml::xmlchemy::XmlElement| {
        pptx_content::apply_paragraph_spec(paragraph, spec)
    };
    let count = match for_locator_paragraphs(&mut root, locator, &mut apply) {
        Ok(count) => count,
        Err(e) => return pptx_error(display_path, mode, &e),
    };
    if count == 0 {
        return pptx_error(display_path, mode, &locate_failure(locator, slide_idx));
    }
    if let Err(result) = commit_slide_xml(
        &mut package,
        slide_idx,
        &root,
        &original_xml,
        path,
        display_path,
        mode,
    ) {
        return *result;
    }
    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some(mode.to_string()),
        replacements: Some(count),
        lines: None,
        inserted_lines: None,
        deleted_lines: None,
        preview: Some(vec![format!(
            "Applied paragraph formatting to {} in slide {} ({} paragraph(s)).",
            locator_detail(locator),
            slide_idx,
            count
        )]),
        total_lines: None,
        created: Some(false),
    }
}

/// Parsed values of one PPTX table-formatting call (r6-office-23/F-O4b).
struct PptxCellFormat {
    header_fill: Option<String>,
    cell_fill: Option<String>,
    align: Option<&'static str>,
    valign: Option<&'static str>,
}

impl PptxCellFormat {
    /// Validates and normalizes the whitelisted table fields
    /// (`header_fill | cell_fill | align | vertical_align`).
    fn parse(spec: &TableOptions) -> Result<Self, String> {
        let header_fill = match spec.header_fill.as_deref() {
            Some(value) => Some(
                pptx_content::normalize_color_plain(Some(value), "options.header_fill")?
                    .unwrap_or_else(|| pptx_content::DEFAULT_HEADER_FILL.to_string()),
            ),
            None => None,
        };
        let cell_fill =
            pptx_content::normalize_color_plain(spec.cell_fill.as_deref(), "options.cell_fill")?;
        let align = match spec.align.as_deref() {
            Some(value) => Some(pptx_content::parse_cell_align_plain(value)?.as_str()),
            None => None,
        };
        let valign = match spec.vertical_align.as_deref() {
            Some(value) => Some(pptx_content::parse_cell_valign_plain(value)?.as_str()),
            None => None,
        };
        Ok(PptxCellFormat {
            header_fill,
            cell_fill,
            align,
            valign,
        })
    }
}

/// `target="table"` (r6-office-23/F-O4b): formats the addressed table of the
/// page — the whole table, or the single cell selected by `row_index`/
/// `col_index` (each defaults to 0 when only one is given). The table spec
/// whitelist is `header_fill | cell_fill | align | vertical_align`; the
/// optional `text` spec is applied to the runs of the addressed cells (R-15
/// whitelist).
fn edit_pptx_format_table(
    path: &Path,
    display_path: &str,
    slide_idx: usize,
    op: &OfficeParams,
    spec: &TableOptions,
    text_spec: Option<&TextFormatSpec>,
) -> FileEditResult {
    let mode = "office_format";
    for (field, present) in [
        ("style", spec.style.is_some()),
        ("header", spec.header.is_some()),
        ("border", spec.border.is_some()),
        ("column_widths", spec.column_widths.is_some()),
        ("cell_padding", spec.cell_padding.is_some()),
        ("merge", spec.merge.is_some()),
        ("alternating_rows", spec.alternating_rows.is_some()),
        ("alternating_fill", spec.alternating_fill.is_some()),
        ("layout", spec.layout.is_some()),
        ("width", spec.width.is_some()),
        ("cell_margins", spec.cell_margins.is_some()),
    ] {
        if present {
            return pptx_error(
                display_path,
                mode,
                &format!(
                    "table options.{field} is not supported for PPTX table formatting; supported: header_fill | cell_fill | align | vertical_align."
                ),
            );
        }
    }
    let refs = op
        .format_options
        .as_ref()
        .and_then(|options| options.target_ref.as_ref());
    let table_index = refs
        .and_then(|refs| refs.table_index)
        .or(op.table_index)
        .unwrap_or(0);
    let row = refs.and_then(|refs| refs.row_index).or(op.row_index);
    let col = refs.and_then(|refs| refs.col_index).or(op.col_index);
    let selected = row.is_some() || col.is_some();
    if spec.cell_fill.is_some() && !selected {
        return pptx_error(
            display_path,
            mode,
            "table options.cell_fill addresses the selected cell(s): add row_index/col_index.",
        );
    }
    // D17: in cell mode `header_fill` only ever reaches row 0, so a call that
    // selects another row would drop it silently. Fail loudly instead.
    if selected && spec.header_fill.is_some() && row.is_some() && row != Some(0) {
        return pptx_error(
            display_path,
            mode,
            "table options.header_fill applies to the header row (row 0) of the whole table: cell formatting (row_index/col_index) supports cell_fill | align | vertical_align.",
        );
    }
    let format = match PptxCellFormat::parse(spec) {
        Ok(format) => format,
        Err(e) => return pptx_error(display_path, mode, &e),
    };
    let (header_fill, cell_fill, align, valign) = (
        format.header_fill,
        format.cell_fill,
        format.align,
        format.valign,
    );

    let (mut package, mut root, original_xml) =
        match open_slide_xml(path, display_path, mode, slide_idx) {
            Ok(parts) => parts,
            Err(result) => return *result,
        };
    let table_frame = match pptx_content::table_graphic_frame_mut(&mut root, table_index) {
        Ok(frame) => frame,
        Err(e) => return pptx_error(display_path, mode, &e),
    };
    let table = match pptx_content::table_of_graphic_frame(table_frame) {
        Ok(table) => table,
        Err(e) => return pptx_error(display_path, mode, &e),
    };
    let target_row = row.unwrap_or(0);
    let target_col = col.unwrap_or(0);
    if selected {
        // Bounds-check the selected cell before anything is mutated.
        if let Err(e) = pptx_content::table_cell_mut(table, target_row, target_col) {
            return pptx_error(display_path, mode, &e);
        }
    }

    let mut touched = 0usize;
    let mut failure: Option<String> = None;
    for (row_index, tr) in table
        .children
        .iter_mut()
        .filter(|child| child.local_name == "tr")
        .enumerate()
    {
        let cells: Vec<&mut ppt_rs::oxml::xmlchemy::XmlElement> = tr
            .children
            .iter_mut()
            .filter(|child| child.local_name == "tc")
            .collect();
        for (col_index, tc) in cells.into_iter().enumerate() {
            let in_scope = !selected || (row_index == target_row && col_index == target_col);
            if !in_scope {
                continue;
            }
            if let Some(fill) = header_fill.as_deref() {
                if row_index == 0 {
                    pptx_content::set_cell_solid_fill(tc, fill);
                }
            }
            if let Some(fill) = cell_fill.as_deref() {
                pptx_content::set_cell_solid_fill(tc, fill);
            }
            if let Some(algn) = align {
                let mut visit = |paragraph: &mut ppt_rs::oxml::xmlchemy::XmlElement| {
                    pptx_content::set_paragraph_align(paragraph, algn);
                    Ok(true)
                };
                if let Err(e) = for_each_paragraph(tc, &mut visit) {
                    failure = Some(e);
                    break;
                }
            }
            if let Some(anchor) = valign {
                pptx_content::set_cell_anchor(tc, anchor);
            }
            if let Some(text_spec) = text_spec {
                let mut visit = |run: &mut ppt_rs::oxml::xmlchemy::XmlElement| {
                    pptx_content::apply_text_spec_to_run(run, text_spec)?;
                    Ok(true)
                };
                if let Err(e) = for_each_run(tc, &mut visit) {
                    failure = Some(e);
                    break;
                }
            }
            touched += 1;
        }
        if failure.is_some() {
            break;
        }
    }
    if let Some(e) = failure {
        return pptx_error(display_path, mode, &e);
    }
    if let Err(result) = commit_slide_xml(
        &mut package,
        slide_idx,
        &root,
        &original_xml,
        path,
        display_path,
        mode,
    ) {
        return *result;
    }
    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some(mode.to_string()),
        replacements: Some(touched),
        lines: None,
        inserted_lines: None,
        deleted_lines: None,
        preview: Some(vec![format!(
            "Applied table formatting to table {} of slide {} ({} cell(s)).",
            table_index, slide_idx, touched
        )]),
        total_lines: None,
        created: Some(false),
    }
}

fn edit_pptx_format_background(
    path: &Path,
    display_path: &str,
    slide_idx: usize,
    spec: &BackgroundSpec,
) -> FileEditResult {
    let mode = "office_format";
    let (mut package, _root, original_xml) =
        match open_slide_xml(path, display_path, mode, slide_idx) {
            Ok(parts) => parts,
            Err(result) => return *result,
        };
    let new_xml = match pptx_content::apply_background_to_slide_xml(
        &original_xml,
        &spec.kind,
        spec.color.as_deref(),
        spec.colors.as_deref(),
        spec.direction.as_deref(),
        spec.scheme.as_deref(),
    ) {
        Ok(xml) => xml,
        Err(e) => return pptx_error(display_path, mode, &e),
    };
    set_slide_xml(&mut package, slide_idx, new_xml);
    if let Err(e) = save_pptx(&package, path) {
        return pptx_error(display_path, mode, &e);
    }
    let detail = match (spec.scheme.as_deref(), spec.color.as_deref()) {
        (Some(scheme), _) => format!("scheme '{}'", scheme.trim()),
        (None, Some(color)) => format!("solid {}", color.trim()),
        (None, None) => match spec.colors.as_ref() {
            Some(colors) => format!("gradient of {} stop(s)", colors.len()),
            None => spec.kind.trim().to_string(),
        },
    };
    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some(mode.to_string()),
        replacements: Some(1),
        lines: None,
        inserted_lines: None,
        deleted_lines: None,
        preview: Some(vec![format!(
            "Applied a {} background ({}) to slide {}.",
            spec.kind.trim(),
            detail,
            slide_idx
        )]),
        total_lines: None,
        created: Some(false),
    }
}

fn apply_shortcut_to_run(run: &mut ppt_rs::oxml::xmlchemy::XmlElement, format_type: &str) {
    use ppt_rs::oxml::xmlchemy::XmlElement;
    let index = match run.children.iter().position(|c| c.local_name == "rPr") {
        Some(index) => index,
        None => {
            let mut rpr = XmlElement::new("a:rPr");
            rpr.set_attr("lang", "en-US");
            let insert_at = run
                .children
                .iter()
                .position(|c| c.local_name == "t")
                .unwrap_or(run.children.len());
            run.children.insert(insert_at, rpr);
            run.children
                .iter()
                .position(|c| c.local_name == "rPr")
                .unwrap_or(0)
        }
    };
    let rpr = &mut run.children[index];
    match format_type {
        "bold" => rpr.set_attr("b", "1"),
        "italic" => rpr.set_attr("i", "1"),
        "underline" => rpr.set_attr("u", "sng"),
        "strikethrough" => rpr.set_attr("strike", "sngStrike"),
        _ => {}
    }
}

// ---- office_format: hyperlinks (F-P10) ----

const HYPERLINK_REL_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink";

/// Removes every hyperlink relationship of `rels_xml` that `slide_xml` no
/// longer references (F-P10: updating or removing a link must not leave the
/// replaced relationship behind); ids that are still referenced stay.
fn prune_hyperlink_relationships(rels_xml: &str, slide_xml: &str) -> Result<String, String> {
    let mut updated = rels_xml.to_string();
    for relationship in pptx_package::relationships(rels_xml) {
        if !relationship.rel_type.ends_with("/hyperlink")
            || slide_xml.contains(&format!("\"{}\"", relationship.id))
        {
            continue;
        }
        if let Some(next) = pptx_package::remove_relationship_by_id(&updated, &relationship.id)? {
            updated = next;
        }
    }
    Ok(updated)
}

/// `format_type="hyperlink"` (PPTX, F-P10): sets/updates a link on the matched
/// runs (`new_string` = URL), removes it when `new_string` is absent/empty, or
/// lists the slide's hyperlinks when no locator is given.
fn edit_pptx_format_hyperlink(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
    slide_idx: usize,
    locator: &FormatLocator<'_>,
) -> FileEditResult {
    let mode = "office_format";
    let url = op
        .new_string
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty());
    if matches!(locator, FormatLocator::None) {
        if url.is_some() {
            return pptx_error(
                display_path,
                mode,
                "'new_string' needs a target: pass find_text or shape_index to set a hyperlink.",
            );
        }
        return edit_pptx_hyperlink_list(path, display_path, slide_idx);
    }
    let (mut package, mut root, original_xml) =
        match open_slide_xml(path, display_path, mode, slide_idx) {
            Ok(parts) => parts,
            Err(result) => return *result,
        };
    let slide_part = slide_part_path(&package, slide_idx);
    let rels_part = pptx_package::rels_path_for_part(&slide_part);
    match url {
        Some(url) => {
            let rels_xml = package
                .get_part_string(&rels_part)
                .unwrap_or_else(|| pptx_package::rels_document(&[]));
            let rel_id = get_next_rel_id(&rels_xml);
            let rels_updated = match pptx_package::insert_relationship_line(
                &rels_xml,
                &format!(
                    r#"<Relationship Id="{}" Type="{}" Target="{}" TargetMode="External"/>"#,
                    rel_id,
                    HYPERLINK_REL_TYPE,
                    ppt_rs::core::escape_xml(url)
                ),
            ) {
                Ok(updated) => updated,
                Err(e) => return pptx_error(display_path, mode, &e),
            };
            let mut apply = |run: &mut ppt_rs::oxml::xmlchemy::XmlElement| {
                pptx_content::set_run_hyperlink(run, &rel_id);
                Ok(())
            };
            let count = match for_locator_runs(&mut root, locator, &mut apply) {
                Ok(count) => count,
                Err(e) => return pptx_error(display_path, mode, &e),
            };
            if count == 0 {
                return pptx_error(display_path, mode, &locate_failure(locator, slide_idx));
            }
            // Setting a link on an already-linked run replaces its
            // relationship; drop the ids the new slide XML no longer carries.
            let new_xml = serialize_slide_xml(&root, &original_xml);
            let rels_updated = match prune_hyperlink_relationships(&rels_updated, &new_xml) {
                Ok(updated) => updated,
                Err(e) => return pptx_error(display_path, mode, &e),
            };
            package.add_part(rels_part, rels_updated.into_bytes());
            if let Err(result) = commit_slide_xml(
                &mut package,
                slide_idx,
                &root,
                &original_xml,
                path,
                display_path,
                mode,
            ) {
                return *result;
            }
            FileEditResult {
                file: display_path.to_string(),
                success: true,
                error: None,
                mode: Some(mode.to_string()),
                replacements: Some(count),
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: Some(vec![format!(
                    "Set hyperlink {} on {} in slide {} ({} run(s), relationship {}).",
                    url,
                    locator_detail(locator),
                    slide_idx,
                    count,
                    rel_id
                )]),
                total_lines: None,
                created: Some(false),
            }
        }
        None => {
            let mut removed = 0usize;
            let mut apply = |run: &mut ppt_rs::oxml::xmlchemy::XmlElement| {
                if pptx_content::remove_run_hyperlink(run).is_some() {
                    removed += 1;
                }
                Ok(())
            };
            let touched = match for_locator_runs(&mut root, locator, &mut apply) {
                Ok(count) => count,
                Err(e) => return pptx_error(display_path, mode, &e),
            };
            if removed == 0 {
                let message = if touched == 0 {
                    locate_failure(locator, slide_idx)
                } else {
                    format!(
                        "{} in slide {} has no hyperlink to remove.",
                        locator_detail(locator),
                        slide_idx
                    )
                };
                return pptx_error(display_path, mode, &message);
            }
            let new_xml = serialize_slide_xml(&root, &original_xml);
            // Drop the external relationships the removed runs were the last
            // reference to; shared ids stay untouched.
            if let Some(rels_xml) = package.get_part_string(&rels_part) {
                let updated = match prune_hyperlink_relationships(&rels_xml, &new_xml) {
                    Ok(updated) => updated,
                    Err(e) => return pptx_error(display_path, mode, &e),
                };
                package.add_part(rels_part, updated.into_bytes());
            }
            set_slide_xml(&mut package, slide_idx, new_xml);
            if let Err(e) = save_pptx(&package, path) {
                return pptx_error(display_path, mode, &e);
            }
            FileEditResult {
                file: display_path.to_string(),
                success: true,
                error: None,
                mode: Some(mode.to_string()),
                replacements: Some(removed),
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: Some(vec![format!(
                    "Removed hyperlink from {} in slide {} ({} run(s)).",
                    locator_detail(locator),
                    slide_idx,
                    removed
                )]),
                total_lines: None,
                created: Some(false),
            }
        }
    }
}

/// Lists every hyperlink of one slide (`format_type="hyperlink"` without a
/// locator): `"text" -> url (rIdN)` per link, resolved through the slide rels.
fn edit_pptx_hyperlink_list(path: &Path, display_path: &str, slide_idx: usize) -> FileEditResult {
    let mode = "office_format";
    let (package, root, _original_xml) = match open_slide_xml(path, display_path, mode, slide_idx) {
        Ok(parts) => parts,
        Err(result) => return *result,
    };
    let slide_part = slide_part_path(&package, slide_idx);
    let rels = package
        .get_part_string(&pptx_package::rels_path_for_part(&slide_part))
        .map(|rels| pptx_package::relationships(&rels))
        .unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    collect_hyperlink_lines(&root, &rels, &mut lines);
    if lines.is_empty() {
        return FileEditResult {
            file: display_path.to_string(),
            success: true,
            error: None,
            mode: Some(mode.to_string()),
            replacements: Some(0),
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: Some(vec![format!("Slide {} has no hyperlinks.", slide_idx)]),
            total_lines: None,
            created: Some(false),
        };
    }
    let count = lines.len();
    let mut preview = vec![format!("Slide {} holds {} hyperlink(s):", slide_idx, count)];
    preview.extend(lines);
    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some(mode.to_string()),
        replacements: Some(count),
        lines: None,
        inserted_lines: None,
        deleted_lines: None,
        preview: Some(preview),
        total_lines: None,
        created: Some(false),
    }
}

/// Collects one preview line per hyperlink run (`"text" -> url (rIdN)`).
fn collect_hyperlink_lines(
    elem: &ppt_rs::oxml::xmlchemy::XmlElement,
    rels: &[pptx_package::Relationship],
    out: &mut Vec<String>,
) {
    if elem.local_name == "r" {
        if let Some(id) = pptx_content::run_hyperlink_id(elem) {
            let url = rels
                .iter()
                .find(|relationship| relationship.id == id)
                .map(|relationship| unescape_xml_attribute(&relationship.target))
                .unwrap_or_else(|| "<unresolved relationship>".to_string());
            let mut text = elem.text_content();
            if text.chars().count() > 40 {
                text = text.chars().take(40).collect::<String>() + "…";
            }
            out.push(format!("'{text}' -> {url} ({id})"));
        }
    }
    for child in &elem.children {
        collect_hyperlink_lines(child, rels, out);
    }
}

/// Turns an escaped attribute value back into the text the user wrote
/// (`&amp;` → `&`, …); the package keeps the escaped spelling.
fn unescape_xml_attribute(value: &str) -> String {
    value
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

// ---- office_insert_table ----

fn edit_pptx_insert_table(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    let markdown = match op.markdown.as_deref() {
        Some(m) if !m.is_empty() => m,
        _ => {
            return pptx_error(
                display_path,
                "office_insert_table",
                "markdown is required for office_insert_table mode",
            )
        }
    };
    let slide_idx = op.slide_index.unwrap_or(0);

    // F-O3 validation order: parameters first, then the package is opened and
    // the write is the last step. The table options are mapped by the same
    // normalizer the `elements[].table` path uses, so the two surfaces cannot
    // drift apart.
    let rows = parse_markdown_table(markdown);
    if rows.is_empty() {
        return pptx_error(
            display_path,
            "office_insert_table",
            "No valid table data found in markdown",
        );
    }
    let table_options =
        match pptx_content::plan_pptx_table_options(op.table_options.as_ref(), None, rows[0].len())
        {
            Ok(options) => options,
            Err(e) => return pptx_error(display_path, "office_insert_table", &e),
        };
    let mut geometry = match resolve_placement(
        op.placement.as_ref(),
        (
            TABLE_DEFAULT_LEFT_TOP.0,
            TABLE_DEFAULT_LEFT_TOP.1,
            TABLE_DEFAULT_WIDTH,
            rows.len() as u32 * TABLE_DEFAULT_ROW_HEIGHT,
        ),
    ) {
        Ok(geometry) => geometry,
        Err(e) => return pptx_error(display_path, "office_insert_table", &e),
    };
    // P2-1 (Leader ruling): explicit `column_widths` also drive the frame
    // width (`a:ext@cx` = Σ column widths), matching the `elements` path
    // where the upstream builder derives the frame width from the columns.
    // Without explicit widths the frame keeps the historical geometry
    // (`placement.width` when given, otherwise the fixed default).
    if let Some(widths) = table_options.column_widths.as_ref() {
        geometry.2 = widths
            .iter()
            .fold(0u32, |sum, width| sum.saturating_add(*width));
    }

    let mut package = match open_pptx(path) {
        Ok(p) => p,
        Err(e) => return pptx_error(display_path, "office_insert_table", &e),
    };
    let slide_count = count_slides(&package);
    if slide_idx >= slide_count {
        return pptx_error(
            display_path,
            "office_insert_table",
            &format!(
                "slide_index {} out of range (0-{})",
                slide_idx,
                slide_count.saturating_sub(1)
            ),
        );
    }

    let original_xml = match get_slide_xml(&package, slide_idx) {
        Ok(xml) => xml,
        Err(e) => return pptx_error(display_path, "office_insert_table", &e),
    };

    let mut root = match ppt_rs::oxml::xmlchemy::XmlParser::parse_str(&original_xml) {
        Ok(r) => r,
        Err(e) => {
            return pptx_error(
                display_path,
                "office_insert_table",
                &tool_err!("parse slide XML", e),
            )
        }
    };

    let shape_id = find_max_shape_id(&root);
    let table_shape = create_table_element(&rows, shape_id, &table_options, geometry);

    if !insert_shape_at_end(&mut root, table_shape) {
        return pptx_error(
            display_path,
            "office_insert_table",
            "Could not find spTree in slide XML",
        );
    }

    let new_xml = serialize_slide_xml(&root, &original_xml);
    set_slide_xml(&mut package, slide_idx, new_xml);

    if let Err(e) = save_pptx(&package, path) {
        return pptx_error(display_path, "office_insert_table", &e);
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some("office_insert_table".to_string()),
        replacements: Some(0),
        lines: None,
        inserted_lines: Some(rows.len()),
        deleted_lines: None,
        preview: Some(vec![format!(
            "Inserted table with {} rows into slide {}.",
            rows.len(),
            slide_idx
        )]),
        total_lines: None,
        created: Some(false),
    }
}

fn parse_markdown_table(markdown: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for line in markdown.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('|') && trimmed.ends_with('|') {
            if trimmed.contains("---") {
                continue;
            }
            let inner = &trimmed[1..trimmed.len() - 1];
            let cells: Vec<String> = inner.split('|').map(|s| s.trim().to_string()).collect();
            if !cells.is_empty() && !cells.iter().all(|c| c.is_empty()) {
                rows.push(cells);
            }
        }
    }
    rows
}

fn create_table_element(
    rows: &[Vec<String>],
    shape_id: u32,
    options: &pptx_content::PptxTableOptions,
    geometry: (u32, u32, u32, u32),
) -> ppt_rs::oxml::xmlchemy::XmlElement {
    use ppt_rs::oxml::xmlchemy::XmlElement;

    let col_count = rows.first().map(|r| r.len()).unwrap_or(0);
    let grid_w = if col_count > 0 {
        5000000u32 / col_count as u32
    } else {
        1000000
    };
    let (off_x, off_y, ext_cx, ext_cy) = geometry;

    let mut graphic_frame = XmlElement::new("p:graphicFrame");

    let mut nv_gf_pr = XmlElement::new("p:nvGraphicFramePr");
    let mut c_nv_pr = XmlElement::new("p:cNvPr");
    c_nv_pr.set_attr("id", &shape_id.to_string());
    c_nv_pr.set_attr("name", &format!("Table {}", shape_id));
    nv_gf_pr.add_child(c_nv_pr);
    let mut c_nv_gf_pr = XmlElement::new("p:cNvGraphicFramePr");
    let mut locks = XmlElement::new("a:graphicFrameLocks");
    locks.set_attr("noGrp", "1");
    c_nv_gf_pr.add_child(locks);
    nv_gf_pr.add_child(c_nv_gf_pr);
    nv_gf_pr.add_child(XmlElement::new("p:nvPr"));
    graphic_frame.add_child(nv_gf_pr);

    let mut xfrm = XmlElement::new("p:xfrm");
    let mut off = XmlElement::new("a:off");
    off.set_attr("x", &off_x.to_string());
    off.set_attr("y", &off_y.to_string());
    xfrm.add_child(off);
    let mut ext = XmlElement::new("a:ext");
    ext.set_attr("cx", &ext_cx.to_string());
    ext.set_attr("cy", &ext_cy.to_string());
    xfrm.add_child(ext);
    graphic_frame.add_child(xfrm);

    let mut graphic = XmlElement::new("a:graphic");
    let mut graphic_data = XmlElement::new("a:graphicData");
    graphic_data.set_attr(
        "uri",
        "http://schemas.openxmlformats.org/drawingml/2006/table",
    );

    let mut tbl = XmlElement::new("a:tbl");
    let mut tbl_pr = XmlElement::new("a:tblPr");
    tbl_pr.set_attr("firstRow", "1");
    tbl_pr.set_attr("bandRow", "1");
    let mut style_id = XmlElement::new("a:tableStyleId");
    style_id.text = "{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}".to_string();
    tbl_pr.add_child(style_id);
    tbl.add_child(tbl_pr);

    let mut tbl_grid = XmlElement::new("a:tblGrid");
    for col_index in 0..col_count {
        let mut grid_col = XmlElement::new("a:gridCol");
        let width = options
            .column_widths
            .as_ref()
            .and_then(|widths| widths.get(col_index))
            .copied()
            .unwrap_or(grid_w);
        grid_col.set_attr("w", &width.to_string());
        tbl_grid.add_child(grid_col);
    }
    tbl.add_child(tbl_grid);

    for (row_index, row) in rows.iter().enumerate() {
        let mut tr = XmlElement::new("a:tr");
        tr.set_attr("h", "370840");
        for cell in row {
            let mut p = XmlElement::new("a:p");
            if let Some(align) = options.cell_align.as_ref() {
                pptx_content::set_paragraph_align(&mut p, align.as_str());
            }
            let mut r = XmlElement::new("a:r");
            let mut r_pr = XmlElement::new("a:rPr");
            r_pr.set_attr("lang", "en-US");
            if options.emphasize_header && row_index == 0 {
                r_pr.set_attr("b", "1");
            }
            r.add_child(r_pr);
            let mut t = XmlElement::new("a:t");
            t.text = cell.clone();
            r.add_child(t);
            p.add_child(r);

            let mut tc = XmlElement::new("a:tc");
            let mut tx_body = XmlElement::new("a:txBody");
            tx_body.add_child(XmlElement::new("a:bodyPr"));
            tx_body.add_child(XmlElement::new("a:lstStyle"));
            tx_body.add_child(p);
            tc.add_child(tx_body);
            tc.add_child(XmlElement::new("a:tcPr"));
            if options.emphasize_header && row_index == 0 {
                pptx_content::set_cell_solid_fill(&mut tc, &options.header_fill);
            }
            if let Some(valign) = options.cell_valign.as_ref() {
                pptx_content::set_cell_anchor(&mut tc, valign.as_str());
            }
            tr.add_child(tc);
        }
        tbl.add_child(tr);
    }

    graphic_data.add_child(tbl);
    graphic.add_child(graphic_data);
    graphic_frame.add_child(graphic);

    graphic_frame
}

// ---- office_insert_image ----

fn edit_pptx_insert_image(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
    working_dir: &Path,
) -> FileEditResult {
    let img_path_str = match op.image_path.as_deref() {
        Some(p) => p,
        None => {
            return pptx_error(
                display_path,
                "office_insert_image",
                "image_path is required for office_insert_image mode",
            )
        }
    };
    let slide_idx = op.slide_index.unwrap_or(0);
    // F-O3: the placement is validated before the package is opened; unset
    // sides keep the fixed former geometry.
    let geometry = match resolve_placement(op.placement.as_ref(), IMAGE_DEFAULT_GEOMETRY) {
        Ok(geometry) => geometry,
        Err(e) => return pptx_error(display_path, "office_insert_image", &e),
    };

    let img_path = match ensure_path_within_working_dir(Path::new(img_path_str), working_dir) {
        Ok(p) => p,
        Err(e) => return pptx_error(display_path, "office_insert_image", &e),
    };
    let img_ext = img_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();

    let content_type = match img_ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "tiff" | "tif" => "image/tiff",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        _ => {
            return pptx_error(
                display_path,
                "office_insert_image",
                &format!("Unsupported image format: {}", img_ext),
            )
        }
    };

    let img_data = match std::fs::read(&img_path) {
        Ok(d) => d,
        Err(e) => {
            return pptx_error(
                display_path,
                "office_insert_image",
                &tool_err!("read image file", e),
            )
        }
    };

    let mut package = match open_pptx(path) {
        Ok(p) => p,
        Err(e) => return pptx_error(display_path, "office_insert_image", &e),
    };
    let slide_count = count_slides(&package);
    if slide_idx >= slide_count {
        return pptx_error(
            display_path,
            "office_insert_image",
            &format!(
                "slide_index {} out of range (0-{})",
                slide_idx,
                slide_count.saturating_sub(1)
            ),
        );
    }

    let original_xml = match get_slide_xml(&package, slide_idx) {
        Ok(xml) => xml,
        Err(e) => return pptx_error(display_path, "office_insert_image", &e),
    };

    let mut root = match ppt_rs::oxml::xmlchemy::XmlParser::parse_str(&original_xml) {
        Ok(r) => r,
        Err(e) => {
            return pptx_error(
                display_path,
                "office_insert_image",
                &tool_err!("parse slide XML", e),
            )
        }
    };

    let mut img_index = 1;
    loop {
        let test_path = format!("ppt/media/image{}.{}", img_index, img_ext);
        if !package.has_part(&test_path) {
            break;
        }
        img_index += 1;
    }
    let media_path = format!("ppt/media/image{}.{}", img_index, img_ext);
    package.add_part(media_path.clone(), img_data);

    if let Some(ct_xml) = package.get_part_string("[Content_Types].xml") {
        let ext_attr = format!("Extension=\"{}\"", img_ext);
        if !ct_xml.contains(&ext_attr) {
            let default_entry = format!(
                "<Default Extension=\"{}\" ContentType=\"{}\"/>",
                img_ext, content_type
            );
            let updated = if let Some(types_end) = ct_xml.find("</Types>") {
                format!(
                    "{}{}{}",
                    &ct_xml[..types_end],
                    default_entry,
                    &ct_xml[types_end..]
                )
            } else {
                ct_xml.to_string()
            };
            package.add_part("[Content_Types].xml".to_string(), updated.into_bytes());
        }
    }

    // The relationship goes into the addressed page's own `.rels` part: page
    // order comes from `p:sldIdLst`, so `slide{index+1}` is wrong as soon as
    // `add_slide` inserted a page mid-deck or `delete_slide` left a gap.
    let slide_part = slide_part_path(&package, slide_idx);
    let rels_path = pptx_package::rels_path_for_part(&slide_part);
    let rel_id = if let Some(rels_xml) = package.get_part_string(&rels_path) {
        let next_id = get_next_rel_id(&rels_xml);
        let new_rel = format!(
            "<Relationship Id=\"{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"../media/image{}.{}\" />",
            next_id, img_index, img_ext
        );
        let updated = if let Some(rels_end) = rels_xml.find("</Relationships>") {
            format!(
                "{}{}{}",
                &rels_xml[..rels_end],
                new_rel,
                &rels_xml[rels_end..]
            )
        } else {
            rels_xml.to_string()
        };
        package.add_part(rels_path, updated.into_bytes());
        next_id
    } else {
        let rel_id = "rId1".to_string();
        let rels_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/image{}.{}"/>
</Relationships>"#,
            rel_id, img_index, img_ext
        );
        package.add_part(rels_path, rels_xml.into_bytes());
        rel_id
    };

    let shape_id = find_max_shape_id(&root);
    let pic = create_image_element(&rel_id, shape_id, geometry);

    if !insert_shape_at_end(&mut root, pic) {
        return pptx_error(
            display_path,
            "office_insert_image",
            "Could not find spTree in slide XML",
        );
    }

    let new_xml = serialize_slide_xml(&root, &original_xml);
    set_slide_xml(&mut package, slide_idx, new_xml);

    // P1-2: the edited page must resolve its references before the write — a
    // dangling image target (or a missing relationship) makes PowerPoint treat
    // the deck as corrupted, so the call fails loudly instead.
    if let Err(e) = pptx_package::validate_references(&package, &slide_part) {
        return pptx_error(display_path, "office_insert_image", &e);
    }

    if let Err(e) = save_pptx(&package, path) {
        return pptx_error(display_path, "office_insert_image", &e);
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some("office_insert_image".to_string()),
        replacements: Some(0),
        lines: None,
        inserted_lines: Some(1),
        deleted_lines: None,
        preview: Some(vec![format!("Inserted image into slide {}.", slide_idx)]),
        total_lines: None,
        created: Some(false),
    }
}

pub(crate) fn get_next_rel_id(rels_xml: &str) -> String {
    let mut max_id = 0;
    let mut pos = 0;
    while let Some(start) = rels_xml[pos..].find("Id=\"") {
        let abs_start = pos + start + 4;
        if let Some(end) = rels_xml[abs_start..].find("\"") {
            let id_str = &rels_xml[abs_start..abs_start + end];
            if let Some(num_str) = id_str.strip_prefix("rId") {
                if let Ok(num) = num_str.parse::<u32>() {
                    if num > max_id {
                        max_id = num;
                    }
                }
            }
            pos = abs_start + end;
        } else {
            break;
        }
    }
    format!("rId{}", max_id + 1)
}

fn create_image_element(
    rel_id: &str,
    shape_id: u32,
    geometry: (u32, u32, u32, u32),
) -> ppt_rs::oxml::xmlchemy::XmlElement {
    use ppt_rs::oxml::xmlchemy::XmlElement;
    let (off_x, off_y, ext_cx, ext_cy) = geometry;
    let mut pic = XmlElement::new("p:pic");

    let mut nv_pic_pr = XmlElement::new("p:nvPicPr");
    let mut c_nv_pr = XmlElement::new("p:cNvPr");
    c_nv_pr.set_attr("id", &shape_id.to_string());
    c_nv_pr.set_attr("name", &format!("Image {}", shape_id));
    nv_pic_pr.add_child(c_nv_pr);
    let mut c_nv_pic_pr = XmlElement::new("p:cNvPicPr");
    let mut pic_locks = XmlElement::new("a:picLocks");
    pic_locks.set_attr("noChangeAspect", "1");
    c_nv_pic_pr.add_child(pic_locks);
    nv_pic_pr.add_child(c_nv_pic_pr);
    nv_pic_pr.add_child(XmlElement::new("p:nvPr"));
    pic.add_child(nv_pic_pr);

    let mut blip_fill = XmlElement::new("p:blipFill");
    let mut blip = XmlElement::new("a:blip");
    blip.set_attr("r:embed", rel_id);
    blip_fill.add_child(blip);
    let mut stretch = XmlElement::new("a:stretch");
    stretch.add_child(XmlElement::new("a:fillRect"));
    blip_fill.add_child(stretch);
    pic.add_child(blip_fill);

    let mut sp_pr = XmlElement::new("p:spPr");
    let mut xfrm = XmlElement::new("a:xfrm");
    let mut off = XmlElement::new("a:off");
    off.set_attr("x", &off_x.to_string());
    off.set_attr("y", &off_y.to_string());
    xfrm.add_child(off);
    let mut ext = XmlElement::new("a:ext");
    ext.set_attr("cx", &ext_cx.to_string());
    ext.set_attr("cy", &ext_cy.to_string());
    xfrm.add_child(ext);
    sp_pr.add_child(xfrm);
    let mut prst_geom = XmlElement::new("a:prstGeom");
    prst_geom.set_attr("prst", "rect");
    prst_geom.add_child(XmlElement::new("a:avLst"));
    sp_pr.add_child(prst_geom);
    pic.add_child(sp_pr);

    pic
}

// ============================================================================
// fullfix RUN-2A regression tests (D04/D12/D21)
// ============================================================================

#[cfg(test)]
mod fullfix2a_tests {
    use super::*;

    fn params(operation: &str, path: &Path) -> OfficeParams {
        serde_json::from_value(serde_json::json!({
            "operation": operation,
            "path": path.to_string_lossy(),
        }))
        .expect("params")
    }

    fn entry(path: &Path, name: &str) -> Option<String> {
        let data = std::fs::read(path).expect("read package");
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).expect("zip");
        let mut file = archive.by_name(name).ok()?;
        let mut text = String::new();
        std::io::Read::read_to_string(&mut file, &mut text).expect("read entry");
        Some(text)
    }

    fn slide_count(path: &Path) -> usize {
        let data = std::fs::read(path).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
        (0..archive.len())
            .filter(|index| {
                archive
                    .by_index(*index)
                    .map(|entry| {
                        let name = entry.name().to_string();
                        name.starts_with("ppt/slides/slide") && name.ends_with(".xml")
                    })
                    .unwrap_or(false)
            })
            .count()
    }

    /// A two-slide deck whose first page carries a 2x2 table (D21 fixture).
    fn deck_with_table(path: &Path, working_dir: &Path) {
        let elements: Vec<crate::mcp::tools::office::SlideElement> =
            serde_json::from_str(r#"[{"type":"table","rows":[["a","b"],["c","d"]]}]"#)
                .expect("table element");
        let (slide, plan) = pptx_content::apply_elements(
            ppt_rs::SlideContent::new("With table"),
            Some(&elements),
            0,
            working_dir,
        )
        .expect("map table");
        let bytes = ppt_rs::Presentation::with_title("Deck")
            .add_slide(slide)
            .add_slide(ppt_rs::SlideContent::new("Second"))
            .build()
            .expect("build deck");
        pptx_content::write_pptx_deck(path, &bytes, &[plan, None]).expect("write deck");
    }

    #[test]
    fn d21_delete_element_type_table_keeps_the_slide() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("d21.pptx");
        deck_with_table(&path, dir.path());
        assert_eq!(slide_count(&path), 2);
        assert!(
            entry(&path, "ppt/slides/slide1.xml")
                .unwrap()
                .contains("<a:tbl"),
            "fixture must carry a table"
        );

        let mut op = params("delete", &path);
        op.slide_index = Some(0);
        op.element_type = Some("table".to_string());
        let result = edit_pptx_complex(&path, &op, "office_delete", dir.path());
        assert!(result.success, "{result:?}");

        assert_eq!(slide_count(&path), 2, "the slide itself must survive");
        let slide = entry(&path, "ppt/slides/slide1.xml").expect("slide1");
        assert!(!slide.contains("<a:tbl"), "{slide}");
        assert!(slide.contains("With table"), "{slide}");
    }

    #[test]
    fn d21_delete_element_type_table_without_a_table_fails_loudly() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("d21b.pptx");
        let bytes = ppt_rs::Presentation::with_title("Deck")
            .add_slide(ppt_rs::SlideContent::new("Plain"))
            .build()
            .expect("build deck");
        std::fs::write(&path, bytes).unwrap();
        let before = std::fs::read(&path).unwrap();

        let mut op = params("delete", &path);
        op.slide_index = Some(0);
        op.element_type = Some("table".to_string());
        let result = edit_pptx_complex(&path, &op, "office_delete", dir.path());
        assert!(!result.success, "{result:?}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "no write on failure");
    }

    #[test]
    fn d17_pptx_cell_header_fill_is_rejected_not_ignored() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("d17.pptx");
        deck_with_table(&path, dir.path());
        let before = std::fs::read(&path).unwrap();

        // D17: in cell mode `header_fill` can only reach row 0, so a cell in
        // another row used to see the option silently dropped.
        let mut op = params("format", &path);
        op.slide_index = Some(0);
        op.table_index = Some(0);
        op.row_index = Some(1);
        op.col_index = Some(1);
        op.format_options = Some(
            serde_json::from_value(serde_json::json!({
                "target": "table",
                "table": {"header_fill": "808080", "cell_fill": "FFFF00"}
            }))
            .expect("format options"),
        );
        let result = edit_pptx_complex(&path, &op, "office_format", dir.path());
        assert!(!result.success, "{result:?}");
        let error = result.error.clone().unwrap_or_default();
        assert!(error.contains("header_fill"), "{error}");
        assert!(error.contains("row 0"), "{error}");

        // The whole-table form (no cell address) still accepts it.
        let mut whole = params("format", &path);
        whole.slide_index = Some(0);
        whole.table_index = Some(0);
        whole.format_options = Some(
            serde_json::from_value(serde_json::json!({
                "target": "table",
                "table": {"header_fill": "808080"}
            }))
            .expect("format options"),
        );
        let result = edit_pptx_complex(&path, &whole, "office_format", dir.path());
        assert!(result.success, "{result:?}");
        assert!(
            entry(&path, "ppt/slides/slide1.xml")
                .unwrap()
                .contains("808080"),
            "the table form must still write the header fill"
        );
        assert_ne!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn d04_d12_add_slide_writes_title_content_and_placeholders() {        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("d04.pptx");
        let bytes = ppt_rs::Presentation::with_title("Deck")
            .add_slide(ppt_rs::SlideContent::new("First"))
            .build()
            .expect("build deck");
        std::fs::write(&path, bytes).unwrap();

        let content = vec!["Added bullet".to_string()];
        let request = pptx_package::AddSlideRequest {
            slide_index: None,
            layout: Some("titleAndContent"),
            elements: None,
            title: Some("Added slide title"),
            content: Some(&content),
            source_slide_index: None,
            notes: None,
        };
        let outcome = pptx_package::add_slide(&path, &request, dir.path()).expect("add slide");
        assert_eq!(outcome.slide_index, 1);

        let slide = entry(&path, &outcome.slide_part).expect("new slide");
        assert!(slide.contains("Added slide title"), "{slide}");
        assert!(slide.contains("Added bullet"), "{slide}");
        // D12: the generator's own shapes carry their layout placeholder.
        assert!(slide.contains("<p:ph type=\"title\""), "{slide}");
        assert!(slide.contains("type=\"body\""), "{slide}");
    }
}
