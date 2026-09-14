//! PPTX package-level write path for `operation="add_slide"`,
//! `"move_slide"` and `"set_notes"` (fix2-office batch 5: F-P3/F-P4/F-P5;
//! plan §5.6).
//!
//! The module **never rebuilds** the presentation. `ppt_rs::oxml::editor`'s
//! remove/insert/reorder/update family rewrites `ppt/presentation.xml`
//! (hard-coded slide size, dropped `defaultTextStyle`/`embeddedFontLst`/…)
//! and rebuilds `[Content_Types].xml` (dropping the notes/tags/custom
//! overrides), so every package is edited incrementally instead:
//!
//! | step | action |
//! |------|--------|
//! | 1 | generate the new slide in a throwaway single-slide deck (`ppt-rs` builder plus the batch-4 element mapping and post-processing; round 6 batch 1 rewrites the chart parts and their embedded workbooks **inside that temp deck**, before the transfer plan is built) |
//! | 2 | open the target deck and read the page list from `p:sldIdLst` |
//! | 3 | compute collision-free names: slide part number = existing maximum + 1, relationship id = maximum + 1, `p:sldId/@id` = maximum + 1 |
//! | 4 | write the slide part and its relationship part |
//! | 5 | three string-level insertions only: `p:sldIdLst`, `ppt/_rels/presentation.xml.rels`, `[Content_Types].xml` |
//! | 6 | one atomic write (temp file + rename, the `edit_pptx` convention) |
//!
//! Every other part keeps its exact bytes (`Package::save` writes the part map
//! verbatim); the invariant is asserted by the fixture × operation test matrix
//! below (`part name → digest` diff).
//!
//! Media transfer (batch 5b): a generated slide that carries images or charts
//! drags a closure of package parts behind it (`ppt/media/*`, `ppt/charts/*`
//! plus their relationship parts and the embedded workbooks under
//! `ppt/embeddings/*`). The transfer list is **enumerated from the slide's
//! relationship table** — never guessed (R-14): every non-layout, non-external
//! relationship is resolved, each target part is copied under a collision-free
//! name (`max + 1` per family, existing parts are never overwritten), nested
//! relationship parts are rewritten to the new names, and `[Content_Types].xml`
//! gains the matching `Default`/`Override` entries. Before the package is
//! saved, every `r:embed`/`r:link`/`r:id` of the new slide (and of every
//! transferred part) must resolve to an existing relationship and part, or the
//! call fails with nothing written.
//!
//! Boundaries of this batch, made loud instead of silent:
//!
//! * `source_slide_index` copies a slide **of the same deck**, so its
//!   relationship targets keep resolving without any transfer; its
//!   `notesSlide` relationship is dropped (a notes part belongs to exactly one
//!   slide) and its other relationships are copied verbatim;
//! * `move_slide` reorders `p:sldId` elements only — part names, relationship
//!   parts and content types stay byte-identical (OOXML page order lives in
//!   `p:sldIdLst`). Note that `ppt_rs::oxml::presentation::PresentationReader`
//!   (the read face) sorts slides by relationship id instead, so after a
//!   mid-deck insert or a move its order differs from the real page order;
//!   PowerPoint follows `p:sldIdLst`. Recorded as a read-face follow-up.
//! * writing notes into a deck that has no notes master adds one
//!   (`notesMaster1.xml` + its rels against the deck's own theme +
//!   `p:notesMasterIdLst` + the relationship), and clearing notes removes the
//!   notes part, its relationship and its content-type override.

use super::edit_pptx::{get_next_rel_id, open_pptx, save_pptx, serialize_slide_xml};
use super::pptx_content::{self, SlideElement};
use crate::tool_err;
use ppt_rs::opc::Package;
use ppt_rs::oxml::xmlchemy::{XmlElement, XmlParser};
use ppt_rs::{Presentation, SlideContent, SlideLayout};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::path::Path;

const PRESENTATION_PART: &str = "ppt/presentation.xml";
const PRESENTATION_RELS: &str = "ppt/_rels/presentation.xml.rels";
const CONTENT_TYPES_PART: &str = "[Content_Types].xml";
const RELATIONSHIP_PREFIX: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const SLIDE_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.slide+xml";
const NOTES_SLIDE_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml";
const NOTES_MASTER_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.notesMaster+xml";
/// `p:sldId/@id` values start at 256 in files written by PowerPoint.
const MIN_SLD_ID: u32 = 256;

// ============================================================================
// Public API
// ============================================================================

/// The operation-scoped subset of `OfficeParams` consumed by [`add_slide`].
pub(crate) struct AddSlideRequest<'a> {
    /// Insertion position (0-based); the new slide ends up at this index.
    /// `None` appends after the last page.
    pub slide_index: Option<usize>,
    /// Layout of a newly built slide (default `titleAndContent`).
    pub layout: Option<&'a str>,
    /// Elements of a newly built slide (empty = a blank slide).
    pub elements: Option<&'a [SlideElement]>,
    /// Title of a newly built slide (D04): written into the layout's title
    /// placeholder; empty/absent leaves the placeholder empty.
    pub title: Option<&'a str>,
    /// Bullet points of a newly built slide (D04).
    pub content: Option<&'a [String]>,
    /// Copy this page of the same deck instead of building a new slide.
    pub source_slide_index: Option<usize>,
    /// Speaker notes of the new slide (empty/absent = none).
    pub notes: Option<&'a str>,
}

/// What one `add_slide` call produced.
#[derive(Debug)]
pub(crate) struct AddSlideOutcome {
    /// Position (0-based) the slide was inserted at.
    pub slide_index: usize,
    /// Part name of the new slide (`ppt/slides/slideN.xml`).
    pub slide_part: String,
    /// Notes part written for the new slide, if notes were requested.
    pub notes_part: Option<String>,
    /// Package parts carried over from the generation step (the media/chart
    /// closure of batch 5b; 0 for a plain slide or a copied page).
    pub transferred_parts: usize,
}

/// What one `set_notes` call produced.
#[derive(Debug)]
pub(crate) struct NotesOutcome {
    /// Part name of the notes slide this call acted on, when one exists.
    pub notes_part: Option<String>,
    /// A new notes part was created.
    pub created: bool,
    /// An existing notes part was updated.
    pub updated: bool,
    /// Notes were cleared (the notes part was removed).
    pub cleared: bool,
    /// The deck had no notes master and one was added.
    pub master_added: bool,
}

/// What one `move_slide` call produced.
#[derive(Debug)]
pub(crate) struct MoveOutcome {
    /// `false` when source and target position already matched (no write).
    pub moved: bool,
    /// Page count of the deck.
    pub slide_count: usize,
}

/// Adds one slide to an existing deck (`operation="add_slide"`).
pub(crate) fn add_slide(
    path: &Path,
    request: &AddSlideRequest<'_>,
    working_dir: &Path,
) -> Result<AddSlideOutcome, String> {
    let mut package = open_pptx(path)?;
    let presentation = presentation_xml(&package)?;
    let ids = parse_sld_ids(&presentation)?;
    let page_count = ids.len();
    let position = request.slide_index.unwrap_or(page_count);
    if position > page_count {
        return Err(format!(
            "slide_index {} is out of range for insertion into a {}-slide deck (0-{}).",
            position, page_count, page_count
        ));
    }

    let (new_slide, transfers) = match request.source_slide_index {
        Some(source) => {
            if request
                .elements
                .is_some_and(|elements| !elements.is_empty())
                || request.layout.is_some()
                || request.title.is_some()
                || request.content.is_some()
            {
                return Err(
                    "source_slide_index cannot be combined with elements/layout/title/content: the copied slide keeps its own content."
                        .to_string(),
                );
            }
            (copy_slide(&package, source, page_count)?, Vec::new())
        }
        None => {
            let generated = generate_slide(request, working_dir)?;
            let reference = reference_slide_part(&package, position, page_count);
            let layout_part = match generated.deferred_layout.as_deref() {
                // F-P12: a name that is not a crate preset is matched against
                // the target deck's own layouts (unknown names list them).
                Some(name) => resolve_deck_layout(&package, name)?,
                None => {
                    resolve_layout_target(&package, &generated.layout_part, reference.as_deref())?
                }
            };
            let slide_part = next_slide_part(&package);
            // The transfer plan names its destinations against the **target**
            // deck, so pre-existing media/chart parts are never overwritten.
            let transfers =
                plan_transfers(&generated.temporary, &package, &generated.relationships)?;
            let destinations: BTreeMap<String, String> = transfers
                .iter()
                .map(|part| (part.source.clone(), part.destination.clone()))
                .collect();
            let entries = slide_relationship_entries(
                &generated.relationships,
                &destinations,
                &slide_part,
                &layout_part,
            )?;
            (
                NewSlide {
                    xml: generated.xml,
                    rels: rels_document(&entries),
                },
                transfers,
            )
        }
    };

    let slide_part = next_slide_part(&package);
    let slide_rels_part = rels_path_for_part(&slide_part);

    let rels_xml = presentation_rels(&package)?;
    let rel_id = get_next_rel_id(&rels_xml);
    let slide_target = relative_target(PRESENTATION_PART, &slide_part)
        .ok_or_else(|| "could not express the slide target as a relative path".to_string())?;
    let rels_updated = insert_relationship_line(
        &rels_xml,
        &format!(
            r#"<Relationship Id="{rel_id}" Type="{RELATIONSHIP_PREFIX}/slide" Target="{slide_target}"/>"#
        ),
    )?;

    let sld_id = next_sld_id(&ids);
    let presentation_updated = insert_sld_id(
        &presentation,
        position,
        &format!(r#"<p:sldId id="{sld_id}" r:id="{rel_id}"/>"#),
    )?;

    package.add_part(slide_part.clone(), new_slide.xml.into_bytes());
    package.add_part(slide_rels_part, new_slide.rels.into_bytes());
    for transfer in &transfers {
        package.add_part(transfer.destination.clone(), transfer.bytes.clone());
    }
    package.add_part(PRESENTATION_RELS.to_string(), rels_updated.into_bytes());
    package.add_part(
        PRESENTATION_PART.to_string(),
        presentation_updated.into_bytes(),
    );

    // Content types: register every transferred part (media extensions once,
    // charts and embedded workbooks per part), then the slide itself.
    let mut content_types_xml = content_types(&package)?;
    for transfer in &transfers {
        content_types_xml = match &transfer.registration {
            ContentTypeRegistration::Default {
                extension,
                content_type,
            } => insert_content_type_default(&content_types_xml, extension, content_type)?,
            ContentTypeRegistration::Override { part, content_type } => {
                insert_content_type_override(&content_types_xml, part, content_type)?
            }
            ContentTypeRegistration::None => continue,
        };
    }
    let content_types_xml =
        insert_content_type_override(&content_types_xml, &slide_part, SLIDE_CONTENT_TYPE)?;
    package.add_part(
        CONTENT_TYPES_PART.to_string(),
        content_types_xml.into_bytes(),
    );

    // R-14 assertion: the new slide and every transferred part must resolve
    // their references before the package may be written.
    validate_references(&package, &slide_part)?;
    for transfer in &transfers {
        if !transfer.destination.ends_with(".rels") {
            validate_references(&package, &transfer.destination)?;
        }
    }

    let notes_part = match non_empty(request.notes) {
        Some(notes) => match apply_notes(&mut package, &slide_part, notes)? {
            NotesAction::Created { part, .. } => Some(part),
            _ => None,
        },
        None => None,
    };

    save_pptx(&package, path)?;
    Ok(AddSlideOutcome {
        slide_index: position,
        slide_part,
        notes_part,
        transferred_parts: transfers.len(),
    })
}

/// Moves the page at `from` to position `to` (`operation="move_slide"`).
///
/// Only the `p:sldId` elements inside `p:sldIdLst` are reordered; every other
/// byte of the package is preserved.
pub(crate) fn move_slide(path: &Path, from: usize, to: usize) -> Result<MoveOutcome, String> {
    let mut package = open_pptx(path)?;
    let presentation = presentation_xml(&package)?;
    let ids = parse_sld_ids(&presentation)?;
    let count = ids.len();
    if count == 0 {
        return Err("the deck has no slides to move.".to_string());
    }
    if from >= count {
        return Err(format!(
            "slide_index {} is out of range (0-{}).",
            from,
            count.saturating_sub(1)
        ));
    }
    if to >= count {
        return Err(format!(
            "to_index {} is out of range (0-{}).",
            to,
            count.saturating_sub(1)
        ));
    }
    if from == to {
        return Ok(MoveOutcome {
            moved: false,
            slide_count: count,
        });
    }
    let updated = reorder_sld_ids(&presentation, from, to)?;
    package.add_part(PRESENTATION_PART.to_string(), updated.into_bytes());
    save_pptx(&package, path)?;
    Ok(MoveOutcome {
        moved: true,
        slide_count: count,
    })
}

/// Writes (`notes` non-empty) or clears (`notes` empty) the speaker notes of
/// one page (`operation="set_notes"`).
pub(crate) fn set_notes(
    path: &Path,
    slide_index: usize,
    notes: &str,
) -> Result<NotesOutcome, String> {
    let mut package = open_pptx(path)?;
    let presentation = presentation_xml(&package)?;
    let ids = parse_sld_ids(&presentation)?;
    if slide_index >= ids.len() {
        return Err(format!(
            "slide_index {} is out of range (0-{}).",
            slide_index,
            ids.len().saturating_sub(1)
        ));
    }
    let slide_part = slide_part_paths(&package)
        .and_then(|paths| paths.get(slide_index).cloned())
        .ok_or_else(|| {
            format!(
                "could not resolve the part of page {} from p:sldIdLst and {}.",
                slide_index, PRESENTATION_RELS
            )
        })?;

    let action = apply_notes(&mut package, &slide_part, notes)?;
    let outcome = match action {
        NotesAction::Unchanged => NotesOutcome {
            notes_part: None,
            created: false,
            updated: false,
            cleared: false,
            master_added: false,
        },
        NotesAction::Created { part, master_added } => NotesOutcome {
            notes_part: Some(part),
            created: true,
            updated: false,
            cleared: false,
            master_added,
        },
        NotesAction::Updated { part } => NotesOutcome {
            notes_part: Some(part),
            created: false,
            updated: true,
            cleared: false,
            master_added: false,
        },
        NotesAction::Cleared { part } => NotesOutcome {
            notes_part: Some(part),
            created: false,
            updated: false,
            cleared: true,
            master_added: false,
        },
    };
    if outcome.created || outcome.updated || outcome.cleared {
        save_pptx(&package, path)?;
    }
    Ok(outcome)
}

/// What one `delete_slide` call produced.
#[derive(Debug)]
pub(crate) struct DeleteSlideOutcome {
    /// Part that was removed (`ppt/slides/slideN.xml`).
    pub slide_part: String,
    /// Notes part removed with it, when it became an orphan.
    pub notes_part: Option<String>,
}

/// Deletes the page at `slide_index` (`operation="delete_slide"`).
///
/// The page is addressed through `p:sldIdLst` (the authoritative page order),
/// so decks edited by [`add_slide`] / [`move_slide`] stay editable: the page's
/// slide part, its relationship part, its `p:sldId` entry, its presentation
/// relationship and its content-type override are removed **in place** — slide
/// parts are never renumbered and every other byte of the package is
/// preserved (the same rule the incremental write paths follow). A notes part
/// owned by the page is removed once no other slide references it. Before the
/// package is written, the registration files are validated; on any error
/// nothing is written.
pub(crate) fn delete_slide(path: &Path, slide_index: usize) -> Result<DeleteSlideOutcome, String> {
    let mut package = open_pptx(path)?;
    let presentation = presentation_xml(&package)?;
    let ids = parse_sld_ids(&presentation)?;
    if slide_index >= ids.len() {
        return Err(format!(
            "slide_index {} is out of range (0-{}).",
            slide_index,
            ids.len().saturating_sub(1)
        ));
    }
    let slide_part = slide_part_paths(&package)
        .and_then(|paths| paths.get(slide_index).cloned())
        .ok_or_else(|| {
            format!(
                "cannot delete page {}: its part does not resolve from p:sldIdLst and {} (missing relationship or part); nothing was written.",
                slide_index, PRESENTATION_RELS
            )
        })?;
    let rel_id = ids[slide_index].r_id.clone();

    // The notes part hangs off the deleted page's own relationship part, so it
    // becomes an orphan with it — unless a (malformed) deck shares the notes
    // part with another page, in which case it stays untouched.
    let notes_part = package
        .get_part_string(&rels_path_for_part(&slide_part))
        .and_then(|rels| find_relationship(&rels, "/notesSlide"))
        .and_then(|relationship| resolve_target(&slide_part, &relationship.target));
    let mut removed_notes = None;
    if let Some(notes) = notes_part.as_deref() {
        if !notes_shared_with_another_slide(&package, &slide_part, notes) {
            remove_notes_part(&mut package, &slide_part, notes)?;
            removed_notes = Some(notes.to_string());
        }
    }

    package.remove_part(&slide_part);
    package.remove_part(&rels_path_for_part(&slide_part));

    let types = content_types(&package)?;
    let updated = remove_content_type_override(&types, &slide_part);
    if updated != types {
        package.add_part(CONTENT_TYPES_PART.to_string(), updated.into_bytes());
    }

    let presentation = remove_sld_id(&presentation, slide_index)?;
    package.add_part(PRESENTATION_PART.to_string(), presentation.into_bytes());

    let rels = presentation_rels(&package)?;
    let rels = remove_relationship_by_id(&rels, &rel_id)?.ok_or_else(|| {
        format!(
            "the relationship '{}' of the deleted page is not defined in {}; nothing was written.",
            rel_id, PRESENTATION_RELS
        )
    })?;
    package.add_part(PRESENTATION_RELS.to_string(), rels.into_bytes());

    // Postconditions (the same class of checks the incremental write paths
    // run before saving): the registration files must describe the same page
    // set, or nothing is written.
    validate_references(&package, PRESENTATION_PART)?;
    validate_slide_relationships(&package)?;

    save_pptx(&package, path)?;
    Ok(DeleteSlideOutcome {
        slide_part,
        notes_part: removed_notes,
    })
}

// ============================================================================
// Package / XML access
// ============================================================================

fn presentation_xml(package: &Package) -> Result<String, String> {
    package
        .get_part_string(PRESENTATION_PART)
        .ok_or_else(|| format!("'{}' is missing from the PPTX package.", PRESENTATION_PART))
}

fn presentation_rels(package: &Package) -> Result<String, String> {
    package
        .get_part_string(PRESENTATION_RELS)
        .ok_or_else(|| format!("'{}' is missing from the PPTX package.", PRESENTATION_RELS))
}

fn content_types(package: &Package) -> Result<String, String> {
    package
        .get_part_string(CONTENT_TYPES_PART)
        .ok_or_else(|| format!("'{}' is missing from the PPTX package.", CONTENT_TYPES_PART))
}

/// One `p:sldId` element of `p:sldIdLst`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SldId {
    /// `p:sldId/@id` (kept as text: no assumption about the numbering base).
    id: String,
    /// `p:sldId/@r:id`, the relationship id of the slide part.
    r_id: String,
}

/// One `<Relationship …>` element of a `.rels` part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Relationship {
    pub(crate) id: String,
    pub(crate) rel_type: String,
    pub(crate) target: String,
    /// `TargetMode="External"` relationships point outside the package and are
    /// carried over verbatim instead of being transferred.
    pub(crate) target_mode: Option<String>,
}

/// `rsplit`-free OPC path resolution: joins `target` against the directory of
/// `base_part` and normalizes `.`/`..` segments (`/`-rooted targets are
/// absolute part names).
pub(crate) fn resolve_target(base_part: &str, target: &str) -> Option<String> {
    let target = target.trim();
    if target.is_empty() {
        return None;
    }
    if let Some(absolute) = target.strip_prefix('/') {
        return Some(normalize_part(absolute));
    }
    let directory = base_part.rsplit_once('/').map(|(dir, _)| dir);
    let joined = match directory {
        Some("") | None => target.to_string(),
        Some(dir) => format!("{dir}/{target}"),
    };
    Some(normalize_part(&joined))
}

fn normalize_part(path: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    segments.join("/")
}

/// Relative target that navigates from `base_part` to `target_part`
/// (the inverse of [`resolve_target`] for parts of one package).
fn relative_target(base_part: &str, target_part: &str) -> Option<String> {
    let base: Vec<&str> = base_part.split('/').collect();
    let target: Vec<&str> = target_part.split('/').collect();
    if base.len() < 2 || target.is_empty() {
        return None;
    }
    let directory = &base[..base.len() - 1];
    let common = directory
        .iter()
        .zip(target.iter())
        .take_while(|(left, right)| left == right)
        .count();
    let mut out = "../".repeat(directory.len() - common);
    out.push_str(&target[common..].join("/"));
    Some(out)
}

/// `ppt/slides/slide1.xml` → `ppt/slides/_rels/slide1.xml.rels`.
pub(crate) fn rels_path_for_part(part: &str) -> String {
    match part.rsplit_once('/') {
        Some((directory, file)) => format!("{directory}/_rels/{file}.rels"),
        None => format!("_rels/{part}.rels"),
    }
}

/// The value of one attribute (` name="value"`), avoiding suffix matches such
/// as `id=` hitting `r:id=`.
fn attr_value(element: &str, name: &str) -> Option<String> {
    let needle = format!(" {name}=\"");
    let start = element.find(&needle)? + needle.len();
    let end = element[start..].find('"')? + start;
    Some(element[start..end].to_string())
}

/// `<Relationship …/>` elements of a `.rels` part (`<Relationships>` itself is
/// not matched).
pub(crate) fn relationships(rels_xml: &str) -> Vec<Relationship> {
    const OPEN: &str = "<Relationship";
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(offset) = rels_xml[pos..].find(OPEN) {
        let start = pos + offset;
        let after = start + OPEN.len();
        if !rels_xml[after..].starts_with(|c: char| c.is_whitespace()) {
            pos = after;
            continue;
        }
        let Some(end) = rels_xml[start..].find("/>").map(|i| start + i + 2) else {
            break;
        };
        let text = &rels_xml[start..end];
        if let (Some(id), Some(rel_type), Some(target)) = (
            attr_value(text, "Id"),
            attr_value(text, "Type"),
            attr_value(text, "Target"),
        ) {
            out.push(Relationship {
                id,
                rel_type,
                target,
                target_mode: attr_value(text, "TargetMode"),
            });
        }
        pos = end;
    }
    out
}

fn find_relationship(rels_xml: &str, type_suffix: &str) -> Option<Relationship> {
    relationships(rels_xml)
        .into_iter()
        .find(|relationship| relationship.rel_type.ends_with(type_suffix))
}

/// Builds a complete `.rels` document from `<Relationship …/>` lines.
pub(crate) fn rels_document(entries: &[String]) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
    );
    for entry in entries {
        xml.push('\n');
        xml.push_str(entry);
    }
    xml.push_str("\n</Relationships>");
    xml
}

/// Removes the relationship with `id` (F-P10 hyperlink cleanup); `None` when
/// the document holds no such relationship.
pub(crate) fn remove_relationship_by_id(
    rels_xml: &str,
    id: &str,
) -> Result<Option<String>, String> {
    remove_relationship_element(rels_xml, |relationship| relationship.id == id)
}

/// Page-ordered slide part names, resolved through `p:sldIdLst` and
/// `ppt/_rels/presentation.xml.rels` (the authoritative page order).
///
/// Returns `None` when the deck has no readable `p:sldIdLst`, when a
/// relationship is missing, or when a target part does not exist — callers
/// then fall back to the historical `slide{index+1}.xml` assumption.
pub(crate) fn slide_part_paths(package: &Package) -> Option<Vec<String>> {
    let presentation = package.get_part_string(PRESENTATION_PART)?;
    let rels = package.get_part_string(PRESENTATION_RELS)?;
    let ids = parse_sld_ids(&presentation).ok()?;
    let relationships = relationships(&rels);
    let mut paths = Vec::with_capacity(ids.len());
    for entry in &ids {
        let relationship = relationships
            .iter()
            .find(|relationship| relationship.id == entry.r_id)?;
        let path = resolve_target(PRESENTATION_PART, &relationship.target)?;
        if !package.has_part(&path) {
            return None;
        }
        paths.push(path);
    }
    Some(paths)
}

/// `(number, part name)` pairs under `directory` whose file name is
/// `prefix{number}{suffix}` (relationship parts and subdirectories skipped),
/// sorted by number.
fn numbered_parts(
    package: &Package,
    directory: &str,
    prefix: &str,
    suffix: &str,
) -> Vec<(usize, String)> {
    let needle = format!("{directory}/");
    let mut parts: Vec<(usize, String)> = Vec::new();
    for part in package.part_paths() {
        let Some(rest) = part.strip_prefix(&needle) else {
            continue;
        };
        if rest.contains('/') {
            continue;
        }
        let Some(stem) = rest.strip_suffix(suffix) else {
            continue;
        };
        let Some(number) = stem
            .strip_prefix(prefix)
            .and_then(|n| n.parse::<usize>().ok())
        else {
            continue;
        };
        parts.push((number, part.to_string()));
    }
    parts.sort();
    parts
}

/// First free part number in `directory` (`max + 1`; gaps are never reused).
fn next_part_number(package: &Package, directory: &str, prefix: &str, suffix: &str) -> usize {
    numbered_parts(package, directory, prefix, suffix)
        .last()
        .map(|(number, _)| number + 1)
        .unwrap_or(1)
}

/// First free slide part (`ppt/slides/slideN.xml`).
fn next_slide_part(package: &Package) -> String {
    let number = next_part_number(package, "ppt/slides", "slide", ".xml");
    format!("ppt/slides/slide{number}.xml")
}

/// Part of the page at `position`, falling back to the last page when the new
/// slide is appended (used as the layout reference).
fn reference_slide_part(package: &Package, position: usize, page_count: usize) -> Option<String> {
    if page_count == 0 {
        return None;
    }
    let index = position.min(page_count - 1);
    slide_part_paths(package)?.get(index).cloned()
}

/// Next free `p:sldId/@id` (maximum + 1, never below 256).
fn next_sld_id(ids: &[SldId]) -> u32 {
    let current = ids
        .iter()
        .filter_map(|entry| entry.id.parse::<u32>().ok())
        .max()
        .unwrap_or(MIN_SLD_ID - 1);
    current.saturating_add(1).max(MIN_SLD_ID)
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

// ============================================================================
// String-level package edits (the only places existing bytes may move)
// ============================================================================

/// Byte offset of the start of the line that contains `pos`.
fn line_start(xml: &str, pos: usize) -> usize {
    xml[..pos].rfind('\n').map(|index| index + 1).unwrap_or(0)
}

/// Indentation of the line that contains `pos`, when only whitespace precedes
/// `pos` on that line.
fn line_indent(xml: &str, pos: usize) -> Option<String> {
    let start = line_start(xml, pos);
    let before = &xml[start..pos];
    if before.chars().all(|c| c == ' ' || c == '\t') {
        Some(before.to_string())
    } else {
        None
    }
}

/// Inserts `entry` on its own line before the line holding `anchor_pos`, using
/// `indent` (defaults to the indentation of the anchor's own line). When the
/// anchor shares its line with other content, `entry` is inserted directly in
/// front of it.
fn insert_line_before(xml: &str, anchor_pos: usize, entry: &str, indent: Option<String>) -> String {
    let start = line_start(xml, anchor_pos);
    let anchor_at_line_start = line_indent(xml, anchor_pos).is_some();
    if !anchor_at_line_start {
        return format!("{}{}{}", &xml[..anchor_pos], entry, &xml[anchor_pos..]);
    }
    let entry_indent = indent
        .or_else(|| line_indent(xml, anchor_pos))
        .unwrap_or_default();
    let mut out = String::with_capacity(xml.len() + entry.len() + 2);
    out.push_str(&xml[..start]);
    out.push_str(&entry_indent);
    out.push_str(entry);
    out.push('\n');
    out.push_str(&xml[start..]);
    out
}

/// Inserts `entry` before `anchor` (e.g. `</Relationships>`), copying the
/// anchor line's indentation.
fn insert_before_tag(xml: &str, anchor: &str, entry: &str) -> Result<String, String> {
    let pos = xml
        .find(anchor)
        .ok_or_else(|| format!("'{}' is missing from the XML part.", anchor))?;
    Ok(insert_line_before(xml, pos, entry, None))
}

/// Appends one `<Relationship …/>` entry to a `.rels` document.
pub(crate) fn insert_relationship_line(rels_xml: &str, entry: &str) -> Result<String, String> {
    insert_before_tag(rels_xml, "</Relationships>", entry)
}

/// Appends one `<Override …/>` entry to `[Content_Types].xml` (idempotent).
fn insert_content_type_override(
    content_types_xml: &str,
    part: &str,
    content_type: &str,
) -> Result<String, String> {
    if content_types_xml.contains(&format!("PartName=\"/{part}\"")) {
        return Ok(content_types_xml.to_string());
    }
    insert_before_tag(
        content_types_xml,
        "</Types>",
        &format!(r#"<Override PartName="/{part}" ContentType="{content_type}"/>"#),
    )
}

/// Appends one `<Default Extension="…" …/>` entry to `[Content_Types].xml`
/// (idempotent per extension).
fn insert_content_type_default(
    content_types_xml: &str,
    extension: &str,
    content_type: &str,
) -> Result<String, String> {
    if content_types_xml.contains(&format!("Extension=\"{extension}\"")) {
        return Ok(content_types_xml.to_string());
    }
    insert_before_tag(
        content_types_xml,
        "</Types>",
        &format!(r#"<Default Extension="{extension}" ContentType="{content_type}"/>"#),
    )
}

/// `p:sldIdLst` bounds plus the spans of its `p:sldId` elements.
struct SldIdList {
    /// Byte offset of `</p:sldIdLst>`.
    close: usize,
    /// `(start, end)` of every `p:sldId` element, in document order.
    spans: Vec<(usize, usize)>,
}

fn parse_sld_id_list(presentation_xml: &str) -> Result<SldIdList, String> {
    let open = presentation_xml
        .find("<p:sldIdLst")
        .ok_or_else(|| "the deck has no <p:sldIdLst> (not a slide presentation).".to_string())?;
    let open_end = presentation_xml[open..]
        .find('>')
        .map(|index| open + index + 1)
        .ok_or_else(|| "malformed <p:sldIdLst> (unterminated open tag).".to_string())?;
    let close = presentation_xml[open_end..]
        .find("</p:sldIdLst>")
        .map(|index| open_end + index)
        .ok_or_else(|| "malformed <p:sldIdLst> (missing closing tag).".to_string())?;

    let mut spans = Vec::new();
    let mut pos = open_end;
    while let Some(offset) = presentation_xml[pos..close].find("<p:sldId") {
        let start = pos + offset;
        let end = presentation_xml[start..]
            .find("/>")
            .map(|index| start + index + 2)
            .ok_or_else(|| "malformed <p:sldId> element (not self-closing).".to_string())?;
        if end > close {
            return Err("malformed <p:sldId> element (crosses </p:sldIdLst>).".to_string());
        }
        spans.push((start, end));
        pos = end;
    }
    Ok(SldIdList { close, spans })
}

/// Every `p:sldId` element of `p:sldIdLst`, in document order.
fn parse_sld_ids(presentation_xml: &str) -> Result<Vec<SldId>, String> {
    let list = parse_sld_id_list(presentation_xml)?;
    let mut ids = Vec::with_capacity(list.spans.len());
    for (start, end) in list.spans {
        let text = &presentation_xml[start..end];
        let id = attr_value(text, "id")
            .ok_or_else(|| "a <p:sldId> element has no 'id' attribute.".to_string())?;
        let r_id = attr_value(text, "r:id")
            .ok_or_else(|| "a <p:sldId> element has no 'r:id' attribute.".to_string())?;
        ids.push(SldId { id, r_id });
    }
    Ok(ids)
}

/// Inserts a `p:sldId` element at `position` (0-based; `position == count`
/// appends).
fn insert_sld_id(presentation_xml: &str, position: usize, entry: &str) -> Result<String, String> {
    let list = parse_sld_id_list(presentation_xml)?;
    if position > list.spans.len() {
        return Err(format!(
            "cannot insert a slide at position {} of a {}-slide list.",
            position,
            list.spans.len()
        ));
    }
    match list.spans.get(position) {
        Some(&(start, _)) => {
            let indent = line_indent(presentation_xml, start);
            Ok(insert_line_before(presentation_xml, start, entry, indent))
        }
        None => {
            let indent = list
                .spans
                .last()
                .and_then(|(start, _)| line_indent(presentation_xml, *start))
                .or_else(|| line_indent(presentation_xml, list.close));
            Ok(insert_line_before(
                presentation_xml,
                list.close,
                entry,
                indent,
            ))
        }
    }
}

/// Reorders the `p:sldId` elements of `p:sldIdLst` (elements only — the
/// surrounding whitespace, every other element and the rest of the file stay
/// byte-identical).
fn reorder_sld_ids(presentation_xml: &str, from: usize, to: usize) -> Result<String, String> {
    let list = parse_sld_id_list(presentation_xml)?;
    let count = list.spans.len();
    if from >= count || to >= count {
        return Err(format!(
            "cannot move slide {} to position {} in a {}-slide deck.",
            from, to, count
        ));
    }
    if from == to {
        return Ok(presentation_xml.to_string());
    }

    let elements: Vec<&str> = list
        .spans
        .iter()
        .map(|(start, end)| &presentation_xml[*start..*end])
        .collect();
    let separators: Vec<&str> = list
        .spans
        .windows(2)
        .map(|pair| &presentation_xml[pair[0].1..pair[1].0])
        .collect();

    let mut order: Vec<usize> = (0..count).collect();
    let moved = order.remove(from);
    order.insert(to, moved);

    let mut out = String::with_capacity(presentation_xml.len());
    out.push_str(&presentation_xml[..list.spans[0].0]);
    for (slot, element_index) in order.iter().enumerate() {
        if slot > 0 {
            out.push_str(separators[slot - 1]);
        }
        out.push_str(elements[*element_index]);
    }
    out.push_str(&presentation_xml[list.spans[count - 1].1..]);
    Ok(out)
}

/// Removes the `p:sldId` element at `position` (the element and — when it sits
/// alone on its line — that line; the `<p:sldIdLst>` container, the other
/// elements and every other byte stay untouched).
fn remove_sld_id(presentation_xml: &str, position: usize) -> Result<String, String> {
    let list = parse_sld_id_list(presentation_xml)?;
    let Some(&(start, end)) = list.spans.get(position) else {
        return Err(format!(
            "cannot remove the p:sldId element at position {} of a {}-slide list.",
            position,
            list.spans.len()
        ));
    };
    let line_start = line_start(presentation_xml, start);
    let remove_from = if presentation_xml[line_start..start].trim().is_empty() {
        line_start
    } else {
        start
    };
    let remove_to = if presentation_xml[remove_from..start].trim().is_empty()
        && presentation_xml[end..].starts_with('\n')
    {
        end + 1
    } else {
        end
    };
    let mut out = String::with_capacity(presentation_xml.len());
    out.push_str(&presentation_xml[..remove_from]);
    out.push_str(&presentation_xml[remove_to..]);
    Ok(out)
}

/// Adds `p:notesMasterIdLst` in front of `p:handoutMasterIdLst`/`p:sldIdLst`
/// (the schema order: slide master list, notes master list, handout master
/// list, slide list).
fn insert_notes_master_id_lst(presentation_xml: &str, entry: &str) -> Result<String, String> {
    if presentation_xml.contains("<p:notesMasterIdLst") {
        return Err(
            "the deck already declares a <p:notesMasterIdLst> but the notes master part is missing; fix the deck first."
                .to_string(),
        );
    }
    let anchor = ["<p:handoutMasterIdLst", "<p:sldIdLst"]
        .iter()
        .filter_map(|tag| presentation_xml.find(tag))
        .min()
        .ok_or_else(|| "the deck has neither <p:sldIdLst> nor a handout list.".to_string())?;
    Ok(insert_line_before(presentation_xml, anchor, entry, None))
}

// ============================================================================
// New slide generation (temp deck → slide part)
// ============================================================================

/// The slide XML generated for a new page, the layout part it references
/// inside the throwaway deck, and the throwaway deck itself (the source of the
/// media-transfer plan, batch 5b).
struct GeneratedSlide {
    xml: String,
    /// Part name (`ppt/slideLayouts/slideLayoutN.xml`) inside the temp deck.
    layout_part: String,
    /// A layout name that is not one of the crate presets and must be
    /// resolved against the target deck's own layouts (F-P12).
    deferred_layout: Option<String>,
    /// The slide's relationship table, rIds preserved (layout retargeting and
    /// media transport are applied when the slide lands in the target deck).
    relationships: Vec<Relationship>,
    /// The throwaway deck the slide was generated in.
    temporary: Package,
}

/// The layout presets the crate itself understands (`parse_layout`). It is the
/// single source of the preset names: the read face's `read_mode=layouts`
/// listing and `parse_layout` both read this table, so a preset added to the
/// crate's [`SlideLayout`] enum cannot drift between them.
const LAYOUT_PRESETS: &[SlideLayout] = &[
    SlideLayout::CenteredTitle,
    SlideLayout::TitleAndContent,
    SlideLayout::TwoColumn,
    SlideLayout::SectionHeader,
    SlideLayout::Blank,
    SlideLayout::TitleOnly,
    SlideLayout::TitleAndBigContent,
];

/// Names of the crate's layout presets, in table order (F-O8 `add_slide.layout`
/// listing; single source: [`LAYOUT_PRESETS`]).
pub(crate) fn layout_preset_names() -> Vec<&'static str> {
    LAYOUT_PRESETS
        .iter()
        .map(|layout| layout.as_str())
        .collect()
}

/// Parses a layout name against the crate's own [`SlideLayout`] table (single
/// source of truth: the crate's `as_str` values).
fn parse_layout(value: &str) -> Result<SlideLayout, String> {
    let key = value.trim().to_ascii_lowercase();
    LAYOUT_PRESETS
        .iter()
        .find(|layout| layout.as_str().to_ascii_lowercase() == key)
        .copied()
        .ok_or_else(|| {
            format!(
                "invalid layout '{value}': use centeredTitle | titleAndContent | twoColumn | sectionHeader | blank | titleOnly | titleAndBigContent."
            )
        })
}

/// Builds the new slide in a throwaway single-slide deck and returns its XML
/// (post-processed), the layout it references and the media-transfer plan for
/// the parts its relationship table pulls in (batch 5b).
///
/// A `layout` naming one of the crate's seven presets is applied during
/// generation; any other name is resolved against the **target deck's** own
/// layouts later (F-P12), so it is carried along in `deferred_layout`.
fn generate_slide(
    request: &AddSlideRequest<'_>,
    working_dir: &Path,
) -> Result<GeneratedSlide, String> {
    // D04: `title`/`content` are real slide content. They used to be dropped
    // silently (they were not part of the request at all), so the new page came
    // out with an empty `<a:t></a:t>` title and no body text.
    let title = request
        .title
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or("");
    let has_title = !title.is_empty();
    let bullets: &[String] = request
        .content
        .filter(|content| !content.is_empty())
        .unwrap_or(&[]);
    let has_content = !bullets.is_empty();
    let mut slide = SlideContent::new(title);
    let mut deferred_layout = None;
    if let Some(layout) = request.layout {
        match parse_layout(layout) {
            Ok(parsed) => slide = slide.with_layout(parsed),
            Err(_) => deferred_layout = Some(layout.to_string()),
        }
    }
    for bullet in bullets {
        slide = slide.add_bullet(bullet);
    }
    let (slide, plan) = pptx_content::apply_elements(slide, request.elements, 0, working_dir)?;

    let bytes = Presentation::with_title("")
        .add_slide(slide)
        .build()
        .map_err(|e| tool_err!("build the temporary single-slide deck", e))?;
    let mut package = Package::open_reader(Cursor::new(bytes))
        .map_err(|e| tool_err!("open the temporary single-slide deck", e))?;

    let mut xml = package
        .get_part_string("ppt/slides/slide1.xml")
        .ok_or_else(|| "the generated deck has no ppt/slides/slide1.xml.".to_string())?;
    let rels = package
        .get_part_string("ppt/slides/_rels/slide1.xml.rels")
        .ok_or_else(|| "the generated slide has no relationship part.".to_string())?;
    let relationships = relationships(&rels);
    let layout = relationships
        .iter()
        .find(|relationship| relationship.rel_type.ends_with("/slideLayout"))
        .ok_or_else(|| "the generated slide has no slide-layout relationship.".to_string())?;
    let layout_part = resolve_target("ppt/slides/slide1.xml", &layout.target)
        .ok_or_else(|| "the generated slide-layout target does not resolve.".to_string())?;

    // R2 (round 6 batch 1): only a plan with slide-level rewriting
    // (text boxes / background) re-serializes `slide1.xml`; a pure chart page
    // keeps the generator's slide bytes. The chart parts of the temporary deck
    // are rewritten in place so `plan_transfers` carries the fixed parts
    // (`ppt/charts/chart1..k.xml` + `ppt/embeddings/*`) into the target deck.
    if let Some(plan) = plan {
        if plan.needs_slide_rewrite() {
            xml = pptx_content::postprocess_slide_xml(&xml, &plan)?;
        }
        if !plan.charts.is_empty() {
            pptx_content::postprocess_chart_parts(&mut package, &plan.charts)?;
        }
    }
    // D12: the crate generator names its title/content shapes "Title" and
    // "Content" but writes an empty `p:nvPr`, so `insert
    // location="placeholder"` cannot address them. Mark the shapes the
    // generator actually filled with their layout placeholders.
    xml = pptx_content::inject_slide_placeholders(&xml, has_title, has_content)?;
    // N02: a layout that renders no title (blank) or no bullets (blank,
    // titleOnly, sectionHeader, centeredTitle) used to drop them silently while
    // the call still answered `success:true`. Nothing has been written at this
    // point, so the refusal leaves the target deck untouched.
    pptx_content::ensure_slide_hosts_title_content(&xml, request.layout, has_title, has_content)?;
    Ok(GeneratedSlide {
        xml,
        layout_part,
        deferred_layout,
        relationships,
        temporary: package,
    })
}

/// N02 (create face): every slide the caller asked for a `title`/`content` on
/// must really carry it in the deck that was just generated.
///
/// `create` builds all pages in one pass, so the check runs on the built parts
/// before the deck reaches the disk: a layout that cannot host the requested
/// value fails the call instead of writing a deck with a silently empty page.
pub(crate) fn ensure_deck_slides_host_title_content(
    bytes: &[u8],
    slides: &[crate::mcp::tools::write::SlideInput],
) -> Result<(), String> {
    let package = Package::open_reader(Cursor::new(bytes.to_vec()))
        .map_err(|e| tool_err!("open the generated deck", e))?;
    let parts = slide_part_paths(&package).unwrap_or_else(|| {
        numbered_parts(&package, "ppt/slides", "slide", ".xml")
            .into_iter()
            .map(|(_, path)| path)
            .collect()
    });
    for (index, slide) in slides.iter().enumerate() {
        let has_title = slide
            .title
            .as_deref()
            .map(str::trim)
            .is_some_and(|title| !title.is_empty());
        let has_content = slide
            .content
            .as_ref()
            .is_some_and(|content| !content.is_empty());
        if !has_title && !has_content {
            continue;
        }
        let Some(part) = parts.get(index) else {
            continue;
        };
        let Some(xml) = package.get_part_string(part) else {
            continue;
        };
        pptx_content::ensure_slide_hosts_title_content(
            &xml,
            slide.layout.as_deref(),
            has_title,
            has_content,
        )?;
    }
    Ok(())
}

// ============================================================================
// Deck layouts (F-P12)
// ============================================================================

/// One layout of the target deck: part name, `p:cSld/@name` and the
/// placeholder types it declares. Public within the crate so
/// `read_mode=layouts` (F-O8) lists exactly the layouts `add_slide.layout`
/// resolves against (single source of truth).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeckLayout {
    pub(crate) part: String,
    pub(crate) name: Option<String>,
    pub(crate) placeholders: Vec<String>,
}

/// Every `ppt/slideLayouts/slideLayoutN.xml` of the deck, lowest number first
/// (parts whose XML does not parse are skipped).
pub(crate) fn deck_layouts(package: &Package) -> Vec<DeckLayout> {
    numbered_parts(package, "ppt/slideLayouts", "slideLayout", ".xml")
        .into_iter()
        .filter_map(|(_, part)| {
            let xml = package.get_part_string(&part)?;
            let root = XmlParser::parse_str(&xml).ok()?;
            let name = root
                .find_descendant("cSld")
                .and_then(|c_sld| c_sld.attr("name"));
            let mut placeholders: Vec<String> = Vec::new();
            for ph in root.find_all_descendants("ph") {
                if let Some(kind) = ph.attr("type") {
                    if !placeholders.iter().any(|seen| seen == kind) {
                        placeholders.push(kind.to_string());
                    }
                }
            }
            Some(DeckLayout {
                part,
                name: name.map(str::to_string),
                placeholders,
            })
        })
        .collect()
}

/// Resolves a `layout` name against the target deck's own layouts (F-P12):
/// the `p:cSld/@name` attribute (case-insensitive) or the layout part file
/// name. Unknown names fail with the full list of what the deck offers.
fn resolve_deck_layout(package: &Package, requested: &str) -> Result<String, String> {
    let layouts = deck_layouts(package);
    let key = requested.trim().to_ascii_lowercase();
    for layout in &layouts {
        if layout
            .name
            .as_deref()
            .is_some_and(|name| name.to_ascii_lowercase() == key)
            || layout.part.to_ascii_lowercase() == key
            || layout
                .part
                .rsplit('/')
                .next()
                .is_some_and(|file| file.to_ascii_lowercase() == key)
        {
            return Ok(layout.part.clone());
        }
    }
    let available = if layouts.is_empty() {
        "<none>".to_string()
    } else {
        layouts
            .iter()
            .map(|layout| {
                let name = layout.name.as_deref().unwrap_or("<unnamed>");
                let placeholders = if layout.placeholders.is_empty() {
                    "no placeholders".to_string()
                } else {
                    format!("ph: {}", layout.placeholders.join(", "))
                };
                format!("{} \"{}\" ({})", layout.part, name, placeholders)
            })
            .collect::<Vec<_>>()
            .join(" | ")
    };
    Err(format!(
        "invalid layout '{requested}': the deck has no such slide layout. Its layouts: {available}. Crate presets: centeredTitle | titleAndContent | twoColumn | sectionHeader | blank | titleOnly | titleAndBigContent."
    ))
}

// ============================================================================
// Media transfer (batch 5b)
// ============================================================================

/// Content types of the media the generator can emit. The exact extension is
/// registered (so a `.jpeg` part gets a `Default` even though the generator
/// itself only declares `jpg`).
const MEDIA_CONTENT_TYPES: [(&str, &str); 4] = [
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
];
const CHART_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
const EMBEDDING_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";

/// One package part carried over from the throwaway deck into the target deck.
#[derive(Debug)]
struct TransferredPart {
    /// Part name inside the throwaway deck.
    source: String,
    /// Collision-free part name in the target deck.
    destination: String,
    /// The part's bytes (relationship parts are rewritten to the new names).
    bytes: Vec<u8>,
    /// Registration the target `[Content_Types].xml` needs for the part.
    registration: ContentTypeRegistration,
}

/// How a transferred part is declared in `[Content_Types].xml`.
#[derive(Debug)]
enum ContentTypeRegistration {
    /// Media extensions (declared once per extension).
    Default {
        extension: String,
        content_type: String,
    },
    /// Charts and embedded workbooks (declared per part).
    Override { part: String, content_type: String },
    /// Relationship parts and other types covered by an existing `Default`.
    None,
}

/// Enumerates the relationship closure of the generated slide (R-14: the
/// transfer list comes from the rels table, never from guessing) and plans a
/// collision-free destination inside the target deck for every part.
///
/// Nested relationships (a chart links its embedded workbook) are followed
/// recursively; the copied relationship parts are rewritten to the new
/// targets. Destinations are allocated against `target`, so a pre-existing
/// media/chart/workbook part is never overwritten. Parts the media path does
/// not know (anything outside `ppt/media/*`, `ppt/charts/*.xml`,
/// `ppt/embeddings/*`) fail loudly instead of being copied into a package
/// PowerPoint cannot verify.
fn plan_transfers(
    temporary: &Package,
    target: &Package,
    slide_relationships: &[Relationship],
) -> Result<Vec<TransferredPart>, String> {
    let mut destinations: BTreeMap<String, String> = BTreeMap::new();
    let mut parts: Vec<TransferredPart> = Vec::new();
    let mut rels_owners: Vec<(String, String)> = Vec::new();
    let mut queue: Vec<String> = Vec::new();

    for relationship in slide_relationships {
        if relationship.rel_type.ends_with("/slideLayout") || is_external(relationship) {
            continue;
        }
        let source =
            resolve_target("ppt/slides/slide1.xml", &relationship.target).ok_or_else(|| {
                format!(
                    "the generated slide relationship '{}' has no resolvable package target.",
                    relationship.id
                )
            })?;
        queue.push(source);
    }

    while let Some(source) = queue.pop() {
        if destinations.contains_key(&source) {
            continue;
        }
        let bytes = temporary
            .get_part(&source)
            .ok_or_else(|| {
                format!(
                    "the generated slide references the missing part '{}'.",
                    source
                )
            })?
            .to_vec();
        let (destination, registration) = allocate_destination(target, &source, &destinations)?;
        destinations.insert(source.clone(), destination.clone());
        parts.push(TransferredPart {
            source: source.clone(),
            destination: destination.clone(),
            bytes,
            registration,
        });

        let rels_part = rels_path_for_part(&source);
        if let Some(rels) = temporary.get_part_string(&rels_part) {
            rels_owners.push((source.clone(), destination));
            for relationship in relationships(&rels) {
                if is_external(&relationship) {
                    continue;
                }
                let target = resolve_target(&source, &relationship.target).ok_or_else(|| {
                    format!(
                        "relationship '{}' of the generated part '{}' has an unresolvable target.",
                        relationship.id, source
                    )
                })?;
                queue.push(target);
            }
        }
    }

    // Second pass: the copied relationship parts point at the new names.
    for (owner, owner_destination) in rels_owners {
        let rels = temporary
            .get_part_string(&rels_path_for_part(&owner))
            .ok_or_else(|| {
                format!(
                    "the relationship part of the generated part '{}' is missing.",
                    owner
                )
            })?;
        let mut entries = Vec::new();
        for relationship in relationships(&rels) {
            if is_external(&relationship) {
                entries.push(format!(
                    r#"<Relationship Id="{}" Type="{}" Target="{}" TargetMode="External"/>"#,
                    relationship.id, relationship.rel_type, relationship.target
                ));
                continue;
            }
            let target = resolve_target(&owner, &relationship.target).ok_or_else(|| {
                format!(
                    "relationship '{}' of the generated part '{}' has an unresolvable target.",
                    relationship.id, owner
                )
            })?;
            let destination = destinations.get(&target).ok_or_else(|| {
                format!(
                    "the relationship part of '{}' references '{}', which is not part of the transfer plan.",
                    owner, target
                )
            })?;
            let target = relative_target(&owner_destination, destination).ok_or_else(|| {
                format!(
                    "could not express the target '{}' as a relative path.",
                    destination
                )
            })?;
            entries.push(format!(
                r#"<Relationship Id="{}" Type="{}" Target="{}"/>"#,
                relationship.id, relationship.rel_type, target
            ));
        }
        parts.push(TransferredPart {
            source: rels_path_for_part(&owner),
            destination: rels_path_for_part(&owner_destination),
            bytes: rels_document(&entries).into_bytes(),
            registration: ContentTypeRegistration::None,
        });
    }

    Ok(parts)
}

fn is_external(relationship: &Relationship) -> bool {
    relationship.target_mode.as_deref() == Some("External")
}

/// Relationship entries of the generated slide as they must appear in the
/// target deck: the layout points at the deck's own layout part, every
/// part-backed relationship points at its transferred destination (the rIds
/// are preserved) and external targets are carried over verbatim.
fn slide_relationship_entries(
    relationships: &[Relationship],
    destinations: &BTreeMap<String, String>,
    slide_part: &str,
    layout_part: &str,
) -> Result<Vec<String>, String> {
    let mut entries = Vec::with_capacity(relationships.len());
    for relationship in relationships {
        if relationship.rel_type.ends_with("/slideLayout") {
            let target = relative_target(slide_part, layout_part).ok_or_else(|| {
                "could not express the slide-layout target as a relative path".to_string()
            })?;
            entries.push(format!(
                r#"<Relationship Id="{}" Type="{}" Target="{}"/>"#,
                relationship.id, relationship.rel_type, target
            ));
            continue;
        }
        if is_external(relationship) {
            entries.push(format!(
                r#"<Relationship Id="{}" Type="{}" Target="{}" TargetMode="External"/>"#,
                relationship.id, relationship.rel_type, relationship.target
            ));
            continue;
        }
        let source =
            resolve_target("ppt/slides/slide1.xml", &relationship.target).ok_or_else(|| {
                format!(
                    "the generated slide relationship '{}' has no resolvable package target.",
                    relationship.id
                )
            })?;
        let destination = destinations.get(&source).ok_or_else(|| {
            format!(
                "the generated slide relationship '{}' references '{}', which is not part of the transfer plan.",
                relationship.id, source
            )
        })?;
        let target = relative_target(slide_part, destination).ok_or_else(|| {
            format!(
                "could not express the target '{}' as a relative path",
                destination
            )
        })?;
        entries.push(format!(
            r#"<Relationship Id="{}" Type="{}" Target="{}"/>"#,
            relationship.id, relationship.rel_type, target
        ));
    }
    Ok(entries)
}

/// Collision-free destination for one throwaway-deck part, plus the
/// content-type registration the target package needs for it.
fn allocate_destination(
    package: &Package,
    source: &str,
    planned: &BTreeMap<String, String>,
) -> Result<(String, ContentTypeRegistration), String> {
    let file = source.rsplit('/').next().unwrap_or(source);
    let (stem, extension) = file.rsplit_once('.').ok_or_else(|| {
        format!(
            "cannot transfer the generated part '{}': it has no file extension.",
            source
        )
    })?;
    if source.starts_with("ppt/media/")
        && stem
            .strip_prefix("image")
            .is_some_and(|number| number.parse::<usize>().is_ok())
    {
        let content_type = MEDIA_CONTENT_TYPES
            .iter()
            .find(|(name, _)| *name == extension)
            .map(|(_, content_type)| *content_type)
            .ok_or_else(|| {
                format!(
                    "cannot transfer the generated media part '{}': no image content type is known for the extension '.{extension}'.",
                    source
                )
            })?;
        let number = max_number_in(
            package,
            planned,
            "ppt/media",
            "image",
            &format!(".{extension}"),
        ) + 1;
        let destination = format!("ppt/media/image{number}.{extension}");
        return Ok((
            destination,
            ContentTypeRegistration::Default {
                extension: extension.to_string(),
                content_type: content_type.to_string(),
            },
        ));
    }
    if source.starts_with("ppt/charts/")
        && extension == "xml"
        && stem
            .strip_prefix("chart")
            .is_some_and(|number| number.parse::<usize>().is_ok())
    {
        let number = max_number_in(package, planned, "ppt/charts", "chart", ".xml") + 1;
        let destination = format!("ppt/charts/chart{number}.xml");
        return Ok((
            destination.clone(),
            ContentTypeRegistration::Override {
                part: destination,
                content_type: CHART_CONTENT_TYPE.to_string(),
            },
        ));
    }
    if source.starts_with("ppt/embeddings/") && extension == "xlsx" {
        let (base, _) = split_trailing_digits(stem);
        let number = max_number_in(
            package,
            planned,
            "ppt/embeddings",
            base,
            &format!(".{extension}"),
        ) + 1;
        let destination = format!("ppt/embeddings/{base}{number}.{extension}");
        return Ok((
            destination.clone(),
            ContentTypeRegistration::Override {
                part: destination,
                content_type: EMBEDDING_CONTENT_TYPE.to_string(),
            },
        ));
    }
    Err(format!(
        "cannot transfer the generated part '{}': the media-transfer path copies ppt/media/*, ppt/charts/*.xml and ppt/embeddings/*.xlsx only.",
        source
    ))
}

/// Highest number of `prefix{N}{suffix}` parts in `directory`, considering the
/// target package and the destinations planned so far.
fn max_number_in(
    package: &Package,
    planned: &BTreeMap<String, String>,
    directory: &str,
    prefix: &str,
    suffix: &str,
) -> usize {
    let mut max = numbered_parts(package, directory, prefix, suffix)
        .last()
        .map(|(number, _)| *number)
        .unwrap_or(0);
    let directory_prefix = format!("{directory}/");
    for destination in planned.values() {
        let Some(rest) = destination.strip_prefix(&directory_prefix) else {
            continue;
        };
        let Some(stem) = rest.strip_suffix(suffix) else {
            continue;
        };
        if let Some(number) = stem
            .strip_prefix(prefix)
            .and_then(|number| number.parse::<usize>().ok())
        {
            max = max.max(number);
        }
    }
    max
}

/// Splits a file stem into its non-digit base and its trailing number
/// (`Microsoft_Excel_Sheet12` → `("Microsoft_Excel_Sheet", 12)`).
fn split_trailing_digits(stem: &str) -> (&str, usize) {
    let digits_at = stem
        .rfind(|c: char| !c.is_ascii_digit())
        .map(|index| index + 1)
        .unwrap_or(0);
    let (base, digits) = stem.split_at(digits_at);
    (base, digits.parse::<usize>().unwrap_or(0))
}

/// R-14 assertion, run before the package is saved: every `r:embed`/`r:link`/
/// `r:id` of `part` resolves to one of its relationships, and every
/// relationship of `part` either points outside the package or at an existing
/// part (the same check the editing paths run on the page they touched, P1-2).
pub(crate) fn validate_references(package: &Package, part: &str) -> Result<(), String> {
    let xml = package
        .get_part_string(part)
        .ok_or_else(|| format!("part '{}' is missing from the package.", part))?;
    let rels_xml = package
        .get_part_string(&rels_path_for_part(part))
        .unwrap_or_default();
    let relationships = relationships(&rels_xml);
    for relationship in &relationships {
        if is_external(relationship) {
            continue;
        }
        let target = resolve_target(part, &relationship.target).ok_or_else(|| {
            format!(
                "relationship '{}' of '{}' has an unresolvable target '{}'.",
                relationship.id, part, relationship.target
            )
        })?;
        if !package.has_part(&target) {
            return Err(format!(
                "relationship '{}' of '{}' points at the missing part '{}'.",
                relationship.id, part, target
            ));
        }
    }
    let ids: BTreeSet<&str> = relationships
        .iter()
        .map(|relationship| relationship.id.as_str())
        .collect();
    for marker in ["r:embed=\"", "r:link=\"", "r:id=\""] {
        for chunk in xml.split(marker).skip(1) {
            let Some(end) = chunk.find('"') else {
                return Err(format!(
                    "'{}' holds a malformed '{marker}' reference.",
                    part
                ));
            };
            let id = &chunk[..end];
            if !ids.contains(id) {
                return Err(format!(
                    "'{}' references the relationship id '{}' that its relationship part does not define.",
                    part, id
                ));
            }
        }
    }
    Ok(())
}

/// Package-level postcondition of [`delete_slide`]: the `p:sldIdLst` entries
/// and the `slide` relationships of `presentation.xml.rels` describe exactly
/// the same set of pages — every relationship is referenced by exactly one
/// `p:sldId`, every target resolves to a distinct part that exists, and no
/// slide relationship is left behind as an orphan.
fn validate_slide_relationships(package: &Package) -> Result<(), String> {
    let presentation = presentation_xml(package)?;
    let ids = parse_sld_ids(&presentation)?;
    let mut referenced: BTreeSet<&str> = BTreeSet::new();
    for entry in &ids {
        if !referenced.insert(entry.r_id.as_str()) {
            return Err(format!(
                "two p:sldId elements reference the same relationship '{}'.",
                entry.r_id
            ));
        }
    }
    let rels = presentation_rels(package)?;
    let mut targets: BTreeSet<String> = BTreeSet::new();
    for relationship in relationships(&rels) {
        if !relationship.rel_type.ends_with("/slide") || is_external(&relationship) {
            continue;
        }
        if !referenced.contains(relationship.id.as_str()) {
            return Err(format!(
                "the slide relationship '{}' is not referenced by any p:sldId.",
                relationship.id
            ));
        }
        let target = resolve_target(PRESENTATION_PART, &relationship.target).ok_or_else(|| {
            format!(
                "the slide relationship '{}' has an unresolvable target '{}'.",
                relationship.id, relationship.target
            )
        })?;
        if !package.has_part(&target) {
            return Err(format!(
                "the slide relationship '{}' points at the missing part '{}'.",
                relationship.id, target
            ));
        }
        if !targets.insert(target.clone()) {
            return Err(format!(
                "two slide relationships point at the same part '{}'.",
                target
            ));
        }
    }
    Ok(())
}

/// Layout part the new slide should reference inside the target deck:
/// the same layout when the deck has it, else the layout of the reference
/// slide, else the lowest-numbered layout.
fn resolve_layout_target(
    package: &Package,
    generated_layout_part: &str,
    reference_slide_part: Option<&str>,
) -> Result<String, String> {
    if package.has_part(generated_layout_part) {
        return Ok(generated_layout_part.to_string());
    }
    if let Some(slide_part) = reference_slide_part {
        if let Some(rels) = package.get_part_string(&rels_path_for_part(slide_part)) {
            if let Some(relationship) = find_relationship(&rels, "/slideLayout") {
                if let Some(part) = resolve_target(slide_part, &relationship.target) {
                    if package.has_part(&part) {
                        return Ok(part);
                    }
                }
            }
        }
    }
    if let Some((_, part)) =
        numbered_parts(package, "ppt/slideLayouts", "slideLayout", ".xml").first()
    {
        return Ok(part.clone());
    }
    Err(
        "the target deck has no slide layout part (ppt/slideLayouts/slideLayout*.xml); cannot attach a slide faithfully."
            .to_string(),
    )
}

/// Copies an existing page of the same deck: slide XML verbatim plus its
/// relationships minus `notesSlide` (a notes part belongs to exactly one
/// slide; targets of the other relationships keep resolving in the same
/// package).
///
/// The copied slide **shares** its chart parts with the source page and is
/// never rewritten by the round 6 chart pass (P3-3): only the `elements` path
/// generates chart parts of this call, so only those may be rewritten — a
/// chart of the user's own deck stays byte-identical.
fn copy_slide(package: &Package, source: usize, page_count: usize) -> Result<NewSlide, String> {
    if source >= page_count {
        return Err(format!(
            "source_slide_index {} is out of range (0-{}).",
            source,
            page_count.saturating_sub(1)
        ));
    }
    let source_part = slide_part_paths(package)
        .and_then(|paths| paths.get(source).cloned())
        .ok_or_else(|| {
            format!(
                "could not resolve the part of source page {} from p:sldIdLst and {}.",
                source, PRESENTATION_RELS
            )
        })?;
    let xml = package
        .get_part_string(&source_part)
        .ok_or_else(|| format!("the source slide part '{}' is missing.", source_part))?;
    let rels = package
        .get_part_string(&rels_path_for_part(&source_part))
        .unwrap_or_else(|| rels_document(&[]));
    let entries: Vec<String> = relationships(&rels)
        .into_iter()
        .filter(|relationship| !relationship.rel_type.ends_with("/notesSlide"))
        .map(|relationship| {
            // P1-1: a copied relationship keeps its `TargetMode="External"`
            // (hyperlinks, linked media) — the copied page must not turn an
            // out-of-package target into a package-internal lookup.
            if is_external(&relationship) {
                format!(
                    r#"<Relationship Id="{}" Type="{}" Target="{}" TargetMode="External"/>"#,
                    relationship.id, relationship.rel_type, relationship.target
                )
            } else {
                format!(
                    r#"<Relationship Id="{}" Type="{}" Target="{}"/>"#,
                    relationship.id, relationship.rel_type, relationship.target
                )
            }
        })
        .collect();
    Ok(NewSlide {
        xml,
        rels: rels_document(&entries),
    })
}

/// The two parts written for a new page.
struct NewSlide {
    /// Slide part XML.
    xml: String,
    /// Relationship part content.
    rels: String,
}

// ============================================================================
// Notes
// ============================================================================

/// What [`apply_notes`] did.
enum NotesAction {
    /// Nothing to do (clearing a slide that has no notes).
    Unchanged,
    Created {
        part: String,
        master_added: bool,
    },
    Updated {
        part: String,
    },
    Cleared {
        part: String,
    },
}

/// Writes, updates or clears the notes text of one slide part.
fn apply_notes(
    package: &mut Package,
    slide_part: &str,
    notes: &str,
) -> Result<NotesAction, String> {
    let slide_rels_part = rels_path_for_part(slide_part);
    let existing = package
        .get_part_string(&slide_rels_part)
        .and_then(|rels| find_relationship(&rels, "/notesSlide"))
        .and_then(|relationship| resolve_target(slide_part, &relationship.target));

    if notes.trim().is_empty() {
        let Some(part) = existing else {
            return Ok(NotesAction::Unchanged);
        };
        remove_notes_part(package, slide_part, &part)?;
        return Ok(NotesAction::Cleared { part });
    }

    match existing {
        Some(part) => {
            let xml = package
                .get_part_string(&part)
                .ok_or_else(|| format!("the notes slide part '{}' is missing.", part))?;
            let updated = update_notes_text(&xml, notes)?;
            package.add_part(part.clone(), updated.into_bytes());
            Ok(NotesAction::Updated { part })
        }
        None => {
            let (part, master_added) = create_notes_part(package, slide_part, notes)?;
            Ok(NotesAction::Created { part, master_added })
        }
    }
}

/// Creates a notes part for `slide_part`, with its relationship part, the
/// slide→notes relationship, the content-type override and — when the deck has
/// none yet — a notes master (plus its registration).
fn create_notes_part(
    package: &mut Package,
    slide_part: &str,
    notes: &str,
) -> Result<(String, bool), String> {
    let slide_number = slide_part_number(slide_part);
    let number = next_part_number(package, "ppt/notesSlides", "notesSlide", ".xml");
    let part = format!("ppt/notesSlides/notesSlide{number}.xml");

    let (master_part, master_added) = ensure_notes_master(package)?;
    let master_target = relative_target(&part, &master_part).ok_or_else(|| {
        "could not express the notes-master target as a relative path.".to_string()
    })?;
    let slide_target = relative_target(&part, slide_part)
        .ok_or_else(|| "could not express the slide target as a relative path.".to_string())?;

    let created = ppt_rs::generator::create_notes_xml(slide_number, "");
    let xml = update_notes_text(&created, notes)?;
    package.add_part(part.clone(), xml.into_bytes());

    let entries = vec![
        format!(
            r#"<Relationship Id="rId1" Type="{RELATIONSHIP_PREFIX}/slide" Target="{slide_target}"/>"#
        ),
        format!(
            r#"<Relationship Id="rId2" Type="{RELATIONSHIP_PREFIX}/notesMaster" Target="{master_target}"/>"#
        ),
    ];
    package.add_part(
        rels_path_for_part(&part),
        rels_document(&entries).into_bytes(),
    );

    let slide_rels_part = rels_path_for_part(slide_part);
    let slide_rels = package
        .get_part_string(&slide_rels_part)
        .unwrap_or_else(|| rels_document(&[]));
    let rel_id = get_next_rel_id(&slide_rels);
    let notes_target = relative_target(slide_part, &part)
        .ok_or_else(|| "could not express the notes target as a relative path.".to_string())?;
    let updated = insert_relationship_line(
        &slide_rels,
        &format!(
            r#"<Relationship Id="{rel_id}" Type="{RELATIONSHIP_PREFIX}/notesSlide" Target="{notes_target}"/>"#
        ),
    )?;
    package.add_part(slide_rels_part, updated.into_bytes());

    let content_types = content_types(package)?;
    let updated = insert_content_type_override(&content_types, &part, NOTES_SLIDE_CONTENT_TYPE)?;
    package.add_part(CONTENT_TYPES_PART.to_string(), updated.into_bytes());

    Ok((part, master_added))
}

/// Removes the notes part of one slide together with its relationship parts,
/// the slide→notes relationship and the content-type override.
fn remove_notes_part(
    package: &mut Package,
    slide_part: &str,
    notes_part: &str,
) -> Result<(), String> {
    if notes_shared_with_another_slide(package, slide_part, notes_part) {
        return Err(format!(
            "the notes part '{}' is referenced by more than one slide; clearing was aborted to avoid breaking the other slide.",
            notes_part
        ));
    }

    let slide_rels_part = rels_path_for_part(slide_part);
    if let Some(rels) = package.get_part_string(&slide_rels_part) {
        if let Some(updated) = remove_relationship_element(&rels, |relationship| {
            relationship.rel_type.ends_with("/notesSlide")
                && resolve_target(slide_part, &relationship.target).as_deref() == Some(notes_part)
        })? {
            package.add_part(slide_rels_part, updated.into_bytes());
        }
    }

    package.remove_part(notes_part);
    package.remove_part(&rels_path_for_part(notes_part));
    let content_types = content_types(package)?;
    let updated = remove_content_type_override(&content_types, notes_part);
    if updated != content_types {
        package.add_part(CONTENT_TYPES_PART.to_string(), updated.into_bytes());
    }
    Ok(())
}

/// True when another slide of the deck references the same notes part.
fn notes_shared_with_another_slide(package: &Package, slide_part: &str, notes_part: &str) -> bool {
    let Some(paths) = slide_part_paths(package) else {
        return false;
    };
    paths
        .iter()
        .filter(|path| path.as_str() != slide_part)
        .any(|path| {
            package
                .get_part_string(&rels_path_for_part(path))
                .and_then(|rels| find_relationship(&rels, "/notesSlide"))
                .and_then(|relationship| resolve_target(path, &relationship.target))
                .as_deref()
                == Some(notes_part)
        })
}

/// Drops the first `<Relationship …/>` element matching `matches`, together
/// with its line.
fn remove_relationship_element(
    rels_xml: &str,
    matches: impl Fn(&Relationship) -> bool,
) -> Result<Option<String>, String> {
    const OPEN: &str = "<Relationship";
    let mut pos = 0;
    while let Some(offset) = rels_xml[pos..].find(OPEN) {
        let start = pos + offset;
        let after = start + OPEN.len();
        if !rels_xml[after..].starts_with(|c: char| c.is_whitespace()) {
            pos = after;
            continue;
        }
        let Some(end) = rels_xml[start..].find("/>").map(|index| start + index + 2) else {
            return Err("a <Relationship> element is not self-closing.".to_string());
        };
        let text = &rels_xml[start..end];
        let relationship = Relationship {
            id: attr_value(text, "Id").unwrap_or_default(),
            rel_type: attr_value(text, "Type").unwrap_or_default(),
            target: attr_value(text, "Target").unwrap_or_default(),
            target_mode: attr_value(text, "TargetMode"),
        };
        if matches(&relationship) {
            let line_start = line_start(rels_xml, start);
            let remove_from = if rels_xml[line_start..start].trim().is_empty() {
                line_start
            } else {
                start
            };
            let remove_to = if rels_xml[remove_from..start].trim().is_empty()
                && rels_xml[end..].starts_with('\n')
            {
                end + 1
            } else {
                end
            };
            let mut out = String::with_capacity(rels_xml.len());
            out.push_str(&rels_xml[..remove_from]);
            out.push_str(&rels_xml[remove_to..]);
            return Ok(Some(out));
        }
        pos = end;
    }
    Ok(None)
}

/// Removes one `<Override …/>` element (and its line) from
/// `[Content_Types].xml`.
fn remove_content_type_override(content_types_xml: &str, part: &str) -> String {
    let needle = format!("<Override PartName=\"/{part}\"");
    let Some(start) = content_types_xml.find(&needle) else {
        return content_types_xml.to_string();
    };
    let Some(end) = content_types_xml[start..]
        .find("/>")
        .map(|index| start + index + 2)
    else {
        return content_types_xml.to_string();
    };
    let mut out = String::with_capacity(content_types_xml.len());
    out.push_str(&content_types_xml[..start]);
    out.push_str(&content_types_xml[end..]);
    out
}

/// Numeric part suffix of `ppt/slides/slide12.xml` (0 when absent).
fn slide_part_number(slide_part: &str) -> usize {
    let file = slide_part.rsplit('/').next().unwrap_or(slide_part);
    file.strip_prefix("slide")
        .and_then(|stem| stem.strip_suffix(".xml"))
        .and_then(|number| number.parse::<usize>().ok())
        .unwrap_or(0)
}

/// Notes master part of the deck, when one exists.
fn notes_master_part(package: &Package) -> Option<String> {
    numbered_parts(package, "ppt/notesMasters", "notesMaster", ".xml")
        .first()
        .map(|(_, part)| part.clone())
}

/// Returns the notes master part, adding one (master + rels + content type +
/// `p:notesMasterIdLst` + relationship) when the deck has none.
fn ensure_notes_master(package: &mut Package) -> Result<(String, bool), String> {
    if let Some(part) = notes_master_part(package) {
        return Ok((part, false));
    }
    let theme = theme_part(package).ok_or_else(|| {
        "the deck has no theme part, so a notes master cannot be attached faithfully.".to_string()
    })?;
    let number = next_part_number(package, "ppt/notesMasters", "notesMaster", ".xml");
    let part = format!("ppt/notesMasters/notesMaster{number}.xml");
    let theme_target = relative_target(&part, &theme)
        .ok_or_else(|| "could not express the theme target as a relative path.".to_string())?;

    package.add_part(
        part.clone(),
        ppt_rs::generator::create_notes_master_xml().into_bytes(),
    );
    package.add_part(
        rels_path_for_part(&part),
        rels_document(&[format!(
            r#"<Relationship Id="rId1" Type="{RELATIONSHIP_PREFIX}/theme" Target="{theme_target}"/>"#
        )])
        .into_bytes(),
    );
    let content_types = content_types(package)?;
    let updated = insert_content_type_override(&content_types, &part, NOTES_MASTER_CONTENT_TYPE)?;
    package.add_part(CONTENT_TYPES_PART.to_string(), updated.into_bytes());

    let rels_xml = presentation_rels(package)?;
    let rel_id = get_next_rel_id(&rels_xml);
    let master_target = relative_target(PRESENTATION_PART, &part).ok_or_else(|| {
        "could not express the notes-master target as a relative path.".to_string()
    })?;
    let updated = insert_relationship_line(
        &rels_xml,
        &format!(
            r#"<Relationship Id="{rel_id}" Type="{RELATIONSHIP_PREFIX}/notesMaster" Target="{master_target}"/>"#
        ),
    )?;
    package.add_part(PRESENTATION_RELS.to_string(), updated.into_bytes());

    let presentation = presentation_xml(package)?;
    let updated = insert_notes_master_id_lst(
        &presentation,
        &format!(r#"<p:notesMasterIdLst><p:notesMasterId r:id="{rel_id}"/></p:notesMasterIdLst>"#),
    )?;
    package.add_part(PRESENTATION_PART.to_string(), updated.into_bytes());

    Ok((part, true))
}

/// Theme part of the deck: the one the first slide master references, else the
/// lowest-numbered `ppt/theme/themeN.xml`.
fn theme_part(package: &Package) -> Option<String> {
    for (_, master) in numbered_parts(package, "ppt/slideMasters", "slideMaster", ".xml") {
        let Some(rels) = package.get_part_string(&rels_path_for_part(&master)) else {
            continue;
        };
        if let Some(relationship) = find_relationship(&rels, "/theme") {
            if let Some(part) = resolve_target(&master, &relationship.target) {
                if package.has_part(&part) {
                    return Some(part);
                }
            }
        }
    }
    numbered_parts(package, "ppt/theme", "theme", ".xml")
        .first()
        .map(|(_, part)| part.clone())
}

/// Replaces the body placeholder text of a notes slide (only the paragraphs of
/// that placeholder change; every other byte of the notes part is rewritten by
/// the shared serializer, which keeps the root element verbatim).
fn update_notes_text(notes_xml: &str, notes: &str) -> Result<String, String> {
    let mut root = XmlParser::parse_str(notes_xml).map_err(|e| tool_err!("parse notes XML", e))?;
    let body = notes_body_shape_mut(&mut root).ok_or_else(|| {
        "the notes slide has no body placeholder (p:ph type=\"body\"); its text cannot be rewritten."
            .to_string()
    })?;
    let tx_body = body
        .children
        .iter_mut()
        .find(|child| child.local_name == "txBody")
        .ok_or_else(|| "the notes body placeholder has no text body.".to_string())?;
    tx_body
        .children
        .retain(|child| child.local_name == "bodyPr" || child.local_name == "lstStyle");
    for paragraph in notes.split('\n') {
        tx_body.children.push(text_paragraph(paragraph));
    }
    Ok(serialize_slide_xml(&root, notes_xml))
}

fn notes_body_shape_mut(root: &mut XmlElement) -> Option<&mut XmlElement> {
    let sp_tree = root
        .children
        .iter_mut()
        .find(|child| child.local_name == "cSld")?
        .children
        .iter_mut()
        .find(|child| child.local_name == "spTree")?;
    sp_tree
        .children
        .iter_mut()
        .find(|shape| is_notes_body_shape(shape))
}

/// True for the `p:sp` whose placeholder type is `body`.
fn is_notes_body_shape(shape: &XmlElement) -> bool {
    shape.local_name == "sp"
        && shape.children.iter().any(|child| {
            child.local_name == "nvSpPr"
                && child.find_descendant("ph").and_then(|ph| ph.attr("type")) == Some("body")
        })
}

fn text_paragraph(text: &str) -> XmlElement {
    let mut paragraph = XmlElement::new("a:p");
    let mut run = XmlElement::new("a:r");
    let mut properties = XmlElement::new("a:rPr");
    properties.set_attr("lang", "en-US");
    properties.set_attr("dirty", "0");
    run.add_child(properties);
    let mut content = XmlElement::new("a:t");
    content.text = text.to_string();
    run.add_child(content);
    paragraph.add_child(run);
    paragraph
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::PathBuf;

    // ========================================================================
    // Fixtures and snapshots
    // ========================================================================

    fn temp_dir() -> tempfile::TempDir {
        tempfile::TempDir::new().expect("temp dir")
    }

    /// Writes a deck of `(title, notes)` slides through the ppt-rs builder.
    fn write_deck(path: &Path, slides: &[(&str, Option<&str>)]) {
        let mut presentation = Presentation::with_title("fixture");
        for (title, notes) in slides {
            let mut slide = SlideContent::new(title).add_bullet("bullet");
            if let Some(notes) = notes {
                slide = slide.notes(notes);
            }
            presentation = presentation.add_slide(slide);
        }
        let bytes = presentation.build().expect("build fixture deck");
        std::fs::write(path, bytes).expect("write fixture deck");
    }

    fn elements(json: &str) -> Vec<SlideElement> {
        serde_json::from_str(json).expect("element JSON")
    }

    /// P2-1 (r6-office4e 带账): the preset name listing `read_mode=layouts`
    /// prints and the table `parse_layout` accepts are one source — every crate
    /// layout resolves, and the listing holds no name the parser rejects.
    #[test]
    fn test_layout_preset_names_match_parse_layout() {
        let names = layout_preset_names();
        assert_eq!(names.len(), 7, "{names:?}");
        for layout in [
            SlideLayout::CenteredTitle,
            SlideLayout::TitleAndContent,
            SlideLayout::TwoColumn,
            SlideLayout::SectionHeader,
            SlideLayout::Blank,
            SlideLayout::TitleOnly,
            SlideLayout::TitleAndBigContent,
        ] {
            let name = layout.as_str();
            assert!(names.contains(&name), "{name} missing from {names:?}");
            assert_eq!(parse_layout(name).expect("parse_layout accepts"), layout);
        }
        for name in &names {
            assert!(
                parse_layout(name).is_ok(),
                "the listing must not name a layout the parser rejects: {name}"
            );
        }
    }

    /// `name -> bytes` snapshot of every ZIP entry (the fidelity baseline).
    fn parts(path: &Path) -> BTreeMap<String, Vec<u8>> {
        let data = std::fs::read(path).expect("read deck");
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).expect("open deck");
        let mut parts = BTreeMap::new();
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).expect("zip entry");
            let name = entry.name().to_string();
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut bytes).expect("read entry");
            parts.insert(name, bytes);
        }
        parts
    }

    fn part_text(path: &Path, part: &str) -> String {
        let snapshot = parts(path);
        String::from_utf8(snapshot.get(part).cloned().unwrap_or_default()).expect("UTF-8 part")
    }

    /// Names whose bytes differ between two snapshots (added/removed included).
    fn changed_parts(
        before: &BTreeMap<String, Vec<u8>>,
        after: &BTreeMap<String, Vec<u8>>,
    ) -> Vec<String> {
        let mut names: Vec<&String> = before.keys().chain(after.keys()).collect();
        names.sort();
        names.dedup();
        names
            .into_iter()
            .filter(|name| before.get(*name) != after.get(*name))
            .cloned()
            .collect()
    }

    fn added_parts(
        before: &BTreeMap<String, Vec<u8>>,
        after: &BTreeMap<String, Vec<u8>>,
    ) -> Vec<String> {
        after
            .keys()
            .filter(|name| !before.contains_key(*name))
            .cloned()
            .collect()
    }

    fn removed_parts(
        before: &BTreeMap<String, Vec<u8>>,
        after: &BTreeMap<String, Vec<u8>>,
    ) -> Vec<String> {
        before
            .keys()
            .filter(|name| !after.contains_key(*name))
            .cloned()
            .collect()
    }

    fn names(list: &[&str]) -> Vec<String> {
        let mut out: Vec<String> = list.iter().map(|name| (*name).to_string()).collect();
        out.sort();
        out
    }

    /// `after` equals `before` plus exactly one inserted line.
    fn is_single_line_insertion(before: &str, after: &str) -> bool {
        inserted_lines(before, after) == Some(1)
    }

    /// When every line of `before` appears in `after` in the same order, the
    /// number of extra lines (a pure-insertion check for the registration
    /// files); `None` when lines were removed or reordered.
    fn inserted_lines(before: &str, after: &str) -> Option<usize> {
        let before_lines: Vec<&str> = before.lines().collect();
        let after_lines: Vec<&str> = after.lines().collect();
        if after_lines.len() < before_lines.len() {
            return None;
        }
        let mut index = 0;
        for line in &after_lines {
            if index < before_lines.len() && *line == before_lines[index] {
                index += 1;
            }
        }
        (index == before_lines.len()).then(|| after_lines.len() - before_lines.len())
    }

    /// Both texts hold exactly the same lines (a pure permutation).
    fn is_line_permutation(before: &str, after: &str) -> bool {
        let mut left: Vec<&str> = before.lines().collect();
        let mut right: Vec<&str> = after.lines().collect();
        left.sort_unstable();
        right.sort_unstable();
        left == right
    }

    fn sld_id_list(path: &Path) -> Vec<SldId> {
        parse_sld_ids(&part_text(path, PRESENTATION_PART)).expect("sldIdLst")
    }

    fn slide_relationship_ids(path: &Path) -> Vec<String> {
        relationships(&part_text(path, PRESENTATION_RELS))
            .into_iter()
            .filter(|relationship| relationship.rel_type.ends_with("/slide"))
            .map(|relationship| relationship.id)
            .collect()
    }

    /// Raw ZIP rewrite, independent of the production helpers: existing entries
    /// listed in `replace` get new content, entries in `append` are added.
    fn rewrite_zip(path: &Path, replace: &[(&str, &str)], append: &[(&str, &[u8])]) {
        let data = std::fs::read(path).expect("read deck");
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).expect("open deck");
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).expect("zip entry");
            let name = entry.name().to_string();
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut bytes).expect("read entry");
            if let Some(content) = replace
                .iter()
                .find(|(target, _)| *target == name.as_str())
                .map(|(_, content)| content.as_bytes())
            {
                bytes = content.to_vec();
            }
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .expect("start entry");
            std::io::Write::write_all(&mut writer, &bytes).expect("write entry");
        }
        for (name, bytes) in append {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .expect("start entry");
            std::io::Write::write_all(&mut writer, bytes).expect("write entry");
        }
        let cursor = writer.finish().expect("finish zip");
        std::fs::write(path, cursor.into_inner()).expect("write deck");
    }

    /// Adds the "unknown parts" of the plan's conflict fixture (§9.1 ③): extra
    /// parts plus their `[Content_Types].xml` overrides.
    fn inject_extra_parts(path: &Path) {
        let content_types = part_text(path, CONTENT_TYPES_PART);
        let extra = "<Override PartName=\"/docProps/tags.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.extended-properties+xml\"/>\n\
                     <Override PartName=\"/customXml/item1.xml\" ContentType=\"application/xml\"/>";
        let updated = content_types.replacen("</Types>", &format!("{}\n</Types>", extra), 1);
        rewrite_zip(
            path,
            &[(CONTENT_TYPES_PART, &updated)],
            &[
                ("docProps/tags.xml", b"<tags><tag name=\"a\"/></tags>"),
                ("customXml/item1.xml", b"<root><value>1</value></root>"),
            ],
        );
    }

    /// Renumbers the slide relationships of a deck to `new_ids` (page order),
    /// leaving gaps behind — the plan's rId-gap fixture (§9.1 ②).
    fn renumber_slide_relationships(path: &Path, new_ids: &[&str]) {
        let mut rels = part_text(path, PRESENTATION_RELS);
        let mut presentation = part_text(path, PRESENTATION_PART);
        for (index, new_id) in new_ids.iter().enumerate() {
            let target = format!("Target=\"slides/slide{}.xml\"", index + 1);
            let target_at = rels.find(&target).expect("slide relationship target");
            let element_at = rels[..target_at].rfind("<Relationship").expect("element");
            let id_at = rels[element_at..].find("Id=\"").expect("Id attribute") + element_at + 4;
            let id_end = rels[id_at..].find('"').expect("Id end") + id_at;
            let old_id = rels[id_at..id_end].to_string();
            rels.replace_range(id_at..id_end, new_id);

            let needle = format!("r:id=\"{}\"", old_id);
            let sld_at = presentation.find(&needle).expect("sldId r:id");
            let value_at = sld_at + "r:id=\"".len();
            presentation.replace_range(value_at..value_at + old_id.len(), new_id);
        }
        rewrite_zip(
            path,
            &[
                (PRESENTATION_RELS, rels.as_str()),
                (PRESENTATION_PART, presentation.as_str()),
            ],
            &[],
        );
    }

    /// The three registration files an incremental package edit may touch.
    fn registration_parts() -> Vec<String> {
        names(&[PRESENTATION_PART, PRESENTATION_RELS, CONTENT_TYPES_PART])
    }

    /// Assertion of the core invariant: `before` and `after` differ exactly in
    /// `expected_changed`, and the added/removed parts are exactly the listed
    /// ones.
    fn assert_fidelity(
        before: &BTreeMap<String, Vec<u8>>,
        after: &BTreeMap<String, Vec<u8>>,
        expected_changed: &[&str],
        expected_added: &[&str],
        expected_removed: &[&str],
    ) {
        assert_eq!(
            changed_parts(before, after),
            names(expected_changed),
            "changed parts differ"
        );
        assert_eq!(
            added_parts(before, after),
            names(expected_added),
            "added parts differ"
        );
        assert_eq!(
            removed_parts(before, after),
            names(expected_removed),
            "removed parts differ"
        );
    }

    // ========================================================================
    // Pure helpers
    // ========================================================================

    fn deck_path(dir: &tempfile::TempDir) -> PathBuf {
        dir.path().join("deck.pptx")
    }

    #[test]
    fn test_resolve_target_and_relative_target_round_trip() {
        assert_eq!(
            resolve_target("ppt/presentation.xml", "slides/slide2.xml").as_deref(),
            Some("ppt/slides/slide2.xml")
        );
        assert_eq!(
            resolve_target("ppt/slides/slide1.xml", "../slideLayouts/slideLayout2.xml").as_deref(),
            Some("ppt/slideLayouts/slideLayout2.xml")
        );
        assert_eq!(
            resolve_target("ppt/slides/slide1.xml", "/ppt/media/image1.png").as_deref(),
            Some("ppt/media/image1.png")
        );
        assert_eq!(resolve_target("ppt/presentation.xml", ""), None);
        for (base, target) in [
            ("ppt/presentation.xml", "ppt/slides/slide3.xml"),
            ("ppt/slides/slide1.xml", "ppt/slideLayouts/slideLayout5.xml"),
            ("ppt/notesSlides/notesSlide1.xml", "ppt/slides/slide2.xml"),
        ] {
            let relative = relative_target(base, target).expect("relative");
            assert_eq!(resolve_target(base, &relative).as_deref(), Some(target));
        }
    }

    #[test]
    fn test_attr_value_does_not_match_attribute_suffix() {
        let element = r#"<p:sldId id="256" r:id="rId7"/>"#;
        assert_eq!(attr_value(element, "id").as_deref(), Some("256"));
        assert_eq!(attr_value(element, "r:id").as_deref(), Some("rId7"));
        // `id="` must not answer for `r:id="`.
        assert_ne!(attr_value(element, "id").as_deref(), Some("rId7"));
    }

    #[test]
    fn test_relationships_skips_the_root_element() {
        let rels = "<?xml version=\"1.0\"?>\n<Relationships xmlns=\"x\">\n\
                    <Relationship Id=\"rId1\" Type=\"t/slideMaster\" Target=\"slideMasters/slideMaster1.xml\"/>\n\
                    <Relationship Id=\"rId2\" Type=\"t/slide\" Target=\"slides/slide1.xml\"/>\n\
                    </Relationships>";
        let parsed = relationships(rels);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, "rId1");
        assert_eq!(parsed[1].target, "slides/slide1.xml");
        assert!(parsed[0].rel_type.ends_with("/slideMaster"));
    }

    #[test]
    fn test_insert_sld_id_keeps_indentation_and_position() {
        let presentation = "<p:presentation>\n  <p:sldIdLst>\n    <p:sldId id=\"256\" r:id=\"rId2\"/>\n    <p:sldId id=\"257\" r:id=\"rId3\"/>\n  </p:sldIdLst>\n  <p:sldSz cx=\"1\" cy=\"1\"/>\n</p:presentation>";
        let updated =
            insert_sld_id(presentation, 1, "<p:sldId id=\"258\" r:id=\"rId9\"/>").expect("insert");
        let ids = parse_sld_ids(&updated).expect("ids");
        assert_eq!(
            ids.iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            vec!["256", "258", "257"]
        );
        assert!(is_single_line_insertion(presentation, &updated));
        assert!(updated.contains("\n    <p:sldId id=\"258\" r:id=\"rId9\"/>\n"));
    }

    #[test]
    fn test_insert_sld_id_appends_and_handles_single_line_lists() {
        let presentation = "<p:presentation>\n  <p:sldIdLst>\n    <p:sldId id=\"256\" r:id=\"rId2\"/>\n  </p:sldIdLst>\n  <p:sldSz/>\n</p:presentation>";
        let appended =
            insert_sld_id(presentation, 1, "<p:sldId id=\"257\" r:id=\"rId3\"/>").expect("append");
        assert_eq!(parse_sld_ids(&appended).expect("ids").len(), 2);
        assert!(is_single_line_insertion(presentation, &appended));

        let single_line = "<p:presentation><p:sldIdLst><p:sldId id=\"256\" r:id=\"rId2\"/></p:sldIdLst></p:presentation>";
        let updated =
            insert_sld_id(single_line, 1, "<p:sldId id=\"257\" r:id=\"rId3\"/>").expect("insert");
        assert_eq!(parse_sld_ids(&updated).expect("ids").len(), 2);
        assert!(updated.contains("rId2\"/><p:sldId id=\"257\" r:id=\"rId3\"/></p:sldIdLst>"));

        assert!(insert_sld_id(presentation, 5, "<p:sldId id=\"9\" r:id=\"rId9\"/>").is_err());
    }

    #[test]
    fn test_reorder_sld_ids_is_a_pure_permutation() {
        let presentation = "<p:presentation>\n  <p:sldIdLst>\n    <p:sldId id=\"256\" r:id=\"rId2\"/>\n    <p:sldId id=\"257\" r:id=\"rId3\"/>\n    <p:sldId id=\"258\" r:id=\"rId4\"/>\n  </p:sldIdLst>\n</p:presentation>";
        let moved = reorder_sld_ids(presentation, 0, 2).expect("reorder");
        assert_eq!(
            parse_sld_ids(&moved)
                .expect("ids")
                .iter()
                .map(|entry| entry.r_id.as_str())
                .collect::<Vec<_>>(),
            vec!["rId3", "rId4", "rId2"]
        );
        assert!(is_line_permutation(presentation, &moved));
        assert!(reorder_sld_ids(presentation, 0, 3).is_err());
        assert!(reorder_sld_ids("<p:sldIdLst></p:sldIdLst>", 0, 0).is_err());
    }

    #[test]
    fn test_next_sld_id_follows_the_maximum_but_never_undercuts_256() {
        let entry = |id: &str| SldId {
            id: id.to_string(),
            r_id: "rId2".to_string(),
        };
        assert_eq!(next_sld_id(&[]), 256);
        assert_eq!(next_sld_id(&[entry("256"), entry("257")]), 258);
        assert_eq!(next_sld_id(&[entry("2")]), 256);
        assert_eq!(next_sld_id(&[entry("garbage")]), 256);
    }

    #[test]
    fn test_insert_content_type_override_is_idempotent() {
        let xml = "<?xml version=\"1.0\"?>\n<Types>\n<Default Extension=\"xml\" ContentType=\"application/xml\"/>\n</Types>";
        let entry = "application/vnd.openxmlformats-officedocument.presentationml.slide+xml";
        let updated =
            insert_content_type_override(xml, "ppt/slides/slide9.xml", entry).expect("insert");
        assert!(updated.contains("<Override PartName=\"/ppt/slides/slide9.xml\""));
        assert!(is_single_line_insertion(xml, &updated));
        let again = insert_content_type_override(&updated, "ppt/slides/slide9.xml", entry)
            .expect("idempotent");
        assert_eq!(again, updated);
    }

    #[test]
    fn test_update_notes_text_replaces_the_body_paragraphs() {
        let notes = ppt_rs::generator::create_notes_xml(1, "old");
        let updated = update_notes_text(&notes, "line one\nline two <&>").expect("update");
        assert!(!updated.contains("<a:t>old</a:t>"));
        assert_eq!(updated.matches("<a:t>line one</a:t>").count(), 1);
        assert_eq!(
            updated.matches("<a:t>line two &lt;&amp;&gt;</a:t>").count(),
            1
        );
        // Two new paragraphs plus the untouched slide-number paragraph.
        assert_eq!(updated.matches("<a:p>").count(), 3);
        // The other placeholders of the notes slide survive.
        assert!(updated.contains("Slide Image Placeholder"));
        assert!(updated.contains("Slide Number Placeholder"));
        assert!(update_notes_text("<p:notes/>", "x").is_err());
    }

    // ========================================================================
    // add_slide — fidelity, naming and conflicts
    // ========================================================================

    fn text_box_elements() -> Vec<SlideElement> {
        elements(
            r##"[{"type":"text_box","text":"Added page","left":1.0,"top":1.0,"width":6.0,"height":1.0,
                 "font":{"size":18,"bold":true,"color":"#FF0000"},"align":"center"},
                {"type":"background","kind":"solid","color":"1F3864"}]"##,
        )
    }

    #[test]
    fn test_add_slide_generated_path_keeps_every_other_part_byte_identical() {
        let dir = temp_dir();
        let path = deck_path(&dir);
        write_deck(&path, &[("One", Some("first")), ("Two", None)]);
        inject_extra_parts(&path);

        let before_presentation = part_text(&path, PRESENTATION_PART);
        let before_rels = part_text(&path, PRESENTATION_RELS);
        let before_content_types = part_text(&path, CONTENT_TYPES_PART);
        let before = parts(&path);

        let elements = text_box_elements();
        let request = AddSlideRequest {
            title: None,
            content: None,
            slide_index: None,
            layout: Some("blank"),
            elements: Some(&elements),
            source_slide_index: None,
            notes: None,
        };
        let outcome = add_slide(&path, &request, dir.path()).expect("add_slide");
        assert_eq!(outcome.slide_index, 2);
        assert_eq!(outcome.slide_part, "ppt/slides/slide3.xml");
        assert!(outcome.notes_part.is_none());

        let after = parts(&path);
        assert_fidelity(
            &before,
            &after,
            &[
                PRESENTATION_PART,
                PRESENTATION_RELS,
                CONTENT_TYPES_PART,
                "ppt/slides/slide3.xml",
                "ppt/slides/_rels/slide3.xml.rels",
            ],
            &["ppt/slides/slide3.xml", "ppt/slides/_rels/slide3.xml.rels"],
            &[],
        );

        // The three registration files only gained one line each.
        assert_eq!(
            inserted_lines(&before_presentation, &part_text(&path, PRESENTATION_PART)),
            Some(1)
        );
        assert_eq!(
            inserted_lines(&before_rels, &part_text(&path, PRESENTATION_RELS)),
            Some(1)
        );
        assert_eq!(
            inserted_lines(&before_content_types, &part_text(&path, CONTENT_TYPES_PART)),
            Some(1)
        );

        // Naming: part number = max + 1, fresh relationship id, fresh sldId.
        let ids = sld_id_list(&path);
        assert_eq!(ids.len(), 3);
        assert_eq!(ids[2].id, "258");
        assert_eq!(ids[2].r_id, "rId9");
        assert_eq!(
            relationships(&part_text(&path, PRESENTATION_RELS))
                .iter()
                .filter(|relationship| relationship.rel_type.ends_with("/slide"))
                .map(|relationship| relationship.id.as_str())
                .collect::<Vec<_>>(),
            vec!["rId2", "rId3", "rId9"]
        );

        // The new slide carries the elements (batch-4 mapping + post-processing)
        // and references an existing layout part of the target deck.
        let xml = part_text(&path, "ppt/slides/slide3.xml");
        for expected in [
            "Added page",
            "sz=\"1800\"",
            "b=\"1\"",
            "algn=\"ctr\"",
            "srgbClr val=\"FF0000\"",
            "<p:bgPr>",
            "<a:srgbClr val=\"1F3864\"/>",
        ] {
            assert!(xml.contains(expected), "{expected} missing in {xml}");
        }
        assert!(!xml.contains("bgRef"), "{xml}");
        let created_rels = part_text(&path, "ppt/slides/_rels/slide3.xml.rels");
        let layout = find_relationship(&created_rels, "/slideLayout").expect("layout relationship");
        assert_eq!(layout.target, "../slideLayouts/slideLayout5.xml");
        assert!(after.contains_key("ppt/slideLayouts/slideLayout5.xml"));
    }

    #[test]
    fn test_add_slide_mid_deck_keeps_page_list_and_part_numbers() {
        let dir = temp_dir();
        let path = deck_path(&dir);
        write_deck(&path, &[("One", None), ("Two", None), ("Three", None)]);
        let before = parts(&path);

        let elements = elements(r#"[{"type":"text_box","text":"Mid page"}]"#);
        let request = AddSlideRequest {
            title: None,
            content: None,
            slide_index: Some(1),
            layout: None,
            elements: Some(&elements),
            source_slide_index: None,
            notes: None,
        };
        let outcome = add_slide(&path, &request, dir.path()).expect("add_slide");
        assert_eq!(outcome.slide_index, 1);
        assert_eq!(outcome.slide_part, "ppt/slides/slide4.xml");

        let after = parts(&path);
        assert_fidelity(
            &before,
            &after,
            &[
                PRESENTATION_PART,
                PRESENTATION_RELS,
                CONTENT_TYPES_PART,
                "ppt/slides/slide4.xml",
                "ppt/slides/_rels/slide4.xml.rels",
            ],
            &["ppt/slides/slide4.xml", "ppt/slides/_rels/slide4.xml.rels"],
            &[],
        );

        // p:sldIdLst (the OOXML page order) puts the new page at position 1,
        // while the slide relationship ids stay in part order.
        let ids = sld_id_list(&path);
        assert_eq!(
            ids.iter()
                .map(|entry| entry.r_id.as_str())
                .collect::<Vec<_>>(),
            vec!["rId2", "rId9", "rId3", "rId4"]
        );
        assert_eq!(
            slide_relationship_ids(&path),
            vec!["rId2", "rId3", "rId4", "rId9"]
        );
        let new_page_rel = relationships(&part_text(&path, PRESENTATION_RELS))
            .into_iter()
            .find(|relationship| relationship.id == ids[1].r_id)
            .expect("new page relationship");
        assert!(new_page_rel.target.ends_with("slides/slide4.xml"));
        assert!(part_text(&path, "ppt/slides/slide4.xml").contains("Mid page"));

        // Documented read-face caveat: `PresentationReader` sorts slides by
        // relationship id, so it reports the new page last even though the real
        // page order (p:sldIdLst) has it second. Covered by the read-face
        // follow-up, not by this batch.
        let reader =
            ppt_rs::oxml::presentation::PresentationReader::open(&path.to_string_lossy()[..])
                .expect("read back");
        assert_eq!(reader.slide_count(), 4);
        let titles: Vec<String> = (0..4)
            .map(|index| {
                reader
                    .get_slide(index)
                    .expect("slide")
                    .title
                    .unwrap_or_default()
            })
            .collect();
        assert_eq!(titles, vec!["One", "Two", "Three", ""]);
        assert!(reader
            .get_slide(3)
            .expect("slide")
            .all_text()
            .join(" ")
            .contains("Mid page"));
    }

    #[test]
    fn test_add_slide_avoids_r_id_gaps_and_keeps_foreign_parts() {
        let dir = temp_dir();
        let path = deck_path(&dir);
        write_deck(&path, &[("One", None), ("Two", None), ("Three", None)]);
        renumber_slide_relationships(&path, &["rId41", "rId47", "rId58"]);
        inject_extra_parts(&path);
        let before = parts(&path);

        let elements = elements(r#"[{"type":"text_box","text":"After gaps"}]"#);
        let request = AddSlideRequest {
            title: None,
            content: None,
            slide_index: None,
            layout: None,
            elements: Some(&elements),
            source_slide_index: None,
            notes: None,
        };
        let outcome = add_slide(&path, &request, dir.path()).expect("add_slide");
        assert_eq!(outcome.slide_part, "ppt/slides/slide4.xml");

        let after = parts(&path);
        assert_fidelity(
            &before,
            &after,
            &[
                PRESENTATION_PART,
                PRESENTATION_RELS,
                CONTENT_TYPES_PART,
                "ppt/slides/slide4.xml",
                "ppt/slides/_rels/slide4.xml.rels",
            ],
            &["ppt/slides/slide4.xml", "ppt/slides/_rels/slide4.xml.rels"],
            &[],
        );
        // Foreign parts keep their bytes.
        assert_eq!(after["docProps/tags.xml"], before["docProps/tags.xml"]);
        assert_eq!(after["customXml/item1.xml"], before["customXml/item1.xml"]);
        assert!(part_text(&path, CONTENT_TYPES_PART).contains("PartName=\"/customXml/item1.xml\""));

        // The new relationship id follows the highest existing one (max+1), so
        // it can never collide with a gap or a foreign relationship.
        let rels = relationships(&part_text(&path, PRESENTATION_RELS));
        let new_slide_rel = rels
            .iter()
            .find(|relationship| relationship.target == "slides/slide4.xml")
            .expect("new slide relationship");
        assert_eq!(new_slide_rel.id, "rId59");
        let all_ids: BTreeSet<&str> = rels
            .iter()
            .map(|relationship| relationship.id.as_str())
            .collect();
        assert_eq!(all_ids.len(), rels.len(), "relationship ids must be unique");

        let ids = sld_id_list(&path);
        assert_eq!(ids.len(), 4);
        assert_eq!(ids[3].id, "259");
        let sld_ids: BTreeSet<&str> = ids.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(sld_ids.len(), ids.len(), "sldId ids must be unique");
    }

    #[test]
    fn test_add_slide_works_on_a_hundred_page_deck() {
        let dir = temp_dir();
        let path = deck_path(&dir);
        let titles: Vec<String> = (0..100).map(|index| format!("Page {index}")).collect();
        let slides: Vec<(&str, Option<&str>)> =
            titles.iter().map(|title| (title.as_str(), None)).collect();
        write_deck(&path, &slides);
        assert_eq!(sld_id_list(&path).len(), 100);
        let before = parts(&path);

        let elements = elements(r#"[{"type":"text_box","text":"Page 101"}]"#);
        let request = AddSlideRequest {
            title: None,
            content: None,
            slide_index: None,
            layout: None,
            elements: Some(&elements),
            source_slide_index: None,
            notes: None,
        };
        let outcome = add_slide(&path, &request, dir.path()).expect("add_slide");
        assert_eq!(outcome.slide_part, "ppt/slides/slide101.xml");

        let after = parts(&path);
        assert_fidelity(
            &before,
            &after,
            &[
                PRESENTATION_PART,
                PRESENTATION_RELS,
                CONTENT_TYPES_PART,
                "ppt/slides/slide101.xml",
                "ppt/slides/_rels/slide101.xml.rels",
            ],
            &[
                "ppt/slides/slide101.xml",
                "ppt/slides/_rels/slide101.xml.rels",
            ],
            &[],
        );
        let ids = sld_id_list(&path);
        assert_eq!(ids.len(), 101);
        assert_eq!(ids[100].id, "356");
        assert_eq!(ids[100].r_id, "rId106");
        assert!(part_text(&path, PRESENTATION_PART).contains("rId2"));
    }

    #[test]
    fn test_add_slide_copies_a_source_page_with_its_chart_relationship() {
        let dir = temp_dir();
        let path = deck_path(&dir);
        let chart_elements = elements(
            r#"[{"type":"chart","chart_type":"bar","title":"Sales","categories":["Q1","Q2"],
                 "series":[{"name":"2024","values":[1.0,2.0]}]}]"#,
        );
        let (chart_slide, plan) = pptx_content::apply_elements(
            SlideContent::new("Chart page"),
            Some(&chart_elements),
            0,
            dir.path(),
        )
        .expect("chart mapping");
        let presentation = Presentation::with_title("fixture")
            .add_slide(SlideContent::new("First"))
            .add_slide(chart_slide);
        let bytes = presentation.build().expect("build fixture");
        pptx_content::write_pptx_deck(&path, &bytes, &[None, plan]).expect("write fixture");
        let before = parts(&path);
        assert!(
            before.contains_key("ppt/charts/chart1.xml"),
            "chart part missing"
        );
        assert!(before.contains_key("ppt/charts/_rels/chart1.xml.rels"));

        let request = AddSlideRequest {
            title: None,
            content: None,
            slide_index: None,
            layout: None,
            elements: None,
            source_slide_index: Some(1),
            notes: None,
        };
        let outcome = add_slide(&path, &request, dir.path()).expect("copy slide");
        assert_eq!(outcome.slide_index, 2);
        assert_eq!(outcome.slide_part, "ppt/slides/slide3.xml");

        let after = parts(&path);
        assert_eq!(
            after["ppt/slides/slide3.xml"],
            before["ppt/slides/slide2.xml"]
        );
        assert_fidelity(
            &before,
            &after,
            &[
                PRESENTATION_PART,
                PRESENTATION_RELS,
                CONTENT_TYPES_PART,
                "ppt/slides/slide3.xml",
                "ppt/slides/_rels/slide3.xml.rels",
            ],
            &["ppt/slides/slide3.xml", "ppt/slides/_rels/slide3.xml.rels"],
            &[],
        );

        // Same-package references stay valid: every relationship target of the
        // copy resolves, and every `r:id`/`r:embed` of the copied XML is one of
        // them.
        let copied_rels = part_text(&path, "ppt/slides/_rels/slide3.xml.rels");
        let copied = relationships(&copied_rels);
        assert!(
            copied
                .iter()
                .any(|relationship| relationship.rel_type.ends_with("/chart")),
            "{copied_rels}"
        );
        for relationship in &copied {
            let target = resolve_target("ppt/slides/slide3.xml", &relationship.target)
                .expect("resolvable target");
            assert!(after.contains_key(&target), "missing {target}");
        }
        let rel_ids: BTreeSet<&str> = copied
            .iter()
            .map(|relationship| relationship.id.as_str())
            .collect();
        let copied_xml = part_text(&path, "ppt/slides/slide3.xml");
        for marker in ["r:embed=\"", "r:id=\"", "r:link=\""] {
            for chunk in copied_xml.split(marker).skip(1) {
                let id = &chunk[..chunk.find('"').expect("closing quote")];
                assert!(rel_ids.contains(id), "{id} has no relationship");
            }
        }
        // The chart part is shared, not re-created.
        assert_eq!(
            after["ppt/charts/chart1.xml"],
            before["ppt/charts/chart1.xml"]
        );
    }

    #[test]
    fn test_add_slide_rejects_invalid_combinations() {
        let dir = temp_dir();
        let path = deck_path(&dir);
        write_deck(&path, &[("One", None)]);
        let before = parts(&path);

        let text = elements(r#"[{"type":"text_box","text":"x"}]"#);
        let err = add_slide(
            &path,
            &AddSlideRequest {
                title: None,
                content: None,
                slide_index: None,
                layout: Some("blank"),
                elements: Some(&text),
                source_slide_index: Some(0),
                notes: None,
            },
            dir.path(),
        )
        .expect_err("source + elements must be rejected");
        assert!(err.contains("cannot be combined"), "{err}");

        let err = add_slide(
            &path,
            &AddSlideRequest {
                title: None,
                content: None,
                slide_index: Some(9),
                layout: None,
                elements: Some(&text),
                source_slide_index: None,
                notes: None,
            },
            dir.path(),
        )
        .expect_err("out of range");
        assert!(err.contains("out of range"), "{err}");

        let err = add_slide(
            &path,
            &AddSlideRequest {
                title: None,
                content: None,
                slide_index: None,
                layout: Some("fancy"),
                elements: Some(&text),
                source_slide_index: None,
                notes: None,
            },
            dir.path(),
        )
        .expect_err("invalid layout");
        assert!(err.contains("invalid layout"), "{err}");

        // Every rejected call left the file untouched.
        assert_eq!(changed_parts(&before, &parts(&path)), Vec::<String>::new());
    }

    // ========================================================================
    // fix2-office 批 5b: media transfer (image / chart / embedded workbook)
    // ========================================================================

    /// 1x1 transparent PNG (same fixture the ppt-rs docs use).
    const TINY_PNG_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    fn write_tiny_png(dir: &Path) -> PathBuf {
        use base64::Engine as _;
        let path = dir.join("tiny.png");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(TINY_PNG_BASE64)
            .expect("decode PNG fixture");
        std::fs::write(&path, bytes).expect("write PNG fixture");
        path
    }

    fn json_string(value: &str) -> String {
        serde_json::to_string(value).expect("JSON string")
    }

    #[test]
    fn test_add_slide_transfers_an_image_and_registers_its_content_type() {
        let dir = temp_dir();
        let path = deck_path(&dir);
        write_deck(&path, &[("One", None)]);
        let image_path = write_tiny_png(dir.path());
        let image_bytes = std::fs::read(&image_path).expect("read PNG fixture");
        assert!(!parts(&path).contains_key("ppt/media/image1.png"));
        let before = parts(&path);

        let image_elements = elements(&format!(
            r#"[{{"type":"image","path":{}}}]"#,
            json_string(&image_path.to_string_lossy())
        ));
        let outcome = add_slide(
            &path,
            &AddSlideRequest {
                title: None,
                content: None,
                slide_index: None,
                layout: None,
                elements: Some(&image_elements),
                source_slide_index: None,
                notes: None,
            },
            dir.path(),
        )
        .expect("transfer the image");
        assert_eq!(outcome.slide_part, "ppt/slides/slide2.xml");
        assert_eq!(outcome.transferred_parts, 1);

        let after = parts(&path);
        assert_fidelity(
            &before,
            &after,
            &[
                PRESENTATION_PART,
                PRESENTATION_RELS,
                CONTENT_TYPES_PART,
                "ppt/slides/slide2.xml",
                "ppt/slides/_rels/slide2.xml.rels",
                "ppt/media/image1.png",
            ],
            &[
                "ppt/media/image1.png",
                "ppt/slides/slide2.xml",
                "ppt/slides/_rels/slide2.xml.rels",
            ],
            &[],
        );
        assert_eq!(after["ppt/media/image1.png"], image_bytes);
        assert!(
            part_text(&path, CONTENT_TYPES_PART).contains("Extension=\"png\""),
            "the copied media extension must be declared"
        );

        // The relationship resolves and the copied XML keeps the rId the
        // generated slide references.
        let slide_rels = part_text(&path, "ppt/slides/_rels/slide2.xml.rels");
        let image_relationship = relationships(&slide_rels)
            .into_iter()
            .find(|relationship| relationship.rel_type.ends_with("/image"))
            .expect("image relationship");
        assert_eq!(image_relationship.target, "../media/image1.png");
        let slide_xml = part_text(&path, "ppt/slides/slide2.xml");
        assert!(
            slide_xml.contains(&format!("r:embed=\"{}\"", image_relationship.id)),
            "{slide_xml}"
        );
        let package = open_pptx(&path).expect("open deck");
        validate_references(&package, "ppt/slides/slide2.xml").expect("references resolve");
    }

    #[test]
    fn test_add_slide_transfers_a_chart_and_its_embedded_workbook() {
        let dir = temp_dir();
        let path = deck_path(&dir);
        write_deck(&path, &[("One", None)]);
        let before = parts(&path);

        let chart = elements(
            r#"[{"type":"chart","chart_type":"bar","title":"Sales","categories":["Q1"],"series":[{"name":"2024","values":[1.0]}]}]"#,
        );
        let outcome = add_slide(
            &path,
            &AddSlideRequest {
                title: None,
                content: None,
                slide_index: None,
                layout: None,
                elements: Some(&chart),
                source_slide_index: None,
                notes: None,
            },
            dir.path(),
        )
        .expect("transfer the chart");
        assert_eq!(outcome.transferred_parts, 3);

        let after = parts(&path);
        assert_fidelity(
            &before,
            &after,
            &[
                PRESENTATION_PART,
                PRESENTATION_RELS,
                CONTENT_TYPES_PART,
                "ppt/slides/slide2.xml",
                "ppt/slides/_rels/slide2.xml.rels",
                "ppt/charts/chart1.xml",
                "ppt/charts/_rels/chart1.xml.rels",
                "ppt/embeddings/Microsoft_Excel_Sheet1.xlsx",
            ],
            &[
                "ppt/charts/chart1.xml",
                "ppt/charts/_rels/chart1.xml.rels",
                "ppt/embeddings/Microsoft_Excel_Sheet1.xlsx",
                "ppt/slides/slide2.xml",
                "ppt/slides/_rels/slide2.xml.rels",
            ],
            &[],
        );
        let content_types = part_text(&path, CONTENT_TYPES_PART);
        assert!(
            content_types.contains("PartName=\"/ppt/charts/chart1.xml\""),
            "{content_types}"
        );
        assert!(
            content_types.contains("PartName=\"/ppt/embeddings/Microsoft_Excel_Sheet1.xlsx\""),
            "{content_types}"
        );

        // Slide → chart → embedded workbook: every hop resolves.
        let slide_rels = part_text(&path, "ppt/slides/_rels/slide2.xml.rels");
        let chart_relationship = relationships(&slide_rels)
            .into_iter()
            .find(|relationship| relationship.rel_type.ends_with("/chart"))
            .expect("chart relationship");
        assert_eq!(chart_relationship.target, "../charts/chart1.xml");
        let chart_rels = part_text(&path, "ppt/charts/_rels/chart1.xml.rels");
        let workbook_relationship = relationships(&chart_rels)
            .into_iter()
            .find(|relationship| relationship.rel_type.ends_with("/package"))
            .expect("workbook relationship");
        assert_eq!(
            workbook_relationship.target,
            "../embeddings/Microsoft_Excel_Sheet1.xlsx"
        );
        let chart_xml = part_text(&path, "ppt/charts/chart1.xml");
        assert!(
            chart_xml.contains(&format!("r:id=\"{}\"", workbook_relationship.id)),
            "{chart_xml}"
        );
        let package = open_pptx(&path).expect("open deck");
        validate_references(&package, "ppt/slides/slide2.xml").expect("slide references resolve");
        validate_references(&package, "ppt/charts/chart1.xml").expect("chart references resolve");
    }

    #[test]
    fn test_add_slide_renumbers_transferred_parts_instead_of_overwriting() {
        let dir = temp_dir();
        let path = deck_path(&dir);

        // The deck already owns image1.png, chart1 and its workbook.
        let chart_elements = elements(
            r#"[{"type":"chart","chart_type":"bar","title":"Old","categories":["Q1"],"series":[{"name":"a","values":[1.0]}]}]"#,
        );
        let (chart_slide, plan) = pptx_content::apply_elements(
            SlideContent::new("Chart page"),
            Some(&chart_elements),
            0,
            dir.path(),
        )
        .expect("chart mapping");
        let presentation = Presentation::with_title("fixture")
            .add_slide(SlideContent::new("First"))
            .add_slide(chart_slide);
        let bytes = presentation.build().expect("build fixture");
        pptx_content::write_pptx_deck(&path, &bytes, &[None, plan]).expect("write fixture");
        rewrite_zip(&path, &[], &[("ppt/media/image1.png", b"not really a png")]);

        let before = parts(&path);
        assert!(before.contains_key("ppt/charts/chart1.xml"));
        assert!(before.contains_key("ppt/embeddings/Microsoft_Excel_Sheet1.xlsx"));

        let image_path = write_tiny_png(dir.path());
        let new_elements = elements(&format!(
            r#"[{{"type":"image","path":{}}},{{"type":"chart","chart_type":"pie","categories":["x"],"series":[{{"name":"s","values":[1.0]}}]}}]"#,
            json_string(&image_path.to_string_lossy())
        ));
        let outcome = add_slide(
            &path,
            &AddSlideRequest {
                title: None,
                content: None,
                slide_index: None,
                layout: None,
                elements: Some(&new_elements),
                source_slide_index: None,
                notes: None,
            },
            dir.path(),
        )
        .expect("transfer beside existing parts");
        assert_eq!(outcome.slide_part, "ppt/slides/slide3.xml");

        let after = parts(&path);
        for part in [
            "ppt/media/image2.png",
            "ppt/charts/chart2.xml",
            "ppt/charts/_rels/chart2.xml.rels",
            "ppt/embeddings/Microsoft_Excel_Sheet2.xlsx",
        ] {
            assert!(after.contains_key(part), "missing {part}");
        }
        // The pre-existing parts keep their bytes.
        for part in [
            "ppt/media/image1.png",
            "ppt/charts/chart1.xml",
            "ppt/embeddings/Microsoft_Excel_Sheet1.xlsx",
        ] {
            assert_eq!(after[part], before[part], "{part} must stay untouched");
        }
        // The copied chart points at the renamed workbook.
        let chart_rels = part_text(&path, "ppt/charts/_rels/chart2.xml.rels");
        let workbook = relationships(&chart_rels)
            .into_iter()
            .find(|relationship| relationship.rel_type.ends_with("/package"))
            .expect("workbook relationship");
        assert_eq!(workbook.target, "../embeddings/Microsoft_Excel_Sheet2.xlsx");
        let slide_rels = part_text(&path, "ppt/slides/_rels/slide3.xml.rels");
        assert!(
            relationships(&slide_rels)
                .iter()
                .any(|relationship| relationship.target == "../media/image2.png"),
            "{slide_rels}"
        );
        let package = open_pptx(&path).expect("open deck");
        validate_references(&package, "ppt/slides/slide3.xml").expect("slide references resolve");
        validate_references(&package, "ppt/charts/chart2.xml").expect("chart references resolve");
    }

    // ========================================================================
    // fix2-office 批 6 (F-P12): deck layouts by name
    // ========================================================================

    #[test]
    fn test_add_slide_resolves_deck_layout_names_and_lists_unknown_ones() {
        let dir = temp_dir();
        let path = deck_path(&dir);
        write_deck(&path, &[("One", None)]);

        // A layout name from the deck itself (`p:cSld/@name`), not a crate
        // preset: "Title and Content" is slideLayout2.xml of a ppt-rs deck.
        let request = AddSlideRequest {
            title: None,
            content: None,
            slide_index: None,
            layout: Some("Title and Content"),
            elements: None,
            source_slide_index: None,
            notes: None,
        };
        let outcome = add_slide(&path, &request, dir.path()).expect("deck layout by name");
        assert_eq!(outcome.slide_part, "ppt/slides/slide2.xml");
        let rels = part_text(&path, "ppt/slides/_rels/slide2.xml.rels");
        assert!(rels.contains("../slideLayouts/slideLayout2.xml"), "{rels}");

        // The layout part file name works as well.
        let request = AddSlideRequest {
            title: None,
            content: None,
            slide_index: None,
            layout: Some("slideLayout5.xml"),
            elements: None,
            source_slide_index: None,
            notes: None,
        };
        add_slide(&path, &request, dir.path()).expect("layout by part name");
        let rels = part_text(&path, "ppt/slides/_rels/slide3.xml.rels");
        assert!(rels.contains("../slideLayouts/slideLayout5.xml"), "{rels}");

        // An unknown name fails with the deck's layout list (F-P12) and
        // writes nothing.
        let before = parts(&path);
        let err = add_slide(
            &path,
            &AddSlideRequest {
                title: None,
                content: None,
                slide_index: None,
                layout: Some("Agenda"),
                elements: None,
                source_slide_index: None,
                notes: None,
            },
            dir.path(),
        )
        .expect_err("unknown layout");
        assert!(err.contains("no such slide layout"), "{err}");
        assert!(
            err.contains("Title Slide") && err.contains("ph: "),
            "the error must enumerate the deck layouts: {err}"
        );
        assert!(err.contains("Crate presets"), "{err}");
        assert_eq!(changed_parts(&before, &parts(&path)), Vec::<String>::new());
    }

    #[test]
    fn test_add_slide_with_notes_creates_notes_master_when_missing() {
        let dir = temp_dir();
        let path = deck_path(&dir);
        write_deck(&path, &[("One", None), ("Two", None)]);
        assert!(!parts(&path).contains_key("ppt/notesMasters/notesMaster1.xml"));
        let before_presentation = part_text(&path, PRESENTATION_PART);
        let before = parts(&path);

        let elements = elements(r#"[{"type":"text_box","text":"With notes"}]"#);
        let request = AddSlideRequest {
            title: None,
            content: None,
            slide_index: None,
            layout: None,
            elements: Some(&elements),
            source_slide_index: None,
            notes: Some("speaker text"),
        };
        let outcome = add_slide(&path, &request, dir.path()).expect("add_slide");
        assert_eq!(
            outcome.notes_part.as_deref(),
            Some("ppt/notesSlides/notesSlide1.xml")
        );

        let after = parts(&path);
        assert_fidelity(
            &before,
            &after,
            &[
                PRESENTATION_PART,
                PRESENTATION_RELS,
                CONTENT_TYPES_PART,
                "ppt/slides/slide3.xml",
                "ppt/slides/_rels/slide3.xml.rels",
                "ppt/notesSlides/notesSlide1.xml",
                "ppt/notesSlides/_rels/notesSlide1.xml.rels",
                "ppt/notesMasters/notesMaster1.xml",
                "ppt/notesMasters/_rels/notesMaster1.xml.rels",
            ],
            &[
                "ppt/slides/slide3.xml",
                "ppt/slides/_rels/slide3.xml.rels",
                "ppt/notesSlides/notesSlide1.xml",
                "ppt/notesSlides/_rels/notesSlide1.xml.rels",
                "ppt/notesMasters/notesMaster1.xml",
                "ppt/notesMasters/_rels/notesMaster1.xml.rels",
            ],
            &[],
        );

        // presentation.xml gained the sldId and the notes master list.
        assert_eq!(
            inserted_lines(&before_presentation, &part_text(&path, PRESENTATION_PART)),
            Some(2)
        );
        let presentation = part_text(&path, PRESENTATION_PART);
        assert!(presentation.contains("<p:notesMasterIdLst>"));
        let master_rel = relationships(&part_text(&path, PRESENTATION_RELS))
            .into_iter()
            .find(|relationship| relationship.rel_type.ends_with("/notesMaster"))
            .expect("notes master relationship");
        assert!(presentation.contains(&format!("r:id=\"{}\"", master_rel.id)));
        // The notes master points at the deck's own theme.
        let master_rels = part_text(&path, "ppt/notesMasters/_rels/notesMaster1.xml.rels");
        let theme = find_relationship(&master_rels, "/theme").expect("theme relationship");
        let theme_part = resolve_target("ppt/notesMasters/notesMaster1.xml", &theme.target)
            .expect("resolve theme");
        assert!(after.contains_key(&theme_part), "missing {theme_part}");

        // The slide points at its notes part, and the notes part carries the text.
        let slide_rels = part_text(&path, "ppt/slides/_rels/slide3.xml.rels");
        let notes_rel = find_relationship(&slide_rels, "/notesSlide").expect("notes relationship");
        assert_eq!(notes_rel.target, "../notesSlides/notesSlide1.xml");
        let notes = part_text(&path, "ppt/notesSlides/notesSlide1.xml");
        assert!(notes.contains("speaker text"), "{notes}");
        let notes_rels = part_text(&path, "ppt/notesSlides/_rels/notesSlide1.xml.rels");
        assert!(notes_rels.contains("slides/slide3.xml"));
        assert!(notes_rels.contains("notesMasters/notesMaster1.xml"));
    }

    // ========================================================================
    // move_slide
    // ========================================================================

    #[test]
    fn test_move_slide_reorders_only_the_slide_id_list() {
        let dir = temp_dir();
        let path = deck_path(&dir);
        write_deck(
            &path,
            &[
                ("One", Some("notes one")),
                ("Two", None),
                ("Three", None),
                ("Four", None),
            ],
        );
        inject_extra_parts(&path);
        let before_presentation = part_text(&path, PRESENTATION_PART);
        let before = parts(&path);

        let outcome = move_slide(&path, 0, 2).expect("move");
        assert!(outcome.moved);
        assert_eq!(outcome.slide_count, 4);

        let after = parts(&path);
        assert_fidelity(&before, &after, &[PRESENTATION_PART], &[], &[]);
        assert!(is_line_permutation(
            &before_presentation,
            &part_text(&path, PRESENTATION_PART)
        ));
        let ids = sld_id_list(&path);
        assert_eq!(
            ids.iter()
                .map(|entry| entry.r_id.as_str())
                .collect::<Vec<_>>(),
            vec!["rId3", "rId4", "rId2", "rId5"]
        );
        // Part names and relationship ids are untouched.
        assert_eq!(
            slide_relationship_ids(&path),
            vec!["rId2", "rId3", "rId4", "rId5"]
        );
        assert_eq!(
            before.keys().collect::<Vec<_>>(),
            after.keys().collect::<Vec<_>>()
        );

        // Read-face caveat (see add_slide test): PresentationReader follows the
        // relationship ids, so it still reports the old order.
        let reader =
            ppt_rs::oxml::presentation::PresentationReader::open(&path.to_string_lossy()[..])
                .expect("read back");
        assert_eq!(
            reader.get_slide(0).expect("slide").title.as_deref(),
            Some("One")
        );
    }

    #[test]
    fn test_move_slide_range_errors_and_noop() {
        let dir = temp_dir();
        let path = deck_path(&dir);
        write_deck(&path, &[("One", None), ("Two", None)]);
        let before = parts(&path);

        let outcome = move_slide(&path, 1, 1).expect("noop");
        assert!(!outcome.moved);
        assert_eq!(
            parts(&path),
            before,
            "a no-op move must not rewrite the file"
        );

        let err = move_slide(&path, 0, 5).expect_err("target out of range");
        assert!(err.contains("to_index 5 is out of range"), "{err}");
        let err = move_slide(&path, 5, 0).expect_err("source out of range");
        assert!(err.contains("slide_index 5 is out of range"), "{err}");
        assert_eq!(parts(&path), before);
    }

    // ========================================================================
    // set_notes
    // ========================================================================

    #[test]
    fn test_set_notes_creates_updates_and_clears() {
        let dir = temp_dir();
        let path = deck_path(&dir);
        write_deck(&path, &[("One", Some("original")), ("Two", None)]);

        // Create: page 2 gets a fresh notes part, the notes master already exists.
        let before = parts(&path);
        let outcome = set_notes(&path, 1, "created note").expect("create notes");
        assert!(outcome.created);
        assert!(!outcome.master_added);
        assert_eq!(
            outcome.notes_part.as_deref(),
            Some("ppt/notesSlides/notesSlide2.xml")
        );
        let after = parts(&path);
        assert_fidelity(
            &before,
            &after,
            &[
                CONTENT_TYPES_PART,
                "ppt/slides/_rels/slide2.xml.rels",
                "ppt/notesSlides/notesSlide2.xml",
                "ppt/notesSlides/_rels/notesSlide2.xml.rels",
            ],
            &[
                "ppt/notesSlides/notesSlide2.xml",
                "ppt/notesSlides/_rels/notesSlide2.xml.rels",
            ],
            &[],
        );
        assert!(part_text(&path, "ppt/notesSlides/notesSlide2.xml").contains("created note"));

        // Update: only the existing notes part changes.
        let before = parts(&path);
        let before_notes = part_text(&path, "ppt/notesSlides/notesSlide1.xml");
        let outcome = set_notes(&path, 0, "updated note").expect("update notes");
        assert!(outcome.updated);
        assert_eq!(
            outcome.notes_part.as_deref(),
            Some("ppt/notesSlides/notesSlide1.xml")
        );
        let after = parts(&path);
        assert_fidelity(
            &before,
            &after,
            &["ppt/notesSlides/notesSlide1.xml"],
            &[],
            &[],
        );
        let updated = part_text(&path, "ppt/notesSlides/notesSlide1.xml");
        assert!(updated.contains("updated note"));
        assert!(!updated.contains("<a:t>original</a:t>"));
        // The whole notes slide is preserved apart from the body text.
        assert!(updated.contains("Slide Image Placeholder"));
        assert_eq!(updated.matches("<p:sp>").count(), 3);
        assert_ne!(before_notes, updated);

        // Clear: the notes part, its rels, the slide relationship and the
        // content-type override disappear; the notes master stays.
        let before = parts(&path);
        let outcome = set_notes(&path, 0, "").expect("clear notes");
        assert!(outcome.cleared);
        let after = parts(&path);
        assert_fidelity(
            &before,
            &after,
            &[
                CONTENT_TYPES_PART,
                "ppt/slides/_rels/slide1.xml.rels",
                "ppt/notesSlides/notesSlide1.xml",
                "ppt/notesSlides/_rels/notesSlide1.xml.rels",
            ],
            &[],
            &[
                "ppt/notesSlides/notesSlide1.xml",
                "ppt/notesSlides/_rels/notesSlide1.xml.rels",
            ],
        );
        assert!(!part_text(&path, CONTENT_TYPES_PART).contains("notesSlide1.xml"));
        assert!(!part_text(&path, "ppt/slides/_rels/slide1.xml.rels").contains("notesSlide"));
        assert!(after.contains_key("ppt/notesMasters/notesMaster1.xml"));

        // Clearing a page without notes writes nothing.
        let before = parts(&path);
        let outcome = set_notes(&path, 0, "   ").expect("clear again");
        assert!(!outcome.cleared && !outcome.created && !outcome.updated);
        assert_eq!(parts(&path), before);

        let err = set_notes(&path, 9, "x").expect_err("out of range");
        assert!(err.contains("slide_index 9 is out of range"), "{err}");
    }

    #[test]
    fn test_set_notes_adds_the_notes_master_and_refuses_a_shared_notes_part() {
        let dir = temp_dir();
        let path = deck_path(&dir);
        write_deck(&path, &[("One", None)]);
        assert!(!parts(&path).contains_key("ppt/notesMasters/notesMaster1.xml"));

        let before = parts(&path);
        let outcome = set_notes(&path, 0, "first note").expect("create notes");
        assert!(outcome.created);
        assert!(outcome.master_added);
        let after = parts(&path);
        assert_fidelity(
            &before,
            &after,
            &[
                PRESENTATION_PART,
                PRESENTATION_RELS,
                CONTENT_TYPES_PART,
                "ppt/slides/_rels/slide1.xml.rels",
                "ppt/notesSlides/notesSlide1.xml",
                "ppt/notesSlides/_rels/notesSlide1.xml.rels",
                "ppt/notesMasters/notesMaster1.xml",
                "ppt/notesMasters/_rels/notesMaster1.xml.rels",
            ],
            &[
                "ppt/notesSlides/notesSlide1.xml",
                "ppt/notesSlides/_rels/notesSlide1.xml.rels",
                "ppt/notesMasters/notesMaster1.xml",
                "ppt/notesMasters/_rels/notesMaster1.xml.rels",
            ],
            &[],
        );

        // A notes part shared by two slides is never removed (safety guard).
        let shared = dir.path().join("shared.pptx");
        write_deck(&shared, &[("One", Some("one")), ("Two", None)]);
        let slide2_rels_path = "ppt/slides/_rels/slide2.xml.rels";
        let slide2_rels = part_text(&shared, slide2_rels_path);
        let shared_rels = slide2_rels.replacen(
            "</Relationships>",
            &format!(
                "<Relationship Id=\"rId2\" Type=\"{RELATIONSHIP_PREFIX}/notesSlide\" Target=\"../notesSlides/notesSlide1.xml\"/>\n</Relationships>"
            ),
            1,
        );
        rewrite_zip(&shared, &[(slide2_rels_path, shared_rels.as_str())], &[]);
        let err = set_notes(&shared, 0, "").expect_err("shared notes part");
        assert!(err.contains("more than one slide"), "{err}");
        assert!(
            parts(&shared).contains_key("ppt/notesSlides/notesSlide1.xml"),
            "the shared notes part must survive a rejected clear"
        );
    }

    // ========================================================================
    // Conflict matrix: every operation on a deck that combines the plan's four
    // fixtures (notes, chart, relationship-id gap, foreign parts)
    // ========================================================================

    /// Deck for the matrix test: page 1 carries notes, page 3 carries a chart,
    /// the slide relationships have gaps, and foreign parts plus their
    /// overrides are present (§9.1 ①②③ combined).
    fn hostile_deck(dir: &tempfile::TempDir) -> PathBuf {
        let path = deck_path(dir);
        let chart_elements = elements(
            r#"[{"type":"chart","chart_type":"bar","title":"Sales","categories":["Q1"],"series":[{"name":"2024","values":[1.0]}]}]"#,
        );
        let (chart_slide, plan) = pptx_content::apply_elements(
            SlideContent::new("Chart page"),
            Some(&chart_elements),
            0,
            dir.path(),
        )
        .expect("chart mapping");
        let first = SlideContent::new("One")
            .add_bullet("b")
            .notes("page one notes");
        let presentation = Presentation::with_title("fixture")
            .add_slide(first)
            .add_slide(SlideContent::new("Two"))
            .add_slide(chart_slide);
        let bytes = presentation.build().expect("build fixture");
        pptx_content::write_pptx_deck(&path, &bytes, &[None, None, plan]).expect("write fixture");
        // Large ids keep the gaps away from the generator's own `rId1..N`
        // range (renumbering onto an id the deck already uses would build an
        // invalid fixture, not a conflict regression).
        renumber_slide_relationships(&path, &["rId41", "rId47", "rId58"]);
        inject_extra_parts(&path);
        path
    }

    /// Every relationship id of every `.rels` part and every `p:sldId/@id` is
    /// unique (the R-2 conflict regression).
    fn assert_relationship_ids_unique(path: &Path) {
        for (name, bytes) in parts(path) {
            if !name.ends_with(".rels") {
                continue;
            }
            let text = String::from_utf8_lossy(&bytes);
            let ids: Vec<String> = relationships(&text)
                .into_iter()
                .map(|relationship| relationship.id)
                .collect();
            let unique: BTreeSet<&String> = ids.iter().collect();
            assert_eq!(
                unique.len(),
                ids.len(),
                "duplicate relationship id in {name}"
            );
        }
        let ids = sld_id_list(path);
        let unique: BTreeSet<&str> = ids.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(unique.len(), ids.len(), "duplicate p:sldId/@id");
    }

    /// Package-level consistency of a deck after `delete_slide` (修正轮 P0-1
    /// 的断言口径): `presentation.xml` is well-formed, every `p:sldId` resolves
    /// to a distinct part that exists, no slide relationship is left dangling
    /// and the remaining pages carry `expected_pages` in page order.
    fn assert_delete_consistency(path: &Path, expected_pages: &[&str]) {
        let presentation = part_text(path, PRESENTATION_PART);
        XmlParser::parse_str(&presentation).expect("presentation.xml stays well-formed");
        let ids = parse_sld_ids(&presentation).expect("sldIdLst");
        assert_eq!(ids.len(), expected_pages.len(), "page count");
        let rels = relationships(&part_text(path, PRESENTATION_RELS));
        let snapshot = parts(path);
        let mut targets = BTreeSet::new();
        let mut paths = Vec::new();
        for entry in &ids {
            let relationship = rels
                .iter()
                .find(|relationship| relationship.id == entry.r_id)
                .unwrap_or_else(|| panic!("p:sldId r:id '{}' has no relationship", entry.r_id));
            let target = resolve_target(PRESENTATION_PART, &relationship.target)
                .unwrap_or_else(|| panic!("unresolvable slide target '{}'", relationship.target));
            assert!(
                snapshot.contains_key(&target),
                "missing slide part {target}"
            );
            assert!(
                targets.insert(target.clone()),
                "two slide relationships point at {target}"
            );
            paths.push(target);
        }
        for relationship in &rels {
            if relationship.rel_type.ends_with("/slide") {
                assert!(
                    ids.iter().any(|entry| entry.r_id == relationship.id),
                    "orphan slide relationship {}",
                    relationship.id
                );
            }
        }
        for (part, expected) in paths.iter().zip(expected_pages.iter()) {
            let xml = String::from_utf8(snapshot[part].clone()).expect("slide XML is UTF-8");
            assert!(xml.contains(expected), "{part} lost '{expected}'");
        }
        assert_relationship_ids_unique(path);
    }

    #[test]
    fn test_delete_slide_keeps_the_package_consistent_at_every_position() {
        let titles = ["One", "Two", "Three"];
        for position in [0usize, 1, 2] {
            let dir = temp_dir();
            let path = deck_path(&dir);
            write_deck(
                &path,
                &[
                    ("One", None),
                    ("Two", Some("speaker notes")),
                    ("Three", None),
                ],
            );
            let before = parts(&path);
            let slide_part = format!("ppt/slides/slide{}.xml", position + 1);
            let slide_rels = rels_path_for_part(&slide_part);
            // The notes part this page owns (only the middle page has one).
            let notes: Vec<String> = relationships(
                &String::from_utf8(before[&slide_rels].clone()).expect("slide rels are UTF-8"),
            )
            .into_iter()
            .filter(|relationship| relationship.rel_type.ends_with("/notesSlide"))
            .filter_map(|relationship| resolve_target(&slide_part, &relationship.target))
            .collect();

            let outcome = delete_slide(&path, position).expect("delete the page");
            assert_eq!(outcome.slide_part, slide_part);
            assert_eq!(outcome.notes_part, notes.first().cloned());

            let after = parts(&path);
            let mut expected_removed = vec![slide_part.clone(), slide_rels.clone()];
            for notes_part in &notes {
                expected_removed.push(notes_part.clone());
                let notes_rels = rels_path_for_part(notes_part);
                if before.contains_key(&notes_rels) {
                    expected_removed.push(notes_rels);
                }
            }
            let removed: Vec<&str> = expected_removed.iter().map(String::as_str).collect();
            let mut expected_changed =
                vec![PRESENTATION_PART, PRESENTATION_RELS, CONTENT_TYPES_PART];
            expected_changed.extend(removed.iter().copied());
            assert_fidelity(&before, &after, &expected_changed, &[], &removed);

            let expected_pages: Vec<&str> = titles
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != position)
                .map(|(_, title)| *title)
                .collect();
            assert_delete_consistency(&path, &expected_pages);
            let package = open_pptx(&path).expect("open deck");
            validate_slide_relationships(&package).expect("slide relationships stay consistent");
            validate_references(&package, PRESENTATION_PART).expect("references resolve");
        }
    }

    #[test]
    fn test_delete_slide_refuses_an_unresolvable_deck_without_writing() {
        let dir = temp_dir();
        let path = deck_path(&dir);
        write_deck(&path, &[("One", None), ("Two", None)]);
        // A deck whose slide relationship points at a missing part cannot be
        // addressed page-wise: the call must fail loudly and leave it alone.
        let rels = part_text(&path, PRESENTATION_RELS).replace(
            "Target=\"slides/slide2.xml\"",
            "Target=\"slides/slide9.xml\"",
        );
        rewrite_zip(&path, &[(PRESENTATION_RELS, rels.as_str())], &[]);
        let before = parts(&path);
        let err = delete_slide(&path, 0).expect_err("unresolvable page part");
        assert!(err.contains("nothing was written"), "{err}");
        assert_eq!(changed_parts(&before, &parts(&path)), Vec::<String>::new());
    }

    #[test]
    fn test_conflict_matrix_runs_every_operation_on_a_hostile_deck() {
        let dir = temp_dir();
        let path = hostile_deck(&dir);
        let baseline = parts(&path);
        assert!(baseline.contains_key("ppt/charts/chart1.xml"));
        assert!(baseline.contains_key("ppt/notesSlides/notesSlide1.xml"));
        assert!(baseline.contains_key("docProps/tags.xml"));

        // ① add_slide: append a slide that also gets notes.
        let before = parts(&path);
        let new_elements = elements(r#"[{"type":"text_box","text":"Matrix page"}]"#);
        let outcome = add_slide(
            &path,
            &AddSlideRequest {
                title: None,
                content: None,
                slide_index: None,
                layout: None,
                elements: Some(&new_elements),
                source_slide_index: None,
                notes: Some("matrix notes"),
            },
            dir.path(),
        )
        .expect("add_slide");
        assert_eq!(outcome.slide_index, 3);
        assert_eq!(outcome.slide_part, "ppt/slides/slide4.xml");
        assert_eq!(
            outcome.notes_part.as_deref(),
            Some("ppt/notesSlides/notesSlide2.xml")
        );
        let after = parts(&path);
        assert_fidelity(
            &before,
            &after,
            &[
                PRESENTATION_PART,
                PRESENTATION_RELS,
                CONTENT_TYPES_PART,
                "ppt/slides/slide4.xml",
                "ppt/slides/_rels/slide4.xml.rels",
                "ppt/notesSlides/notesSlide2.xml",
                "ppt/notesSlides/_rels/notesSlide2.xml.rels",
            ],
            &[
                "ppt/slides/slide4.xml",
                "ppt/slides/_rels/slide4.xml.rels",
                "ppt/notesSlides/notesSlide2.xml",
                "ppt/notesSlides/_rels/notesSlide2.xml.rels",
            ],
            &[],
        );
        for part in registration_parts() {
            assert!(
                changed_parts(&before, &after).contains(&part),
                "add_slide must register {part}"
            );
        }
        assert_eq!(
            after["ppt/charts/chart1.xml"],
            baseline["ppt/charts/chart1.xml"]
        );
        assert_eq!(
            after["ppt/notesSlides/notesSlide1.xml"],
            baseline["ppt/notesSlides/notesSlide1.xml"]
        );
        assert_eq!(after["docProps/tags.xml"], baseline["docProps/tags.xml"]);
        assert_relationship_ids_unique(&path);

        // ② add_slide in the middle, then move that page to the front.
        let before = parts(&path);
        let mid_elements = elements(r#"[{"type":"text_box","text":"Mid page"}]"#);
        let outcome = add_slide(
            &path,
            &AddSlideRequest {
                title: None,
                content: None,
                slide_index: Some(1),
                layout: Some("blank"),
                elements: Some(&mid_elements),
                source_slide_index: None,
                notes: None,
            },
            dir.path(),
        )
        .expect("mid-deck add_slide");
        assert_eq!(outcome.slide_part, "ppt/slides/slide5.xml");
        let after = parts(&path);
        assert_fidelity(
            &before,
            &after,
            &[
                PRESENTATION_PART,
                PRESENTATION_RELS,
                CONTENT_TYPES_PART,
                "ppt/slides/slide5.xml",
                "ppt/slides/_rels/slide5.xml.rels",
            ],
            &["ppt/slides/slide5.xml", "ppt/slides/_rels/slide5.xml.rels"],
            &[],
        );
        assert_relationship_ids_unique(&path);

        let before = parts(&path);
        let outcome = move_slide(&path, 1, 0).expect("move_slide");
        assert!(outcome.moved);
        assert_eq!(outcome.slide_count, 5);
        let after = parts(&path);
        assert_fidelity(&before, &after, &[PRESENTATION_PART], &[], &[]);
        assert_relationship_ids_unique(&path);

        // ③ set_notes: create, update, clear — each on a deck that already
        // holds a notes part and a chart. Index 0 is the slide added in step ②
        // (slide5.xml, no notes yet); index 1 is the original page 1
        // (slide1.xml), whose notes part is notesSlide1.xml.
        let before = parts(&path);
        let outcome = set_notes(&path, 0, "brand new note").expect("create notes");
        assert!(outcome.created);
        let after = parts(&path);
        assert_eq!(
            changed_parts(&before, &after),
            names(&[
                CONTENT_TYPES_PART,
                "ppt/notesSlides/notesSlide3.xml",
                "ppt/notesSlides/_rels/notesSlide3.xml.rels",
                "ppt/slides/_rels/slide5.xml.rels",
            ])
        );
        assert_relationship_ids_unique(&path);

        // Index 1 is the original page 1 (slide1.xml) after the move above, so
        // its notes part is notesSlide1.xml.
        let before = parts(&path);
        let outcome = set_notes(&path, 1, "rewritten note").expect("update notes");
        assert!(outcome.updated);
        assert_eq!(
            changed_parts(&before, &parts(&path)),
            vec!["ppt/notesSlides/notesSlide1.xml".to_string()]
        );
        assert!(part_text(&path, "ppt/notesSlides/notesSlide1.xml").contains("rewritten note"));

        let before = parts(&path);
        let outcome = set_notes(&path, 1, "").expect("clear notes");
        assert!(outcome.cleared);
        let after = parts(&path);
        assert_fidelity(
            &before,
            &after,
            &[
                CONTENT_TYPES_PART,
                "ppt/slides/_rels/slide1.xml.rels",
                "ppt/notesSlides/notesSlide1.xml",
                "ppt/notesSlides/_rels/notesSlide1.xml.rels",
            ],
            &[],
            &[
                "ppt/notesSlides/notesSlide1.xml",
                "ppt/notesSlides/_rels/notesSlide1.xml.rels",
            ],
        );
        assert!(!after.contains_key("ppt/notesSlides/notesSlide1.xml"));
        assert_eq!(
            after["ppt/charts/chart1.xml"],
            baseline["ppt/charts/chart1.xml"]
        );
        assert_eq!(after["docProps/tags.xml"], baseline["docProps/tags.xml"]);
        assert!(after.contains_key("customXml/item1.xml"));
        assert_relationship_ids_unique(&path);

        // The page list of the deck reads back consistently.
        let reader =
            ppt_rs::oxml::presentation::PresentationReader::open(&path.to_string_lossy()[..])
                .expect("read back");
        assert_eq!(reader.slide_count(), 5);
    }

    #[test]
    fn test_add_slide_supports_every_layout_name() {
        let dir = temp_dir();
        let path = deck_path(&dir);
        write_deck(&path, &[("Base", None)]);
        for layout in [
            "centeredTitle",
            "titleAndContent",
            "twoColumn",
            "sectionHeader",
            "blank",
            "titleOnly",
            "titleAndBigContent",
        ] {
            let before = parts(&path);
            let outcome = add_slide(
                &path,
                &AddSlideRequest {
                    title: None,
                    content: None,
                    slide_index: None,
                    layout: Some(layout),
                    elements: None,
                    source_slide_index: None,
                    notes: None,
                },
                dir.path(),
            )
            .unwrap_or_else(|e| panic!("layout {layout}: {e}"));
            assert!(outcome.slide_part.starts_with("ppt/slides/slide"));
            let after = parts(&path);
            assert_eq!(
                removed_parts(&before, &after),
                Vec::<String>::new(),
                "layout {layout}"
            );
            // The new page's relationship part resolves its layout to a part
            // that exists in the deck.
            let layout_relationship = find_relationship(
                &part_text(&path, &rels_path_for_part(&outcome.slide_part)),
                "/slideLayout",
            )
            .expect("layout relationship");
            let layout_target = resolve_target(&outcome.slide_part, &layout_relationship.target)
                .expect("layout target resolves");
            assert!(
                after.contains_key(&layout_target),
                "missing {layout_target}"
            );
            assert_relationship_ids_unique(&path);
        }
        assert_eq!(sld_id_list(&path).len(), 8);
    }
}
