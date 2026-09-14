use crate::mcp::tools::edit::FileEditResult;
use crate::mcp::tools::office::docx_content::{self, ContentBlock, TableOptions};
use crate::mcp::tools::office::{
    CharRange, DocProperties, FormatTarget, ImageOptions, OfficeParams, ParagraphFormatSpec,
    TextFormatSpec,
};
use crate::tool_err;
use crate::utils::file_utils::strip_unc_prefix;
use std::io::Write;
use std::path::Path;

/// Atomically write data to `path` via a temporary file in the same directory.
fn atomic_write(path: &Path, data: &[u8]) -> Result<(), std::io::Error> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(data)?;
    let temp_path = temp.into_temp_path();
    std::fs::rename(&temp_path, path)?;
    Ok(())
}

// ============================================================================
// Document properties (§5.10): zip-level rewrite of docProps/core.xml (+app.xml)
// ============================================================================
//
// DOCX and PPTX share this engine: `set_properties` and the `create` property
// fix both replace exactly one (or two) package parts and copy every other part
// byte for byte — no docx-rs/ppt-rs read→write round trip, so nothing else in
// the package (theme, comments, unknown parts) is lost.

/// Package part holding the core properties.
const CORE_PROPS_PART: &str = "docProps/core.xml";
/// Package part holding the extended (app) properties.
const APP_PROPS_PART: &str = "docProps/app.xml";

const DC_NAMESPACE: &str = "http://purl.org/dc/elements/1.1/";
const CP_NAMESPACE: &str =
    "http://schemas.openxmlformats.org/package/2006/metadata/core-properties";
const DCTERMS_NAMESPACE: &str = "http://purl.org/dc/terms/";
const XSI_NAMESPACE: &str = "http://www.w3.org/2001/XMLSchema-instance";
const EXTENDED_PROPS_NAMESPACE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/extended-properties";

/// Values written by [`rewrite_document_properties`].
pub(crate) struct PropertyUpdates<'a> {
    /// Property values; empty/blank fields are skipped.
    pub properties: &'a DocProperties,
    /// `dcterms:created`/`dcterms:modified` as an RFC 3339 UTC timestamp
    /// (`W3CDTF`). `None` keeps the timestamps of the document untouched.
    pub timestamp: Option<&'a str>,
    /// Creator used when `properties.author` is absent. The `create` path uses
    /// a human default here so new files never carry a writer's implementation
    /// name (`unknown`, `pptx-rs`); `set_properties` leaves it empty and thus
    /// keeps the existing creator when no author is given.
    pub creator_fallback: &'a str,
}

/// Rewrites `docProps/core.xml` (and `docProps/app.xml` when `category` is
/// given) in place, keeping every other package part byte for byte.
///
/// Returns the names of the updated fields (for the response `preview`). A
/// package without the target part is reported as an error and left untouched
/// (§5.10: never invent missing parts, never touch `[Content_Types].xml`).
pub(crate) fn rewrite_document_properties(
    path: &Path,
    updates: &PropertyUpdates<'_>,
) -> Result<Vec<String>, String> {
    let data = std::fs::read(path).map_err(|e| tool_err!("read Office file", e))?;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data))
        .map_err(|e| tool_err!("open Office package", e))?;

    let mut core = read_zip_part(&mut archive, CORE_PROPS_PART)?.ok_or_else(|| {
        format!(
            "The package has no '{}' part (unexpected document structure); nothing was modified.",
            CORE_PROPS_PART
        )
    })?;

    let properties = updates.properties;
    let mut updated: Vec<String> = Vec::new();

    let dc = required_prefix(&core, DC_NAMESPACE, CORE_PROPS_PART)?;
    let cp = required_prefix(&core, CP_NAMESPACE, CORE_PROPS_PART)?;

    let author = non_empty(properties.author.as_deref());
    let creator = author.or_else(|| non_empty(Some(updates.creator_fallback)));
    if let Some(creator) = creator {
        set_element(
            &mut core,
            &qualified(&dc, "creator"),
            creator,
            "",
            CORE_PROPS_PART,
        )?;
        set_element(
            &mut core,
            &qualified(&cp, "lastModifiedBy"),
            creator,
            "",
            CORE_PROPS_PART,
        )?;
        updated.push("creator".to_string());
    }

    for (field, local) in [
        ("title", "title"),
        ("subject", "subject"),
        ("comments", "description"),
    ] {
        let value = match field {
            "title" => properties.title.as_deref(),
            "subject" => properties.subject.as_deref(),
            _ => properties.comments.as_deref(),
        };
        if let Some(value) = non_empty(value) {
            set_element(
                &mut core,
                &qualified(&dc, local),
                value,
                "",
                CORE_PROPS_PART,
            )?;
            updated.push(field.to_string());
        }
    }

    if let Some(keywords) = non_empty(properties.keywords.as_deref()) {
        set_element(
            &mut core,
            &qualified(&cp, "keywords"),
            keywords,
            "",
            CORE_PROPS_PART,
        )?;
        updated.push("keywords".to_string());
    }

    if let Some(timestamp) = non_empty(updates.timestamp) {
        let attributes = match namespace_prefix(&core, XSI_NAMESPACE) {
            Some(xsi) => match namespace_prefix(&core, DCTERMS_NAMESPACE) {
                Some(dcterms) => {
                    format!(r#" {xsi}:type="{dcterms}:W3CDTF""#)
                }
                None => String::new(),
            },
            None => String::new(),
        };
        for local in ["created", "modified"] {
            let dcterms = required_prefix(&core, DCTERMS_NAMESPACE, CORE_PROPS_PART)?;
            set_element(
                &mut core,
                &qualified(&dcterms, local),
                timestamp,
                &attributes,
                CORE_PROPS_PART,
            )?;
        }
        updated.push("created".to_string());
        updated.push("modified".to_string());
    }

    let mut replacements: Vec<(&str, String)> = vec![(CORE_PROPS_PART, core)];

    let app = if let Some(category) = non_empty(properties.category.as_deref()) {
        let mut app = read_zip_part(&mut archive, APP_PROPS_PART)?.ok_or_else(|| {
            format!(
                "The package has no '{}' part (unexpected document structure); nothing was modified.",
                APP_PROPS_PART
            )
        })?;
        let extended = required_prefix(&app, EXTENDED_PROPS_NAMESPACE, APP_PROPS_PART)?;
        set_element(
            &mut app,
            &qualified(&extended, "Category"),
            category,
            "",
            APP_PROPS_PART,
        )?;
        updated.push("category".to_string());
        Some(app)
    } else {
        None
    };
    if let Some(app) = app.as_ref() {
        replacements.push((APP_PROPS_PART, app.clone()));
    }

    let output = copy_package_replacing(&mut archive, &replacements)?;
    atomic_write(path, &output).map_err(|e| super::save_failure(path, &e))?;
    Ok(updated)
}

/// Reads a package part as UTF-8 text (`Ok(None)` when the part is absent).
fn read_zip_part<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    part: &str,
) -> Result<Option<String>, String> {
    let mut file = match archive.by_name(part) {
        Ok(file) => file,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(tool_err!(format!("read package part '{}'", part), e)),
    };
    let mut text = String::new();
    std::io::Read::read_to_string(&mut file, &mut text)
        .map_err(|e| tool_err!(format!("decode package part '{}'", part), e))?;
    Ok(Some(text))
}

/// Writes a new package with `replaced` parts swapped in; all other entries are
/// copied byte for byte (same compression method).
fn copy_package_replacing<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    replaced: &[(&str, String)],
) -> Result<Vec<u8>, String> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| tool_err!("read package entry", e))?;
        let name = entry.name().to_string();
        if replaced.iter().any(|(part, _)| *part == name) {
            continue;
        }
        let mut options = zip::write::SimpleFileOptions::default()
            .compression_method(entry.compression())
            .unix_permissions(entry.unix_mode().unwrap_or(0o644));
        // P3-2 (fix round): copied entries keep their original DOS timestamp so
        // the untouched parts stay as close to the original package as possible.
        if let Some(modified) = entry.last_modified() {
            options = options.last_modified_time(modified);
        }
        if entry.is_dir() {
            writer
                .add_directory(name, options)
                .map_err(|e| tool_err!("write package directory", e))?;
            continue;
        }
        writer
            .start_file(name, options)
            .map_err(|e| tool_err!("write package entry", e))?;
        std::io::copy(&mut entry, &mut writer).map_err(|e| tool_err!("copy package entry", e))?;
    }
    for (part, text) in replaced {
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        writer
            .start_file(*part, options)
            .map_err(|e| tool_err!(format!("write package part '{}'", part), e))?;
        writer
            .write_all(text.as_bytes())
            .map_err(|e| tool_err!(format!("write package part '{}'", part), e))?;
    }
    let cursor = writer
        .finish()
        .map_err(|e| tool_err!("finish Office package", e))?;
    Ok(cursor.into_inner())
}

/// Prefix bound to a namespace in the part's root element (`""` for a default
/// namespace). `None` means the namespace is not declared.
fn namespace_prefix(xml: &str, namespace: &str) -> Option<String> {
    if xml.contains(&format!(r#"xmlns="{namespace}""#)) {
        return Some(String::new());
    }
    let marker = format!(r#""{namespace}""#);
    let mut offset = 0usize;
    while let Some(index) = xml[offset..].find(&marker) {
        let absolute = offset + index;
        if let Some(attribute_start) = xml[..absolute].rfind("xmlns:") {
            let tail = &xml[attribute_start + "xmlns:".len()..absolute];
            if let Some(eq) = tail.find('=') {
                let name = &tail[..eq];
                let value_is_next = tail[eq + 1..].trim().is_empty();
                if value_is_next
                    && !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                {
                    return Some(name.to_string());
                }
            }
        }
        offset = absolute + marker.len();
    }
    None
}

/// Namespace prefix of `part`'s root element, or a loud error.
fn required_prefix(xml: &str, namespace: &str, part: &str) -> Result<String, String> {
    namespace_prefix(xml, namespace).ok_or_else(|| {
        format!(
            "Package part '{}' does not declare the XML namespace '{}'; nothing was modified.",
            part, namespace
        )
    })
}

/// Builds a qualified element name (`creator` for a default namespace).
fn qualified(prefix: &str, local: &str) -> String {
    if prefix.is_empty() {
        local.to_string()
    } else {
        format!("{prefix}:{local}")
    }
}

/// Upserts `<qname>value</qname>` (replacing an existing element's text) and
/// fails loudly when the element cannot be placed.
fn set_element(
    xml: &mut String,
    qname: &str,
    value: &str,
    attributes: &str,
    part: &str,
) -> Result<(), String> {
    let escaped = escape_xml(value);
    let open = format!("<{qname}");
    if let Some(start) = xml.find(&open) {
        let rest = &xml[start + open.len()..];
        let boundary = rest.starts_with('>')
            || rest.starts_with('/')
            || rest.starts_with(|c: char| c.is_whitespace());
        if boundary {
            if let Some(tag_len) = xml[start..].find('>') {
                let tag_end = start + tag_len + 1;
                if xml[start..tag_end].ends_with("/>") {
                    let element = format!("<{qname}{attributes}>{escaped}</{qname}>");
                    xml.replace_range(start..tag_end, &element);
                    return Ok(());
                }
                let close = format!("</{qname}>");
                if let Some(close_offset) = xml[tag_end..].find(&close) {
                    let close_start = tag_end + close_offset;
                    xml.replace_range(tag_end..close_start, &escaped);
                    return Ok(());
                }
            }
        }
    }
    let element = format!("<{qname}{attributes}>{escaped}</{qname}>");
    if let Some(insert_at) = xml.rfind("</") {
        xml.insert_str(insert_at, &element);
        return Ok(());
    }
    // A self-closing root (docx-rs writes `docProps/app.xml` as
    // `<Properties ... />`) has to be opened before a child can be added.
    let trimmed = xml.trim_end().len();
    let self_closing_at = xml[..trimmed].rfind("/>").ok_or_else(|| {
        format!(
            "Package part '{}' has neither a closing nor a self-closing root tag; nothing was modified.",
            part
        )
    })?;
    let tag_start = xml[..self_closing_at].rfind('<').ok_or_else(|| {
        format!(
            "Package part '{}' has no root tag; nothing was modified.",
            part
        )
    })?;
    let root: String = xml[tag_start + 1..self_closing_at]
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != '/')
        .collect();
    if root.is_empty() {
        return Err(format!(
            "Package part '{}' has no root tag; nothing was modified.",
            part
        ));
    }
    xml.replace_range(
        self_closing_at..self_closing_at + 2,
        &format!(">{element}</{root}>"),
    );
    Ok(())
}

/// Minimal XML text escaping for property values.
fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Trimmed view of an optional string (`None` for absent/blank values).
fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

// ============================================================================
// Field-code gate (batch-3 fix round, P1-1)
// ============================================================================

/// Outcome of [`normalize_field_codes`].
#[derive(Default)]
struct FieldCodeScan {
    /// `w:instrText` children converted to the writable carrier.
    converted: usize,
    /// Run children `docx-rs` can read but not write (still panicking on
    /// `build`). Empty for a document this editor can round-trip.
    unwritable: Vec<&'static str>,
}

/// Rewrites the reader-only `RunChild::InstrTextString` into the writable
/// `RunChild::InstrText(InstrText::Unsupported)` carrier.
///
/// `docx-rs 0.4.22` reads the characters of `<w:instrText>` into
/// `RunChild::InstrTextString` (`reader/run.rs:114`) but hits
/// `unreachable!()` on that variant while writing the document back
/// (`documents/elements/run.rs:401`). The `InstrText` API writes exactly the
/// same `<w:instrText>` element via `plain_text`, so the conversion keeps every
/// field (TOC, PAGE, NUMPAGES, PAGEREF, …) intact across a read → edit → pack
/// round trip. Without it a document that carries a page-number footer or a
/// TOC — both of which this tool itself can write — becomes permanently
/// uneditable.
fn normalize_field_codes(docx: &mut docx_rs::Docx) -> FieldCodeScan {
    let mut scan = FieldCodeScan::default();
    for child in &mut docx.document.children {
        scan_document_child(child, &mut scan);
    }
    let section = &mut docx.document.section_property;
    for slot in [
        section.header.as_mut(),
        section.first_header.as_mut(),
        section.even_header.as_mut(),
    ]
    .into_iter()
    .flatten()
    {
        for child in &mut slot.1.children {
            if let docx_rs::HeaderChild::Paragraph(para) = child {
                scan_paragraph(para, &mut scan);
            }
        }
    }
    for slot in [
        section.footer.as_mut(),
        section.first_footer.as_mut(),
        section.even_footer.as_mut(),
    ]
    .into_iter()
    .flatten()
    {
        for child in &mut slot.1.children {
            if let docx_rs::FooterChild::Paragraph(para) = child {
                scan_paragraph(para, &mut scan);
            }
        }
    }
    scan
}

fn scan_document_child(child: &mut docx_rs::DocumentChild, scan: &mut FieldCodeScan) {
    match child {
        docx_rs::DocumentChild::Paragraph(para) => scan_paragraph(para, scan),
        docx_rs::DocumentChild::Table(table) => scan_table(table, scan),
        docx_rs::DocumentChild::StructuredDataTag(tag) => scan_sdt(tag, scan),
        docx_rs::DocumentChild::TableOfContents(toc) => scan_toc(toc, scan),
        _ => {}
    }
}

fn scan_table(table: &mut docx_rs::Table, scan: &mut FieldCodeScan) {
    for row_child in &mut table.rows {
        #[allow(irrefutable_let_patterns)]
        if let docx_rs::TableChild::TableRow(row) = row_child {
            for cell_child in &mut row.cells {
                #[allow(irrefutable_let_patterns)]
                if let docx_rs::TableRowChild::TableCell(cell) = cell_child {
                    for content in &mut cell.children {
                        match content {
                            docx_rs::TableCellContent::Paragraph(para) => scan_paragraph(para, scan),
                            docx_rs::TableCellContent::Table(nested) => scan_table(nested, scan),
                            docx_rs::TableCellContent::StructuredDataTag(tag) => {
                                scan_sdt(tag, scan)
                            }
                            docx_rs::TableCellContent::TableOfContents(toc) => scan_toc(toc, scan),
                        }
                    }
                }
            }
        }
    }
}

fn scan_sdt(tag: &mut docx_rs::StructuredDataTag, scan: &mut FieldCodeScan) {
    for child in &mut tag.children {
        match child {
            docx_rs::StructuredDataTagChild::Run(run) => scan_run(run, scan),
            docx_rs::StructuredDataTagChild::Paragraph(para) => scan_paragraph(para, scan),
            docx_rs::StructuredDataTagChild::Table(table) => scan_table(table, scan),
            docx_rs::StructuredDataTagChild::StructuredDataTag(nested) => scan_sdt(nested, scan),
            _ => {}
        }
    }
}

fn scan_toc(toc: &mut docx_rs::TableOfContents, scan: &mut FieldCodeScan) {
    for content in &mut toc.before_contents {
        if let docx_rs::TocContent::Paragraph(para) = content {
            scan_paragraph(para, scan);
        }
    }
}

fn scan_paragraph(para: &mut docx_rs::Paragraph, scan: &mut FieldCodeScan) {
    for child in &mut para.children {
        match child {
            docx_rs::ParagraphChild::Run(run) => scan_run(run, scan),
            docx_rs::ParagraphChild::Insert(ins) => {
                for child in &mut ins.children {
                    if let docx_rs::InsertChild::Run(run) = child {
                        scan_run(run, scan);
                    }
                }
            }
            docx_rs::ParagraphChild::Delete(del) => {
                for child in &mut del.children {
                    if let docx_rs::DeleteChild::Run(run) = child {
                        scan_run(run, scan);
                    }
                }
            }
            docx_rs::ParagraphChild::MoveFrom(from) => {
                for child in &mut from.children {
                    if let docx_rs::MoveFromChild::Run(run) = child {
                        scan_run(run, scan);
                    }
                }
            }
            docx_rs::ParagraphChild::MoveTo(to) => {
                for child in &mut to.children {
                    if let docx_rs::MoveToChild::Run(run) = child {
                        scan_run(run, scan);
                    }
                }
            }
            docx_rs::ParagraphChild::Hyperlink(link) => {
                for child in &mut link.children {
                    scan_paragraph_child(child, scan);
                }
            }
            docx_rs::ParagraphChild::StructuredDataTag(tag) => scan_sdt(tag, scan),
            _ => {}
        }
    }
}

fn scan_paragraph_child(child: &mut docx_rs::ParagraphChild, scan: &mut FieldCodeScan) {
    match child {
        docx_rs::ParagraphChild::Run(run) => scan_run(run, scan),
        docx_rs::ParagraphChild::StructuredDataTag(tag) => scan_sdt(tag, scan),
        docx_rs::ParagraphChild::Hyperlink(link) => {
            for child in &mut link.children {
                scan_paragraph_child(child, scan);
            }
        }
        _ => {}
    }
}

fn scan_run(run: &mut docx_rs::Run, scan: &mut FieldCodeScan) {
    for child in &mut run.children {
        match child {
            docx_rs::RunChild::InstrTextString(text) => {
                let text = std::mem::take(text);
                *child =
                    docx_rs::RunChild::InstrText(Box::new(docx_rs::InstrText::Unsupported(text)));
                scan.converted += 1;
            }
            docx_rs::RunChild::Shape(_) => scan.unwritable.push("<w:shape> in a run"),
            _ => {}
        }
    }
}

// ---- DOCX string replace (docx-rs based) ----

/// D10: `occurrence` is 1 = replace the first match (the default) and 0 =
/// replace every match; the walk stops as soon as the request is satisfied.
pub(crate) fn edit_docx_string(
    path: &Path,
    old_str: &str,
    new_str: &str,
    occurrence: usize,
) -> Result<(String, usize), String> {
    let data = std::fs::read(path).map_err(|e| tool_err!("read DOCX file", e))?;
    let mut docx = docx_rs::read_docx(&data).map_err(|e| tool_err!("parse DOCX", e))?;

    let mut replaced_count: usize = 0;
    let mut budget = occurrence_budget(occurrence);

    for child in &mut docx.document.children {
        if budget == Some(0) {
            break;
        }
        if let docx_rs::DocumentChild::Paragraph(para) = child {
            replaced_count += replace_paragraph_text(para, old_str, new_str, &mut budget);
        } else if let docx_rs::DocumentChild::Table(table) = child {
            replaced_count += replace_table_text(table, old_str, new_str, &mut budget);
        }
    }

    if replaced_count == 0 {
        return Err(format!(
            "Could not find '{}' in the DOCX document. Please verify the exact text.",
            old_str
        ));
    }

    pack_docx(docx, path)?;

    Ok((
        format!(
            "Replaced {} occurrence(s) of '{}' -> '{}' in DOCX file.",
            replaced_count, old_str, new_str
        ),
        replaced_count,
    ))
}

/// Remaining replacements: `None` = unlimited (occurrence 0), `Some(0)` =
/// stop. Shared by the paragraph/table walks so `occurrence=1` stops at the
/// very first hit in document order.
type ReplaceBudget = Option<usize>;

fn occurrence_budget(occurrence: usize) -> ReplaceBudget {
    (occurrence != 0).then_some(occurrence)
}

fn budget_exhausted(budget: &ReplaceBudget) -> bool {
    *budget == Some(0)
}

fn replace_paragraph_text(
    para: &mut docx_rs::Paragraph,
    old: &str,
    new: &str,
    budget: &mut ReplaceBudget,
) -> usize {
    let mut count = 0;
    for child in &mut para.children {
        if budget_exhausted(budget) {
            break;
        }
        match child {
            docx_rs::ParagraphChild::Run(run) => {
                count += replace_run_text(run, old, new, budget);
            }
            docx_rs::ParagraphChild::Insert(ins) => {
                for ic in &mut ins.children {
                    if let docx_rs::InsertChild::Run(run) = ic {
                        count += replace_run_text(run, old, new, budget);
                    }
                }
            }
            docx_rs::ParagraphChild::Hyperlink(hl) => {
                for hc in &mut hl.children {
                    if let docx_rs::ParagraphChild::Run(run) = hc {
                        count += replace_run_text(run, old, new, budget);
                    }
                }
            }
            _ => {}
        }
    }
    count
}

fn replace_run_text(
    run: &mut docx_rs::Run,
    old: &str,
    new: &str,
    budget: &mut ReplaceBudget,
) -> usize {
    let mut count = 0;
    for child in &mut run.children {
        if budget_exhausted(budget) {
            break;
        }
        if let docx_rs::RunChild::Text(ref mut t) = child {
            if t.text.contains(old) {
                // D10: a run counts as hits, not as one hit.
                let hits = t.text.matches(old).count();
                let allowed = match budget {
                    None => hits,
                    Some(remaining) => hits.min(*remaining),
                };
                if allowed == 0 {
                    continue;
                }
                if allowed == hits {
                    t.text = t.text.replace(old, new);
                } else {
                    t.text = t.text.replacen(old, new, allowed);
                }
                if let Some(remaining) = budget.as_mut() {
                    *remaining -= allowed;
                }
                count += allowed;
            }
        }
    }
    count
}

fn replace_table_text(
    table: &mut docx_rs::Table,
    old: &str,
    new: &str,
    budget: &mut ReplaceBudget,
) -> usize {
    let mut count = 0;
    for row_child in &mut table.rows {
        if budget_exhausted(budget) {
            break;
        }
        #[allow(irrefutable_let_patterns)]
        if let docx_rs::TableChild::TableRow(row) = row_child {
            for cell_child in &mut row.cells {
                if budget_exhausted(budget) {
                    break;
                }
                #[allow(irrefutable_let_patterns)]
                if let docx_rs::TableRowChild::TableCell(cell) = cell_child {
                    for content in &mut cell.children {
                        if let docx_rs::TableCellContent::Paragraph(para) = content {
                            count += replace_paragraph_text(para, old, new, budget);
                        }
                    }
                }
            }
        }
    }
    count
}

// ============================================================================
// Complex DOCX editing
// ============================================================================

pub(crate) fn edit_docx_complex(
    canonical_path: &Path,
    op: &OfficeParams,
    mode: &str,
    working_dir: &Path,
) -> FileEditResult {
    let display_path = strip_unc_prefix(&canonical_path.to_string_lossy());

    match mode {
        "office_insert" => edit_docx_insert(canonical_path, &display_path, op, working_dir),
        "office_replace" => edit_docx_replace(canonical_path, &display_path, op, working_dir),
        "office_delete" => edit_docx_delete(canonical_path, &display_path, op),
        "merge_documents" => edit_docx_merge(canonical_path, &display_path, op, working_dir),
        "office_insert_image" => {
            edit_docx_insert_image(canonical_path, &display_path, op, working_dir)
        }
        "office_format" => edit_docx_format(canonical_path, &display_path, op),
        "office_insert_table" => edit_docx_insert_table(canonical_path, &display_path, op),
        "set_cell" => edit_docx_set_cell(canonical_path, &display_path, op),
        _ => FileEditResult {
            file: display_path,
            success: false,
            error: Some(format!("Unknown DOCX edit mode: {}", mode)),
            mode: Some(mode.to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        },
    }
}

/// Builds a failure result for a DOCX edit mode.
fn edit_failure(display_path: &str, mode: &str, error: String) -> FileEditResult {
    FileEditResult {
        file: display_path.to_string(),
        success: false,
        error: Some(error),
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

/// `true` when a top-level element (paragraph or table) contains `find_text`.
fn child_contains_text(child: &docx_rs::DocumentChild, find_text: &str) -> bool {
    match child {
        docx_rs::DocumentChild::Paragraph(para) => collect_paragraph_text(para).contains(find_text),
        docx_rs::DocumentChild::Table(table) => collect_table_text(table).contains(find_text),
        _ => false,
    }
}

/// Index of the first top-level element whose text contains `find_text`.
fn find_target_index(children: &[docx_rs::DocumentChild], find_text: &str) -> Option<usize> {
    children
        .iter()
        .position(|child| child_contains_text(child, find_text))
}

/// Number of top-level elements whose text contains `find_text` (the replace
/// operation only ever rewrites the first one, so the response reports both).
fn count_target_matches(children: &[docx_rs::DocumentChild], find_text: &str) -> usize {
    children
        .iter()
        .filter(|child| child_contains_text(child, find_text))
        .count()
}

// ============================================================================
// Semantic block replacement (F-D9): location=block_below | block_between
// ============================================================================

/// Heading level of a paragraph (`Heading1`..`Heading9`), `None` for any other
/// or missing style. Table-of-contents paragraphs are not headings.
fn heading_level(paragraph: &docx_rs::Paragraph) -> Option<usize> {
    let style = paragraph.property.style.as_ref()?.val.as_str();
    let level: usize = style.strip_prefix("Heading")?.trim().parse().ok()?;
    (1..=9).contains(&level).then_some(level)
}

/// `true` for a table-of-contents paragraph (Word style ids `TOC1`..`TOC9`);
/// such paragraphs never serve as anchors or block boundaries (§5.8).
fn is_toc_paragraph(paragraph: &docx_rs::Paragraph) -> bool {
    paragraph.property.style.as_ref().is_some_and(|style| {
        style.val.to_ascii_uppercase().starts_with("TOC")
            || style.val.eq_ignore_ascii_case("TableofContents")
    })
}

/// Anchor lookup for the block locations: an exact text match wins over a
/// substring match, and TOC paragraphs are skipped.
fn find_anchor_index(children: &[docx_rs::DocumentChild], text: &str) -> Option<usize> {
    let text_of = |child: &docx_rs::DocumentChild| match child {
        docx_rs::DocumentChild::Paragraph(para) => Some(collect_paragraph_text(para)),
        docx_rs::DocumentChild::Table(table) => Some(collect_table_text(table)),
        _ => None,
    };
    let eligible = |child: &docx_rs::DocumentChild| match child {
        docx_rs::DocumentChild::Paragraph(para) => !is_toc_paragraph(para),
        docx_rs::DocumentChild::Table(_) => true,
        _ => false,
    };
    children
        .iter()
        .enumerate()
        .find(|(_, child)| eligible(child) && text_of(child).is_some_and(|value| value == text))
        .map(|(index, _)| index)
        .or_else(|| {
            children
                .iter()
                .enumerate()
                .find(|(_, child)| {
                    eligible(child) && text_of(child).is_some_and(|value| value.contains(text))
                })
                .map(|(index, _)| index)
        })
}

/// Exclusive end of the block below the heading at `start_idx`: the next
/// heading of the same or a higher level, or the end of the document.
fn block_below_end(children: &[docx_rs::DocumentChild], start_idx: usize, level: usize) -> usize {
    for (offset, child) in children[start_idx + 1..].iter().enumerate() {
        if let docx_rs::DocumentChild::Paragraph(para) = child {
            if heading_level(para).is_some_and(|next| next <= level) {
                return start_idx + 1 + offset;
            }
        }
    }
    children.len()
}

/// Resolves the half-open child range the block location removes (the anchor
/// itself stays in place).
fn block_removal_range(
    children: &[docx_rs::DocumentChild],
    op: &OfficeParams,
    find_text: &str,
) -> Result<(usize, usize), String> {
    let anchor = find_anchor_index(children, find_text).ok_or_else(|| {
        format!(
            "Could not find '{}' in the DOCX document. Please verify the exact text.",
            find_text
        )
    })?;
    match op.location.as_deref().unwrap_or("") {
        "block_below" => {
            let level = match children.get(anchor) {
                Some(docx_rs::DocumentChild::Paragraph(para)) => heading_level(para),
                _ => None,
            };
            let level = level.ok_or_else(|| {
                "location=\"block_below\" requires find_text to match a heading paragraph (Heading1..Heading9)."
                    .to_string()
            })?;
            Ok((anchor + 1, block_below_end(children, anchor, level)))
        }
        "block_between" => {
            let end_text =
                match op.end_text.as_deref().map(str::trim) {
                    Some(text) if !text.is_empty() => text,
                    _ => return Err(
                        "location=\"block_between\" requires end_text (the terminating anchor)."
                            .to_string(),
                    ),
                };
            let end = find_anchor_index(&children[anchor + 1..], end_text)
                .map(|offset| anchor + 1 + offset)
                .ok_or_else(|| {
                    format!(
                        "Could not find the end anchor '{}' after '{}' in the DOCX document.",
                        end_text, find_text
                    )
                })?;
            Ok((anchor + 1, end))
        }
        other => Err(format!(
            "Unsupported block location '{}': use block_below | block_between.",
            other
        )),
    }
}

/// `replace` with `location=block_below|block_between`: the resolved block is
/// removed and the new content (`blocks` or `markdown`) is inserted after the
/// start anchor (§5.8).
fn edit_docx_replace_block(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
    working_dir: &Path,
) -> FileEditResult {
    const MODE: &str = "office_replace";
    let location = op.location.as_deref().unwrap_or("");
    let find_text = match op.find_text.as_deref().map(str::trim) {
        Some(text) if !text.is_empty() => text,
        _ => {
            return edit_failure(
                display_path,
                MODE,
                "find_text is required for the block locations".to_string(),
            )
        }
    };
    if let Err(e) =
        docx_content::reject_markdown_and_blocks(op.markdown.as_deref(), op.blocks.as_deref())
    {
        return edit_failure(display_path, MODE, e);
    }
    let has_content = super::blocks_provided(op.blocks.as_deref())
        || docx_content::non_empty(op.markdown.as_deref()).is_some();
    if !has_content {
        return edit_failure(
            display_path,
            MODE,
            format!("markdown or blocks is required for location=\"{location}\"."),
        );
    }

    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) => return edit_failure(display_path, MODE, tool_err!("read DOCX", e)),
    };
    let mut docx = match docx_rs::read_docx(&data) {
        Ok(docx) => docx,
        Err(e) => return edit_failure(display_path, MODE, tool_err!("parse DOCX", e)),
    };
    let (start, end) = match block_removal_range(&docx.document.children, op, find_text) {
        Ok(range) => range,
        Err(e) => return edit_failure(display_path, MODE, e),
    };
    let new_children = match build_insert_children(&mut docx, op, working_dir) {
        Ok(children) => children,
        Err(e) => return edit_failure(display_path, MODE, e),
    };
    let inserted_count = new_children.len();
    let removed = end.saturating_sub(start);
    docx.document.children.splice(start..end, new_children);

    if let Err(e) = pack_docx(docx, path) {
        return edit_failure(display_path, MODE, e);
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some(MODE.to_string()),
        replacements: Some(1),
        lines: None,
        inserted_lines: Some(inserted_count),
        deleted_lines: Some(removed),
        preview: Some(vec![format!(
            "Replaced the block {} '{}' ({} element(s) removed) with {} block element(s).",
            if location == "block_below" {
                "below"
            } else {
                "between"
            },
            find_text,
            removed,
            inserted_count
        )]),
        total_lines: None,
        created: Some(false),
    }
}

/// `delete` with `location=block_below|block_between`: removes the resolved
/// block without inserting anything.
fn edit_docx_delete_block(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    const MODE: &str = "office_delete";
    let find_text = match op.find_text.as_deref().map(str::trim) {
        Some(text) if !text.is_empty() => text,
        _ => {
            return edit_failure(
                display_path,
                MODE,
                "find_text is required for the block locations".to_string(),
            )
        }
    };
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) => return edit_failure(display_path, MODE, tool_err!("read DOCX", e)),
    };
    let mut docx = match docx_rs::read_docx(&data) {
        Ok(docx) => docx,
        Err(e) => return edit_failure(display_path, MODE, tool_err!("parse DOCX", e)),
    };
    let (start, end) = match block_removal_range(&docx.document.children, op, find_text) {
        Ok(range) => range,
        Err(e) => return edit_failure(display_path, MODE, e),
    };
    let removed = end.saturating_sub(start);
    if removed == 0 {
        return edit_failure(
            display_path,
            MODE,
            format!(
                "The block for '{}' is already empty; nothing to delete.",
                find_text
            ),
        );
    }
    docx.document.children.drain(start..end);

    if let Err(e) = pack_docx(docx, path) {
        return edit_failure(display_path, MODE, e);
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some(MODE.to_string()),
        replacements: Some(1),
        lines: None,
        inserted_lines: Some(0),
        deleted_lines: Some(removed),
        preview: Some(vec![format!(
            "Deleted the block for '{}' ({} element(s)).",
            find_text, removed
        )]),
        total_lines: None,
        created: Some(false),
    }
}

/// Maps `blocks` (or the markdown fallback) into document children and
/// registers the styles/numbering the new content needs on `docx` (only
/// missing definitions are added, §5.4).
fn build_insert_children(
    docx: &mut docx_rs::Docx,
    op: &OfficeParams,
    working_dir: &Path,
) -> Result<Vec<docx_rs::DocumentChild>, String> {
    let blocks: &[ContentBlock] = op.blocks.as_deref().unwrap_or(&[]);
    docx_content::ensure_docx_styles(docx, blocks);
    let Some(blocks) = op.blocks.as_deref() else {
        // D05: markdown images are embedded for real; an image that cannot be
        // embedded is reported instead of being dropped.
        // F3-02: markdown lists become real `w:numPr` lists — the sink
        // registers their definitions on the edited document.
        let (children, warnings) = {
            let mut numbering = docx_content::markdown_list_numbering(docx);
            docx_content::markdown_to_children_with_images(
                op.markdown.as_deref().unwrap_or(""),
                working_dir,
                &mut numbering,
            )?
        };
        if !warnings.is_empty() {
            return Err(warnings.join("; "));
        }
        mark_numbering_relationship(docx, &children);
        return Ok(children);
    };
    let numbering = if docx_content::blocks_need_numbering(blocks) {
        Some(docx_content::ensure_list_numbering(docx, blocks))
    } else {
        None
    };
    let children = docx_content::blocks_to_children(blocks, working_dir, numbering.as_ref())?;
    mark_numbering_relationship(docx, &children);
    Ok(children)
}

/// Registers the numbering relationship when a numbered paragraph really
/// reached the document. `docx-rs` adds it in `Docx::add_paragraph`; the edit
/// faces splice the children into `document.children` directly, so they ask
/// the same question here instead of leaving `word/numbering.xml` unreferenced.
fn mark_numbering_relationship(docx: &mut docx_rs::Docx, children: &[docx_rs::DocumentChild]) {
    if children
        .iter()
        .any(|child| matches!(child, docx_rs::DocumentChild::Paragraph(para) if para.has_numbering))
    {
        docx.document_rels.has_numberings = true;
    }
}

// ============================================================================
// Media byte restore (fix2-office imgfix, P0)
// ============================================================================

/// Reader-side media table: relationship id → original bytes (`Docx.images`).
type ReaderImages<'a> = std::collections::HashMap<&'a str, &'a [u8]>;

/// Re-attaches the media bytes of every picture the reader left empty.
///
/// `read_docx` stores the original media bytes only in the reader-only
/// `Docx.images` list and never writes them back into `Pic.image`, so a plain
/// read→build round trip registers every existing picture as a 0-byte
/// `word/media/*` part. Re-attaching before the package is built is the single
/// point that keeps images alive for every DOCX edit operation.
fn restore_picture_bytes(docx: &mut docx_rs::Docx) {
    if docx.images.is_empty() {
        return;
    }
    // Relationship-id spaces are part-local, so two parts may repeat an id. The
    // reader appends the body part last, so "last entry wins" resolves the body
    // correctly (the merge target pass uses the same rule). For header/footer
    // parts that order proves nothing: an id used in two parts with *different*
    // bytes cannot be told apart from a picture alone, so those stay untouched
    // instead of silently receiving another part's image.
    let mut body: ReaderImages<'_> = std::collections::HashMap::new();
    let mut furniture: ReaderImages<'_> = std::collections::HashMap::new();
    let mut ambiguous: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for (id, _, image, _) in &docx.images {
        if body
            .get(id.as_str())
            .is_some_and(|existing| *existing != image.0.as_slice())
        {
            ambiguous.insert(id.as_str());
        }
        body.insert(id.as_str(), image.0.as_slice());
    }
    for (id, _, image, _) in &docx.images {
        if !ambiguous.contains(id.as_str()) {
            furniture.insert(id.as_str(), image.0.as_slice());
        }
    }

    restore_section_furniture_pictures(&mut docx.document.section_property, &furniture);
    for child in &mut docx.document.children {
        match child {
            docx_rs::DocumentChild::Paragraph(paragraph) => {
                restore_paragraph_pictures(paragraph, &body)
            }
            docx_rs::DocumentChild::Table(table) => restore_table_pictures(table, &body),
            docx_rs::DocumentChild::StructuredDataTag(tag) => restore_sdt_pictures(tag, &body),
            docx_rs::DocumentChild::TableOfContents(toc) => restore_toc_pictures(toc, &body),
            // `Section` children/property are `pub(crate)` in docx-rs and the
            // reader never produces them (writer-only API), so there is nothing
            // reachable to walk.
            docx_rs::DocumentChild::Section(_) => {}
            _ => {}
        }
    }
}

/// Restores one picture: only empty buffers are filled, so freshly inserted
/// images (which still carry their bytes) are left untouched.
fn restore_picture(picture: &mut docx_rs::Pic, images: &ReaderImages<'_>) {
    if picture.image.is_empty() {
        if let Some(bytes) = images.get(picture.id.as_str()) {
            picture.image = bytes.to_vec();
        }
    }
}

/// Restores the default/first/even headers and footers of one section property.
fn restore_section_furniture_pictures(
    property: &mut docx_rs::SectionProperty,
    images: &ReaderImages<'_>,
) {
    for (_, header) in [
        &mut property.header,
        &mut property.first_header,
        &mut property.even_header,
    ]
    .into_iter()
    .flatten()
    {
        restore_header_pictures(header, images);
    }
    for (_, footer) in [
        &mut property.footer,
        &mut property.first_footer,
        &mut property.even_footer,
    ]
    .into_iter()
    .flatten()
    {
        restore_footer_pictures(footer, images);
    }
}

fn restore_header_pictures(header: &mut docx_rs::Header, images: &ReaderImages<'_>) {
    for child in &mut header.children {
        match child {
            docx_rs::HeaderChild::Paragraph(paragraph) => {
                restore_paragraph_pictures(paragraph, images)
            }
            docx_rs::HeaderChild::Table(table) => restore_table_pictures(table, images),
            docx_rs::HeaderChild::StructuredDataTag(tag) => restore_sdt_pictures(tag, images),
        }
    }
}

fn restore_footer_pictures(footer: &mut docx_rs::Footer, images: &ReaderImages<'_>) {
    for child in &mut footer.children {
        match child {
            docx_rs::FooterChild::Paragraph(paragraph) => {
                restore_paragraph_pictures(paragraph, images)
            }
            docx_rs::FooterChild::Table(table) => restore_table_pictures(table, images),
            docx_rs::FooterChild::StructuredDataTag(tag) => restore_sdt_pictures(tag, images),
        }
    }
}

fn restore_paragraph_pictures(paragraph: &mut docx_rs::Paragraph, images: &ReaderImages<'_>) {
    restore_paragraph_child_pictures(&mut paragraph.children, images);
}

fn restore_paragraph_child_pictures(
    children: &mut [docx_rs::ParagraphChild],
    images: &ReaderImages<'_>,
) {
    for child in children {
        match child {
            docx_rs::ParagraphChild::Run(run) => restore_run_pictures(run, images),
            docx_rs::ParagraphChild::Insert(insert) => {
                for inner in &mut insert.children {
                    match inner {
                        docx_rs::InsertChild::Run(run) => restore_run_pictures(run, images),
                        docx_rs::InsertChild::Delete(delete) => {
                            restore_delete_pictures(delete, images)
                        }
                        _ => {}
                    }
                }
            }
            docx_rs::ParagraphChild::Delete(delete) => restore_delete_pictures(delete, images),
            docx_rs::ParagraphChild::MoveFrom(moved) => {
                for inner in &mut moved.children {
                    if let docx_rs::MoveFromChild::Run(run) = inner {
                        restore_run_pictures(run, images);
                    }
                }
            }
            docx_rs::ParagraphChild::MoveTo(moved) => {
                for inner in &mut moved.children {
                    match inner {
                        docx_rs::MoveToChild::Run(run) => restore_run_pictures(run, images),
                        docx_rs::MoveToChild::Delete(delete) => {
                            restore_delete_pictures(delete, images)
                        }
                        _ => {}
                    }
                }
            }
            docx_rs::ParagraphChild::Hyperlink(link) => {
                restore_paragraph_child_pictures(&mut link.children, images)
            }
            docx_rs::ParagraphChild::StructuredDataTag(tag) => restore_sdt_pictures(tag, images),
            _ => {}
        }
    }
}

fn restore_delete_pictures(delete: &mut docx_rs::Delete, images: &ReaderImages<'_>) {
    for inner in &mut delete.children {
        if let docx_rs::DeleteChild::Run(run) = inner {
            restore_run_pictures(run, images);
        }
    }
}

fn restore_run_pictures(run: &mut docx_rs::Run, images: &ReaderImages<'_>) {
    for child in &mut run.children {
        if let docx_rs::RunChild::Drawing(drawing) = child {
            if let Some(docx_rs::DrawingData::Pic(picture)) = &mut drawing.data {
                restore_picture(picture, images);
            }
        }
    }
}

fn restore_sdt_pictures(tag: &mut docx_rs::StructuredDataTag, images: &ReaderImages<'_>) {
    for child in &mut tag.children {
        match child {
            docx_rs::StructuredDataTagChild::Run(run) => restore_run_pictures(run, images),
            docx_rs::StructuredDataTagChild::Paragraph(paragraph) => {
                restore_paragraph_pictures(paragraph, images)
            }
            docx_rs::StructuredDataTagChild::Table(table) => restore_table_pictures(table, images),
            docx_rs::StructuredDataTagChild::StructuredDataTag(nested) => {
                restore_sdt_pictures(nested, images)
            }
            _ => {}
        }
    }
}

fn restore_table_pictures(table: &mut docx_rs::Table, images: &ReaderImages<'_>) {
    for row_child in &mut table.rows {
        let docx_rs::TableChild::TableRow(row) = row_child;
        for cell_child in &mut row.cells {
            let docx_rs::TableRowChild::TableCell(cell) = cell_child;
            for content in &mut cell.children {
                match content {
                    docx_rs::TableCellContent::Paragraph(paragraph) => {
                        restore_paragraph_pictures(paragraph, images)
                    }
                    docx_rs::TableCellContent::Table(nested) => {
                        restore_table_pictures(nested, images)
                    }
                    docx_rs::TableCellContent::StructuredDataTag(tag) => {
                        restore_sdt_pictures(tag, images)
                    }
                    docx_rs::TableCellContent::TableOfContents(toc) => {
                        restore_toc_pictures(toc, images)
                    }
                }
            }
        }
    }
}

fn restore_toc_pictures(toc: &mut docx_rs::TableOfContents, images: &ReaderImages<'_>) {
    for content in toc
        .before_contents
        .iter_mut()
        .chain(toc.after_contents.iter_mut())
    {
        match content {
            docx_rs::TocContent::Paragraph(paragraph) => {
                restore_paragraph_pictures(paragraph, images)
            }
            docx_rs::TocContent::Table(table) => restore_table_pictures(table, images),
        }
    }
}

/// Builds and atomically writes the edited package.
///
/// Every DOCX edit path funnels through here so the reader-only media bytes are
/// re-attached exactly once before `build` registers the media parts.
/// The single choke point of every DOCX write path.
///
/// Normalizing the model here keeps field codes (TOC/PAGE/…, see
/// [`normalize_field_codes`]) alive instead of refusing the document, and turns
/// the remaining upstream `unreachable!()`/`todo!()` writer gaps into a normal
/// `success:false` result before anything is written.
fn pack_docx(mut docx: docx_rs::Docx, path: &Path) -> Result<(), String> {
    let scan = normalize_field_codes(&mut docx);
    if !scan.unwritable.is_empty() {
        return Err(format!(
            "The DOCX document contains elements the DOCX editor cannot round-trip ({}) (docx-rs limitation); the file was not modified. Use operation=\"set_properties\", which works at package level.",
            scan.unwritable.join(", ")
        ));
    }
    restore_picture_bytes(&mut docx);
    let output = docx_content::pack_docx_bytes(docx)?;
    atomic_write(path, &output).map_err(|e| super::save_failure(path, &e))?;
    Ok(())
}

fn edit_docx_insert(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
    working_dir: &Path,
) -> FileEditResult {
    const MODE: &str = "office_insert";
    if let Err(e) =
        docx_content::reject_markdown_and_blocks(op.markdown.as_deref(), op.blocks.as_deref())
    {
        return edit_failure(display_path, MODE, e);
    }
    let has_blocks = op
        .blocks
        .as_deref()
        .is_some_and(|blocks| !blocks.is_empty());
    let has_markdown = op
        .markdown
        .as_deref()
        .is_some_and(|markdown| !markdown.is_empty());
    if !has_blocks && !has_markdown {
        return edit_failure(
            display_path,
            MODE,
            "markdown or blocks is required for office_insert mode".to_string(),
        );
    }

    let find_text = op.find_text.as_deref().unwrap_or("");
    let location = op.location.as_deref().unwrap_or("after");

    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("read DOCX", e)),
                mode: Some("office_insert".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let mut docx = match docx_rs::read_docx(&data) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("parse DOCX", e)),
                mode: Some("office_insert".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };
    let new_children = match build_insert_children(&mut docx, op, working_dir) {
        Ok(children) => children,
        Err(e) => return edit_failure(display_path, "office_insert", e),
    };
    let inserted_count = new_children.len();

    // Handle insert positioning: find target element by text, insert before/after/at end
    let preview_msg = if let Some(index) = op.paragraph_index {
        // r6-office-23 (F-O2): the index anchor addresses the N-th top-level
        // paragraph directly (the same enumeration read_mode=outline reports
        // as [pN]); `location` defaults to `after`, like the find_text path.
        let position = match paragraph_position(&docx.document.children, index) {
            Some(position) => position,
            None => {
                let paragraph_count = count_paragraphs(&docx.document.children);
                return edit_failure(
                    display_path,
                    "office_insert",
                    format!(
                        "paragraph_index {} is out of range (the document has {} paragraph(s)).",
                        index, paragraph_count
                    ),
                );
            }
        };
        match location {
            "before" => {
                docx.document
                    .children
                    .splice(position..position, new_children);
                format!(
                    "Inserted content before paragraph {} in DOCX document.",
                    index
                )
            }
            "after" => {
                docx.document
                    .children
                    .splice(position + 1..position + 1, new_children);
                format!(
                    "Inserted content after paragraph {} in DOCX document.",
                    index
                )
            }
            "replace" => {
                docx.document
                    .children
                    .splice(position..=position, new_children);
                format!("Replaced paragraph {} in DOCX document.", index)
            }
            other => {
                return edit_failure(
                    display_path,
                    "office_insert",
                    format!(
                        "location \"{}\" is not supported with paragraph_index: use before | after | replace.",
                        other
                    ),
                );
            }
        }
    } else if !find_text.is_empty() {
        let target_idx = find_target_index(&docx.document.children, find_text);
        // D01: `location="replace"` replaces the anchor element with the
        // payload. It previously fell into the catch-all branch below, which
        // appended the payload at the end of the document and still reported
        // success — the payload never landed where the caller asked.
        if location == "replace" {
            let Some(target_idx) = target_idx else {
                return edit_failure(
                    display_path,
                    "office_insert",
                    format!(
                        "Could not find '{}' in the DOCX document: location=\"replace\" needs the anchor text to replace. Please verify the exact text.",
                        find_text
                    ),
                );
            };
            docx.document
                .children
                .splice(target_idx..=target_idx, new_children);
            format!("Replaced the element containing '{}' with the inserted content.", find_text)
        } else {
            if !matches!(location, "before" | "after") {
                return edit_failure(
                    display_path,
                    "office_insert",
                    format!(
                        "location \"{}\" is not supported for insert: use before | after | replace.",
                        location
                    ),
                );
            }
            let insert_idx = match location {
                "before" => target_idx.unwrap_or(docx.document.children.len()),
                _ => target_idx
                    .map(|i| i + 1)
                    .unwrap_or(docx.document.children.len()),
            };
            docx.document
                .children
                .splice(insert_idx..insert_idx, new_children);
            if target_idx.is_some() {
                format!(
                    "Inserted content {} text '{}' in DOCX document.",
                    location, find_text
                )
            } else {
                "Inserted content at end of DOCX document.".to_string()
            }
        }
    } else {
        if !matches!(location, "after") {
            return edit_failure(
                display_path,
                "office_insert",
                format!(
                    "location \"{}\" needs find_text or paragraph_index: an insert without an anchor always appends at the end of the document.",
                    location
                ),
            );
        }
        docx.document.children.extend(new_children);
        "Inserted content at end of DOCX document.".to_string()
    };

    if let Err(e) = pack_docx(docx, path) {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(e),
            mode: Some("office_insert".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some("office_insert".to_string()),
        replacements: Some(0),
        lines: None,
        inserted_lines: Some(inserted_count),
        deleted_lines: None,
        preview: Some(vec![preview_msg]),
        total_lines: None,
        created: Some(false),
    }
}

fn edit_docx_replace(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
    working_dir: &Path,
) -> FileEditResult {
    const MODE: &str = "office_replace";
    // r6-office-23 (F-O2): the index anchor replaces the N-th top-level
    // paragraph (the find_text path below is unchanged).
    if let Some(index) = op.paragraph_index {
        return edit_docx_replace_at_index(path, display_path, op, index, working_dir);
    }
    let find_text = match op.find_text.as_deref() {
        Some(t) if !t.is_empty() => t,
        _ => {
            return edit_failure(
                display_path,
                MODE,
                "find_text is required for office_replace mode".to_string(),
            )
        }
    };

    // F-D9: semantic block replacement takes the whole block below/around the
    // anchor, not a single element.
    if matches!(
        op.location.as_deref(),
        Some("block_below" | "block_between")
    ) {
        return edit_docx_replace_block(path, display_path, op, working_dir);
    }

    // D02: a markdown payload is element-replaced content too. It used to fall
    // through to the string path below, which read `new_string` (absent) as the
    // empty string — the anchor was blanked and the payload was dropped.
    if op.blocks.is_some() || docx_content::non_empty(op.markdown.as_deref()).is_some() {
        if op.new_string.is_some() {
            return edit_failure(
                display_path,
                MODE,
                "'blocks'/'markdown' and 'new_string' are mutually exclusive for replace.".to_string(),
            );
        }
        return edit_docx_replace_with_blocks(path, display_path, op, find_text, working_dir);
    }

    let new_text = op.new_string.as_deref().unwrap_or("");

    match edit_docx_string(path, find_text, new_text, 0) {
        Ok((msg, count)) => FileEditResult {
            file: display_path.to_string(),
            success: true,
            error: None,
            mode: Some("office_replace".to_string()),
            replacements: Some(count),
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: Some(vec![msg]),
            total_lines: None,
            created: Some(false),
        },
        Err(e) => edit_failure(display_path, MODE, e),
    }
}

/// `replace` with `paragraph_index` (r6-office-23/F-O2): the N-th top-level
/// paragraph is replaced by `blocks` (element replacement) or by `new_string`
/// (content replacement; the paragraph properties and the first run's
/// character properties are kept, the rule `set_cell` uses for table cells).
fn edit_docx_replace_at_index(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
    index: usize,
    working_dir: &Path,
) -> FileEditResult {
    const MODE: &str = "office_replace";
    let has_blocks = op
        .blocks
        .as_deref()
        .is_some_and(|blocks| !blocks.is_empty());
    if has_blocks && op.new_string.is_some() {
        return edit_failure(
            display_path,
            MODE,
            "'blocks' and 'new_string' are mutually exclusive for replace.".to_string(),
        );
    }
    if !has_blocks && op.new_string.is_none() {
        return edit_failure(
            display_path,
            MODE,
            "'new_string' or 'blocks' is required for replace with paragraph_index.".to_string(),
        );
    }

    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) => return edit_failure(display_path, MODE, tool_err!("read DOCX", e)),
    };
    let mut docx = match docx_rs::read_docx(&data) {
        Ok(docx) => docx,
        Err(e) => return edit_failure(display_path, MODE, tool_err!("parse DOCX", e)),
    };
    let position = match paragraph_position(&docx.document.children, index) {
        Some(position) => position,
        None => {
            let paragraph_count = count_paragraphs(&docx.document.children);
            return edit_failure(
                display_path,
                MODE,
                format!(
                    "paragraph_index {} is out of range (the document has {} paragraph(s)).",
                    index, paragraph_count
                ),
            );
        }
    };

    let preview = if has_blocks {
        let new_children = match build_insert_children(&mut docx, op, working_dir) {
            Ok(children) => children,
            Err(e) => return edit_failure(display_path, MODE, e),
        };
        let inserted_count = new_children.len();
        docx.document
            .children
            .splice(position..=position, new_children);
        format!(
            "Replaced paragraph {} with {} block element(s).",
            index, inserted_count
        )
    } else {
        let paragraph = match docx.document.children.get_mut(position) {
            Some(docx_rs::DocumentChild::Paragraph(paragraph)) => paragraph,
            _ => {
                return edit_failure(
                    display_path,
                    MODE,
                    "paragraph_index does not point to a paragraph".to_string(),
                )
            }
        };
        replace_paragraph_content(paragraph, op.new_string.as_deref().unwrap_or(""));
        format!("Replaced the content of paragraph {}.", index)
    };

    if let Err(e) = pack_docx(docx, path) {
        return edit_failure(display_path, MODE, e);
    }
    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some(MODE.to_string()),
        replacements: Some(1),
        lines: None,
        inserted_lines: None,
        deleted_lines: None,
        preview: Some(vec![preview]),
        total_lines: None,
        created: Some(false),
    }
}

/// Position of the `index`-th top-level paragraph among `children` — the same
/// enumeration `read_mode=outline` reports as `[pN]` (paragraphs inside tables
/// are not counted, tables are addressed separately).
fn paragraph_position(children: &[docx_rs::DocumentChild], index: usize) -> Option<usize> {
    let mut seen = 0usize;
    for (position, child) in children.iter().enumerate() {
        if let docx_rs::DocumentChild::Paragraph(_) = child {
            if seen == index {
                return Some(position);
            }
            seen += 1;
        }
    }
    None
}

/// Replaces the content of one paragraph with a single run holding `text`,
/// keeping the paragraph properties and the first run's character properties.
fn replace_paragraph_content(paragraph: &mut docx_rs::Paragraph, text: &str) {
    let mut run_property = None;
    for child in &paragraph.children {
        if let docx_rs::ParagraphChild::Run(run) = child {
            run_property = Some(run.run_property.clone());
            break;
        }
    }
    let mut run = docx_rs::Run::new().add_text(text);
    if let Some(run_property) = run_property {
        run.run_property = run_property;
    }
    paragraph.children = vec![docx_rs::ParagraphChild::Run(Box::new(run))];
}

/// Number of top-level tables.
fn count_tables(children: &[docx_rs::DocumentChild]) -> usize {
    children
        .iter()
        .filter(|child| matches!(child, docx_rs::DocumentChild::Table(_)))
        .count()
}

/// Mutable access to the `index`-th top-level table (document order).
fn table_at_mut(docx: &mut docx_rs::Docx, index: usize) -> Option<&mut docx_rs::Table> {
    let mut seen = 0usize;
    for child in docx.document.children.iter_mut() {
        if let docx_rs::DocumentChild::Table(table) = child {
            if seen == index {
                return Some(table.as_mut());
            }
            seen += 1;
        }
    }
    None
}

/// One resolved cell address of a DOCX table (M-3).
struct ResolvedCell {
    /// Row entry index (a `tr` of `table.rows`).
    row: usize,
    /// Cell entry index inside `table.rows[row].cells`.
    cell: usize,
    /// Grid column the anchor cell starts at (0-based).
    grid_column: usize,
    /// `true` when the requested address fell inside a merged region.
    moved: bool,
}

/// Grid span of one cell (`w:gridSpan`, default 1). The docx-rs cell property
/// exposes no getters, so the value is read through its serialized form
/// (`{"gridSpan": n, "verticalMerge": "continue" | "restart"}`).
fn cell_grid_span(cell: &docx_rs::TableCell) -> usize {
    serde_json::to_value(&cell.property)
        .ok()
        .and_then(|property| property.get("gridSpan")?.as_u64())
        .map(|span| span as usize)
        .unwrap_or(1)
        .max(1)
}

/// Vertical-merge state of one cell (`"continue"`/`"restart"`, `None` when
/// the cell is not part of a vertical merge).
fn cell_vertical_merge(cell: &docx_rs::TableCell) -> Option<String> {
    serde_json::to_value(&cell.property)
        .ok()?
        .get("verticalMerge")?
        .as_str()
        .map(str::to_string)
}

/// The cell entry of one row that covers the grid column `col_index`
/// (0-based; a `w:gridSpan` cell covers several columns). Returns the entry
/// index and the grid column the cell starts at.
fn grid_cell(
    table: &docx_rs::Table,
    table_index: usize,
    row_index: usize,
    col_index: usize,
) -> Result<(usize, usize), String> {
    let row = docx_content::table_row(table, row_index)?;
    let mut start = 0usize;
    for (cell_index, child) in row.cells.iter().enumerate() {
        let docx_rs::TableRowChild::TableCell(cell) = child;
        let span = cell_grid_span(cell);
        if col_index < start + span {
            return Ok((cell_index, start));
        }
        start += span;
    }
    Err(format!(
        "col_index {} out of range (0-{}) in table {} row {}",
        col_index,
        start.saturating_sub(1),
        table_index,
        row_index
    ))
}

/// Resolves a `(row_index, col_index)` cell address against merged cells
/// (M-3): `col_index` counts grid columns, and an address inside a vertically
/// merged region resolves to the region's anchor (its top `w:vMerge="restart"`
/// cell). For a table without merges this is exactly `rows[row].cells[col]`.
fn resolve_table_cell(
    table: &docx_rs::Table,
    table_index: usize,
    row_index: usize,
    col_index: usize,
) -> Result<ResolvedCell, String> {
    let row_count = table.rows.len();
    if row_index >= row_count {
        return Err(format!(
            "row_index {} out of range (0-{}) in table {}",
            row_index,
            row_count.saturating_sub(1),
            table_index
        ));
    }
    // Vertical merge: while the addressed cell is a `w:vMerge="continue"`
    // entry the anchor sits above it. Every row resolves the same *grid
    // column* on its own layout — a horizontal merge in a row above shifts
    // its cell-entry indices (P1-1), so reusing the addressed row's entry
    // index would climb the wrong column.
    let mut anchor_row = row_index;
    loop {
        let (cell_index, _) = grid_cell(table, table_index, anchor_row, col_index)?;
        let row = docx_content::table_row(table, anchor_row)?;
        let cell = match row.cells.get(cell_index) {
            Some(docx_rs::TableRowChild::TableCell(cell)) => cell,
            _ => return Err("the cell index does not point to a table cell".to_string()),
        };
        if cell_vertical_merge(cell).as_deref() != Some("continue") || anchor_row == 0 {
            break;
        }
        anchor_row -= 1;
    }
    // Fetch the anchor's own entry index and grid start (its row may merge
    // horizontally with a different span layout).
    let (anchor_cell, anchor_column) = grid_cell(table, table_index, anchor_row, col_index)?;
    Ok(ResolvedCell {
        row: anchor_row,
        cell: anchor_cell,
        grid_column: anchor_column,
        moved: anchor_row != row_index || anchor_column != col_index,
    })
}

/// Preview note of an address that resolved into a merged region (M-3).
fn merged_note(resolved: &ResolvedCell, row_index: usize, col_index: usize) -> String {
    if !resolved.moved {
        return String::new();
    }
    format!(
        " (row {}, col {} falls inside the merged region anchored at row {}, col {})",
        row_index, col_index, resolved.row, resolved.grid_column
    )
}

/// Mutable access to one cell entry of a table (the indices come from
/// [`resolve_table_cell`]).
fn table_cell_entry_mut(
    table: &mut docx_rs::Table,
    row_index: usize,
    cell_index: usize,
) -> Result<&mut docx_rs::TableCell, String> {
    let row = docx_content::table_row_mut(table, row_index)?;
    match row.cells.get_mut(cell_index) {
        Some(docx_rs::TableRowChild::TableCell(cell)) => Ok(cell),
        _ => Err("the cell index does not point to a table cell".to_string()),
    }
}

/// `replace` with `blocks`: the first paragraph/table containing `find_text`
/// is replaced by the mapped blocks (element-level replacement).
fn edit_docx_replace_with_blocks(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
    find_text: &str,
    working_dir: &Path,
) -> FileEditResult {
    const MODE: &str = "office_replace";
    let has_blocks = op
        .blocks
        .as_deref()
        .is_some_and(|blocks| !blocks.is_empty());
    let has_markdown = docx_content::non_empty(op.markdown.as_deref()).is_some();
    if !has_blocks && !has_markdown {
        return edit_failure(
            display_path,
            MODE,
            "'blocks' or 'markdown' must not be empty for an element replace.".to_string(),
        );
    }

    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) => return edit_failure(display_path, MODE, tool_err!("read DOCX", e)),
    };
    let mut docx = match docx_rs::read_docx(&data) {
        Ok(docx) => docx,
        Err(e) => return edit_failure(display_path, MODE, tool_err!("parse DOCX", e)),
    };
    let target_idx = match find_target_index(&docx.document.children, find_text) {
        Some(index) => index,
        None => {
            return edit_failure(
                display_path,
                MODE,
                format!(
                    "Could not find '{}' in the DOCX document. Please verify the exact text.",
                    find_text
                ),
            )
        }
    };
    let matches = count_target_matches(&docx.document.children, find_text);
    let new_children = match build_insert_children(&mut docx, op, working_dir) {
        Ok(children) => children,
        Err(e) => return edit_failure(display_path, MODE, e),
    };
    let inserted_count = new_children.len();
    docx.document
        .children
        .splice(target_idx..=target_idx, new_children);

    if let Err(e) = pack_docx(docx, path) {
        return edit_failure(display_path, MODE, e);
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some(MODE.to_string()),
        replacements: Some(1),
        lines: None,
        inserted_lines: Some(inserted_count),
        deleted_lines: None,
        preview: Some(vec![format!(
            "Replaced the first element containing '{}' with {} block element(s){}.",
            find_text,
            inserted_count,
            if matches > 1 {
                format!(" ({} matches, only the first was replaced)", matches)
            } else {
                String::new()
            }
        )]),
        total_lines: None,
        created: Some(false),
    }
}

fn edit_docx_delete(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    // r6-office-23 (F-O2): the index anchor removes the N-th top-level
    // paragraph (the find_text/element_type paths below are unchanged).
    if let Some(index) = op.paragraph_index {
        return edit_docx_delete_at_index(path, display_path, index);
    }
    // F-D9: the block locations delete a whole block instead of every
    // occurrence of a text.
    if matches!(
        op.location.as_deref(),
        Some("block_below" | "block_between")
    ) {
        return edit_docx_delete_block(path, display_path, op);
    }
    // D03: `element_type` names the element to remove. Previously only
    // `table` reached a real delete; every other value fell through to the
    // string path and merely blanked the anchor text (returning success), so
    // the paragraph/heading/image stayed in the document.
    if let Some(ref find_text) = op.find_text {
        match op.element_type.as_deref() {
            Some("table") => return edit_docx_delete_table(path, display_path, find_text),
            Some("paragraph" | "heading" | "image" | "any") => {
                return edit_docx_delete_element(
                    path,
                    display_path,
                    find_text,
                    op.element_type.as_deref().unwrap_or("any"),
                )
            }
            Some(other) => {
                return edit_failure(
                    display_path,
                    "office_delete",
                    format!(
                        "Unsupported element_type \"{}\": use paragraph | heading | table | image | any.",
                        other
                    ),
                )
            }
            None => {}
        }
    }

    let find_text = match op.find_text.as_deref() {
        Some(t) if !t.is_empty() => t,
        _ => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some("find_text is required for office_delete mode".to_string()),
                mode: Some("office_delete".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    match edit_docx_string(path, find_text, "", 0) {
        Ok((msg, count)) => FileEditResult {
            file: display_path.to_string(),
            success: true,
            error: None,
            mode: Some("office_delete".to_string()),
            replacements: Some(count),
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: Some(vec![msg]),
            total_lines: None,
            created: Some(false),
        },
        Err(e) => FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(e),
            mode: Some("office_delete".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        },
    }
}

/// `delete` with `paragraph_index` (r6-office-23/F-O2): removes the N-th
/// top-level paragraph.
fn edit_docx_delete_at_index(path: &Path, display_path: &str, index: usize) -> FileEditResult {
    const MODE: &str = "office_delete";
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) => return edit_failure(display_path, MODE, tool_err!("read DOCX", e)),
    };
    let mut docx = match docx_rs::read_docx(&data) {
        Ok(docx) => docx,
        Err(e) => return edit_failure(display_path, MODE, tool_err!("parse DOCX", e)),
    };
    let position = match paragraph_position(&docx.document.children, index) {
        Some(position) => position,
        None => {
            let paragraph_count = count_paragraphs(&docx.document.children);
            return edit_failure(
                display_path,
                MODE,
                format!(
                    "paragraph_index {} is out of range (the document has {} paragraph(s)).",
                    index, paragraph_count
                ),
            );
        }
    };
    docx.document.children.remove(position);
    if let Err(e) = pack_docx(docx, path) {
        return edit_failure(display_path, MODE, e);
    }
    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some(MODE.to_string()),
        replacements: Some(1),
        lines: None,
        inserted_lines: None,
        deleted_lines: Some(1),
        preview: Some(vec![format!(
            "Deleted paragraph {} from DOCX document.",
            index
        )]),
        total_lines: None,
        created: Some(false),
    }
}

/// True when the paragraph carries an embedded drawing (`w:drawing`, i.e. a
/// picture or another embedded object) in any of its runs.
fn paragraph_has_drawing(para: &docx_rs::Paragraph) -> bool {
    fn run_has_drawing(run: &docx_rs::Run) -> bool {
        run.children
            .iter()
            .any(|child| matches!(child, docx_rs::RunChild::Drawing(_)))
    }
    para.children.iter().any(|child| match child {
        docx_rs::ParagraphChild::Run(run) => run_has_drawing(run),
        docx_rs::ParagraphChild::Insert(ins) => ins.children.iter().any(|ic| {
            matches!(ic, docx_rs::InsertChild::Run(run) if run_has_drawing(run))
        }),
        docx_rs::ParagraphChild::Hyperlink(link) => {
            link.children.iter().any(|hc| match hc {
                docx_rs::ParagraphChild::Run(run) => run_has_drawing(run),
                _ => false,
            })
        }
        _ => false,
    })
}

/// `delete` with `element_type` (D03): removes the addressed top-level element
/// instead of blanking its text.
///
/// The anchor is the first top-level element whose text contains `find_text`;
/// the element type then decides whether that element is the target:
///
/// * `paragraph` — the paragraph is removed;
/// * `heading` — only a `Heading1..Heading9` paragraph qualifies, any other
///   match fails loudly;
/// * `image` — the first paragraph that carries a drawing and contains
///   `find_text`; when the anchor text lives in another paragraph (pictures
///   are rarely the text anchor), the first paragraph carrying a drawing is
///   removed instead;
/// * `any` — the matched element, paragraph or table.
fn edit_docx_delete_element(
    path: &Path,
    display_path: &str,
    find_text: &str,
    element_type: &str,
) -> FileEditResult {
    const MODE: &str = "office_delete";
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) => return edit_failure(display_path, MODE, tool_err!("read DOCX", e)),
    };
    let mut docx = match docx_rs::read_docx(&data) {
        Ok(docx) => docx,
        Err(e) => return edit_failure(display_path, MODE, tool_err!("parse DOCX", e)),
    };
    let children = &docx.document.children;
    let anchor = find_target_index(children, find_text);

    let target = match element_type {
        "paragraph" | "any" => anchor.filter(|index| {
            matches!(children.get(*index), Some(docx_rs::DocumentChild::Paragraph(_)))
        }),
        "heading" => {
            let matched = anchor.and_then(|index| match children.get(index) {
                Some(docx_rs::DocumentChild::Paragraph(para)) => {
                    Some((index, heading_level(para).is_some()))
                }
                _ => None,
            });
            match matched {
                Some((_, true)) => anchor,
                Some((index, false)) => {
                    return edit_failure(
                        display_path,
                        MODE,
                        format!(
                            "The element containing '{}' is paragraph {} but not a heading (Heading1..Heading9): element_type=\"heading\" only removes headings.",
                            find_text, index
                        ),
                    )
                }
                None => None,
            }
        }
        "image" => anchor
            .filter(|index| match children.get(*index) {
                Some(docx_rs::DocumentChild::Paragraph(para)) => paragraph_has_drawing(para),
                _ => false,
            })
            .or_else(|| {
                children.iter().position(|child| match child {
                    docx_rs::DocumentChild::Paragraph(para) => paragraph_has_drawing(para),
                    _ => false,
                })
            }),
        _ => None,
    };

    let Some(target) = target else {
        return edit_failure(
            display_path,
            MODE,
            format!(
                "Could not find a {} element containing '{}' in the DOCX document. Please verify the exact text (read_mode=\"outline\" lists the top-level paragraphs).",
                element_type, find_text
            ),
        );
    };

    let removed = docx.document.children.remove(target);
    let removed_kind = match removed {
        docx_rs::DocumentChild::Paragraph(_) => "paragraph",
        docx_rs::DocumentChild::Table(_) => "table",
        _ => "element",
    };
    if let Err(e) = pack_docx(docx, path) {
        return edit_failure(display_path, MODE, e);
    }
    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some(MODE.to_string()),
        replacements: Some(1),
        lines: None,
        inserted_lines: None,
        deleted_lines: Some(1),
        preview: Some(vec![format!(
            "Deleted the {} at element {} containing '{}' from the DOCX document.",
            removed_kind, target, find_text
        )]),
        total_lines: None,
        created: Some(false),
    }
}

fn edit_docx_delete_table(path: &Path, display_path: &str, find_text: &str) -> FileEditResult {
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("read DOCX", e)),
                mode: Some("office_delete".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let mut docx = match docx_rs::read_docx(&data) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("parse DOCX", e)),
                mode: Some("office_delete".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let mut found = false;
    docx.document.children.retain(|child| {
        if let docx_rs::DocumentChild::Table(table) = child {
            let table_text = collect_table_text(table);
            if table_text.contains(find_text) {
                found = true;
                return false;
            }
        }
        true
    });

    if !found {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(format!(
                "No table containing '{}' found in the document.",
                find_text
            )),
            mode: Some("office_delete".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }

    if let Err(e) = pack_docx(docx, path) {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(e),
            mode: Some("office_delete".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some("office_delete".to_string()),
        replacements: Some(1),
        lines: None,
        inserted_lines: None,
        deleted_lines: Some(1),
        preview: Some(vec!["Deleted table from DOCX document.".to_string()]),
        total_lines: None,
        created: Some(false),
    }
}

fn collect_table_text(table: &docx_rs::Table) -> String {
    let mut text = String::new();
    for row_child in &table.rows {
        #[allow(irrefutable_let_patterns)]
        if let docx_rs::TableChild::TableRow(row) = row_child {
            for cell_child in &row.cells {
                #[allow(irrefutable_let_patterns)]
                if let docx_rs::TableRowChild::TableCell(cell) = cell_child {
                    for content in &cell.children {
                        if let docx_rs::TableCellContent::Paragraph(para) = content {
                            for child in &para.children {
                                if let docx_rs::ParagraphChild::Run(run) = child {
                                    for rc in &run.children {
                                        if let docx_rs::RunChild::Text(t) = rc {
                                            text.push_str(&t.text);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    text
}

fn edit_docx_insert_image(
    path: &Path,
    display_path: &str,
    op: &OfficeParams,
    working_dir: &Path,
) -> FileEditResult {
    let img_path = match op.image_path.as_deref() {
        Some(p) => p,
        None => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some("image_path is required for office_insert_image mode".to_string()),
                mode: Some("office_insert_image".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let img_path = match crate::utils::file_utils::ensure_path_within_working_dir(
        std::path::Path::new(img_path),
        working_dir,
    ) {
        Ok(p) => p,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(e),
                mode: Some("office_insert_image".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let img_ext = img_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    if !matches!(
        img_ext.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tiff" | "tif" | "svg"
    ) {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(format!("Unsupported image format '.{}'. Supported formats: png, jpg/jpeg, gif, bmp, webp, tiff, svg", img_ext)),
            mode: Some("office_insert_image".to_string()),
            replacements: None, lines: None, inserted_lines: None, deleted_lines: None,
            preview: None, total_lines: None, created: None,
        };
    }

    let img_data = match std::fs::read(&img_path) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!(
                    format!("read image file '{}'", img_path.display()),
                    e
                )),
                mode: Some("office_insert_image".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("read DOCX", e)),
                mode: Some("office_insert_image".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let mut docx = match docx_rs::read_docx(&data) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("parse DOCX", e)),
                mode: Some("office_insert_image".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let align = op
        .image_options
        .as_ref()
        .and_then(|options| docx_content::non_empty(options.align.as_deref()));
    let pic = match insert_image_pic(op, &img_path, &img_data, working_dir) {
        Ok(pic) => pic,
        Err(e) => return edit_failure(display_path, "office_insert_image", e),
    };

    if let Some(find_text) = op.find_text.as_deref() {
        let location = op.location.as_deref().unwrap_or("after");
        let mut insert_idx = None;
        for (i, child) in docx.document.children.iter().enumerate() {
            match child {
                docx_rs::DocumentChild::Paragraph(para) => {
                    let text = collect_paragraph_text(para);
                    if text.contains(find_text) {
                        insert_idx = if location == "before" {
                            Some(i)
                        } else {
                            Some(i + 1)
                        };
                        break;
                    }
                }
                docx_rs::DocumentChild::Table(table) => {
                    let text = collect_table_text(table);
                    if text.contains(find_text) {
                        insert_idx = if location == "before" {
                            Some(i)
                        } else {
                            Some(i + 1)
                        };
                        break;
                    }
                }
                _ => {}
            }
        }

        let img_para = match image_paragraph(pic, align) {
            Ok(para) => para,
            Err(e) => return edit_failure(display_path, "office_insert_image", e),
        };
        if let Some(idx) = insert_idx {
            docx.document
                .children
                .insert(idx, docx_rs::DocumentChild::Paragraph(Box::new(img_para)));
        } else {
            docx.document
                .children
                .push(docx_rs::DocumentChild::Paragraph(Box::new(img_para)));
        }
    } else {
        let img_para = match image_paragraph(pic, align) {
            Ok(para) => para,
            Err(e) => return edit_failure(display_path, "office_insert_image", e),
        };
        docx.document
            .children
            .push(docx_rs::DocumentChild::Paragraph(Box::new(img_para)));
    }

    if let Err(e) = pack_docx(docx, path) {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(e),
            mode: Some("office_insert_image".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some("office_insert_image".to_string()),
        replacements: Some(0),
        lines: None,
        inserted_lines: None,
        deleted_lines: None,
        preview: Some(vec![format!(
            "Inserted image from '{}' into DOCX.",
            img_path.display()
        )]),
        total_lines: None,
        created: Some(false),
    }
}

fn edit_docx_format(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    if op.format_options.is_some() {
        return edit_docx_format_options(path, display_path, op);
    }
    let find_text = match op.find_text.as_deref() {
        Some(t) if !t.is_empty() => t,
        _ => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some("find_text is required for office_format mode".to_string()),
                mode: Some("office_format".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let format_type = match op.format_type.as_deref() {
        Some(f) => f,
        None => return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(
                "format_type is required. Options: bold, italic, heading1..heading6, strikethrough"
                    .to_string(),
            ),
            mode: Some("office_format".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        },
    };

    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("read DOCX", e)),
                mode: Some("office_format".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let mut docx = match docx_rs::read_docx(&data) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("parse DOCX", e)),
                mode: Some("office_format".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let occurrence = op.occurrence.unwrap_or(1);
    apply_format_to_docx(&mut docx, find_text, format_type, occurrence);

    if let Err(e) = pack_docx(docx, path) {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(e),
            mode: Some("office_format".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some("office_format".to_string()),
        replacements: Some(1),
        lines: None,
        inserted_lines: None,
        deleted_lines: None,
        preview: Some(vec![format!(
            "Applied format '{}' to text '{}'.",
            format_type, find_text
        )]),
        total_lines: None,
        created: Some(false),
    }
}

fn apply_format_to_docx(
    docx: &mut docx_rs::Docx,
    find_text: &str,
    format_type: &str,
    occurrence: usize,
) {
    let mut found = 0;
    if format_type.starts_with("heading") {
        let level: usize = format_type
            .trim_start_matches("heading")
            .parse()
            .unwrap_or(1);
        let style_id = format!("Heading{}", level);

        for child in &mut docx.document.children {
            if let docx_rs::DocumentChild::Paragraph(ref mut para) = child {
                let text = collect_paragraph_text(para);
                if text.contains(find_text) {
                    found += 1;
                    if occurrence == 0 || found == occurrence {
                        para.property = para.property.clone().style(&style_id);
                        if occurrence != 0 {
                            break;
                        }
                    }
                }
            }
        }
    } else {
        for child in &mut docx.document.children {
            if let docx_rs::DocumentChild::Paragraph(ref mut para) = child {
                if found >= occurrence && occurrence != 0 {
                    break;
                }
                let paragraph_found = apply_format_to_paragraph(
                    para,
                    find_text,
                    format_type,
                    occurrence.saturating_sub(found),
                );
                found += paragraph_found;
            }
        }
    }
}

fn apply_format_to_paragraph(
    para: &mut docx_rs::Paragraph,
    find_text: &str,
    format_type: &str,
    occurrence: usize,
) -> usize {
    let mut found = 0;
    for child in &mut para.children {
        if let docx_rs::ParagraphChild::Run(ref mut run) = child {
            for rc in &mut run.children {
                if let docx_rs::RunChild::Text(ref t) = rc {
                    if t.text.contains(find_text) {
                        if occurrence == 0 || found < occurrence {
                            match format_type {
                                "bold" => run.run_property = run.run_property.clone().bold(),
                                "italic" => run.run_property = run.run_property.clone().italic(),
                                "strikethrough" => {
                                    run.run_property = run.run_property.clone().strike()
                                }
                                _ => {}
                            }
                        }
                        found += 1;
                    }
                }
            }
        }
    }
    found
}

// ============================================================================
// fix2-office 批 2 (F-D5/F-D6/F-D7): `format` with `format_options`
// ============================================================================

/// `format` with `format_options`: dispatches on the resolved target and
/// applies the matching spec. Style ids requested by the specs are registered
/// first so no `w:pStyle`/`w:tblStyle` reference is left dangling.
/// `(w, h)` of the document's page size in twips, read from the raw
/// `word/document.xml` (the last `w:pgSz` is the body-level section property).
/// `docx-rs` keeps `PageSize`'s fields private, so the current size is read
/// from the package instead of the parsed model (D11).
fn current_page_size_twips(data: &[u8], path: &Path) -> Option<(u32, u32)> {
    let xml = read_package_part(data, "word/document.xml")?;
    let mut result = None;
    for chunk in xml.split("<w:pgSz").skip(1) {
        let tag = chunk.split('>').next().unwrap_or("");
        let read = |name: &str| -> Option<u32> {
            let key = format!("w:{}=\"", name);
            let start = tag.find(&key)? + key.len();
            let end = tag[start..].find('"')? + start;
            tag[start..end].parse().ok()
        };
        if let (Some(width), Some(height)) = (read("w"), read("h")) {
            result = Some((width, height));
        }
    }
    let _ = path;
    result
}

/// Reads one part of an in-memory DOCX package as text.
fn read_package_part(data: &[u8], part: &str) -> Option<String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).ok()?;
    let mut entry = archive.by_name(part).ok()?;
    let mut text = String::new();
    std::io::Read::read_to_string(&mut entry, &mut text).ok()?;
    Some(text)
}

fn edit_docx_format_options(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    const MODE: &str = "office_format";
    let options = match op.format_options.as_ref() {
        Some(options) => options,
        None => {
            return edit_failure(
                display_path,
                MODE,
                "format_options is required for this format call".to_string(),
            )
        }
    };
    let target = match crate::mcp::tools::office::resolve_format_target(options) {
        Ok(target) => target,
        Err(e) => return edit_failure(display_path, MODE, e),
    };

    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) => return edit_failure(display_path, MODE, tool_err!("read DOCX", e)),
    };
    let mut docx = match docx_rs::read_docx(&data) {
        Ok(docx) => docx,
        Err(e) => return edit_failure(display_path, MODE, tool_err!("parse DOCX", e)),
    };

    if let Some(style) = options
        .paragraph
        .as_ref()
        .and_then(|spec| docx_content::non_empty(spec.style.as_deref()))
    {
        docx_content::ensure_paragraph_style_registered(&mut docx, style);
    }
    if let Some(style) = options
        .table
        .as_ref()
        .and_then(|spec| docx_content::non_empty(spec.style.as_deref()))
    {
        docx_content::ensure_table_style_registered(&mut docx, style);
    }

    let outcome: Result<(usize, String), String> = match target {
        FormatTarget::Text => match options.text.as_ref() {
            Some(spec) => format_docx_text(&mut docx, op, spec),
            None => Err("target=\"text\" requires format_options.text.".to_string()),
        },
        FormatTarget::Paragraph => match options.paragraph.as_ref() {
            Some(spec) => format_docx_paragraph(&mut docx, op, spec),
            None => Err("target=\"paragraph\" requires format_options.paragraph.".to_string()),
        },
        FormatTarget::Table => match options.table.as_ref() {
            Some(spec) => format_docx_table(&mut docx, op, spec),
            None => Err("target=\"table\" requires format_options.table.".to_string()),
        },
        FormatTarget::Document => match options.document.as_ref() {
            Some(spec) => docx_content::apply_document_format(
                &mut docx,
                spec,
                current_page_size_twips(&data, path),
            )
                .map(|()| (1, "Applied page settings to the DOCX document.".to_string())),
            None => Err("target=\"document\" requires format_options.document.".to_string()),
        },
        FormatTarget::Background => {
            Err("target=\"background\" is only supported for file_type=\"pptx\".".to_string())
        }
        FormatTarget::Auto => Err("format target could not be resolved".to_string()),
    };

    let (applied, detail) = match outcome {
        Ok(outcome) => outcome,
        Err(e) => return edit_failure(display_path, MODE, e),
    };
    if let Err(e) = pack_docx(docx, path) {
        return edit_failure(display_path, MODE, e);
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some(MODE.to_string()),
        replacements: Some(applied),
        lines: None,
        inserted_lines: None,
        deleted_lines: None,
        preview: Some(vec![detail]),
        total_lines: None,
        created: Some(false),
    }
}

/// `target=text`: character formatting. With `char_range` the range is applied
/// by splitting pure-text runs only (R-9); without it every run containing
/// `find_text` (or every run of the addressed paragraph) is formatted,
/// honouring `occurrence` (0 = all).
fn format_docx_text(
    docx: &mut docx_rs::Docx,
    op: &OfficeParams,
    spec: &TextFormatSpec,
) -> Result<(usize, String), String> {
    let refs = op
        .format_options
        .as_ref()
        .and_then(|options| options.target_ref.as_ref());
    // r6-office-23 (F-O2/D-3): the top-level `paragraph_index` and
    // `target_ref.paragraph_index` are aliases (resolution rejects a
    // disagreement).
    let paragraph_index = crate::mcp::tools::office::resolve_paragraph_index(op)?;
    // r6-office-23 (F-O4a): row_index/col_index scope the runs to one cell.
    let row = refs.and_then(|refs| refs.row_index).or(op.row_index);
    let col = refs.and_then(|refs| refs.col_index).or(op.col_index);
    if row.is_some() || col.is_some() {
        return format_docx_text_in_cell(docx, op, spec, row.unwrap_or(0), col.unwrap_or(0));
    }

    if let Some(range) = refs.and_then(|refs| refs.char_range) {
        let index = match paragraph_index {
            Some(index) => index,
            None => {
                let find_text = op.find_text.as_deref().unwrap_or("");
                find_paragraph_by_text(&docx.document.children, find_text).ok_or_else(|| {
                    format!(
                        "Could not find '{}' in the DOCX document. Please verify the exact text.",
                        find_text
                    )
                })?
            }
        };
        let paragraph_count = count_paragraphs(&docx.document.children);
        let para = paragraph_at_mut(docx, index).ok_or_else(|| {
            format!(
                "paragraph_index {} is out of range (the document has {} paragraph(s)).",
                index, paragraph_count
            )
        })?;
        let (applied, whole_run_fallbacks) = format_range_in_paragraph(para, &range, spec)?;
        if applied == 0 {
            return Err(format!(
                "char_range {}..{} does not overlap any text in paragraph {}.",
                range.start, range.end, index
            ));
        }
        let fallback_note = if whole_run_fallbacks > 0 {
            format!(
                " {} unsplittable run(s) (hyperlink/image/break) were formatted whole because they cannot be split.",
                whole_run_fallbacks
            )
        } else {
            String::new()
        };
        return Ok((
            applied,
            format!(
                "Applied text format to {} run segment(s) over characters {}..{} of paragraph {}.{}",
                applied, range.start, range.end, index, fallback_note
            ),
        ));
    }

    let find_text = docx_content::non_empty(op.find_text.as_deref());
    let limit = op.occurrence.unwrap_or(1);
    if let Some(index) = paragraph_index {
        let paragraph_count = count_paragraphs(&docx.document.children);
        let para = paragraph_at_mut(docx, index).ok_or_else(|| {
            format!(
                "paragraph_index {} is out of range (the document has {} paragraph(s)).",
                index, paragraph_count
            )
        })?;
        let (applied, _) = format_matching_runs(para, find_text, spec, 0)?;
        if applied == 0 {
            return Err(format!(
                "No run in paragraph {} matches '{}'.",
                index,
                find_text.unwrap_or("")
            ));
        }
        return Ok((
            applied,
            format!(
                "Applied text format to {} run(s) in paragraph {}.",
                applied, index
            ),
        ));
    }

    let find_text = find_text.unwrap_or("");
    let mut applied = 0usize;
    let mut matched = 0usize;
    for child in docx.document.children.iter_mut() {
        if limit > 0 && matched >= limit {
            break;
        }
        if let docx_rs::DocumentChild::Paragraph(para) = child {
            let (formatted, matches) =
                format_matching_runs(para, Some(find_text), spec, limit.saturating_sub(matched))?;
            applied += formatted;
            matched += matches;
        }
    }
    if matched == 0 {
        return Err(format!(
            "Could not find '{}' in the DOCX document. Please verify the exact text.",
            find_text
        ));
    }
    Ok((
        applied,
        format!(
            "Applied text format to {} run(s) matching '{}'.",
            applied, find_text
        ),
    ))
}

/// `target=text` scoped to one cell (r6-office-23/F-O4a): formats the runs of
/// the addressed cell's paragraphs — the `find_text` matches, or every run
/// when no find_text is given.
fn format_docx_text_in_cell(
    docx: &mut docx_rs::Docx,
    op: &OfficeParams,
    spec: &TextFormatSpec,
    row_index: usize,
    col_index: usize,
) -> Result<(usize, String), String> {
    // A character range addresses exactly one paragraph, which the cell scope
    // (all paragraphs of the cell) cannot express — defense in depth for the
    // entry-point validation.
    if let Some(range) = op
        .format_options
        .as_ref()
        .and_then(|options| options.target_ref.as_ref())
        .and_then(|refs| refs.char_range)
    {
        return Err(format!(
            "format_options.target_ref.char_range is not supported together with row_index/col_index (got {}..{}): the range applies to exactly one paragraph.",
            range.start, range.end
        ));
    }
    let table_index = op
        .format_options
        .as_ref()
        .and_then(|options| options.target_ref.as_ref())
        .and_then(|refs| refs.table_index)
        .or(op.table_index)
        .unwrap_or(0);
    let table_count = count_tables(&docx.document.children);
    if table_index >= table_count {
        return Err(format!(
            "table_index {} is out of range (the document has {} table(s)).",
            table_index, table_count
        ));
    }
    let table = table_at_mut(docx, table_index)
        .ok_or_else(|| format!("table_index {} not found in DOCX", table_index))?;
    // M-3: the address resolves against merged cells (anchor semantics).
    let resolved = resolve_table_cell(table, table_index, row_index, col_index)?;
    let note = merged_note(&resolved, row_index, col_index);
    let cell = table_cell_entry_mut(table, resolved.row, resolved.cell)?;

    let find_text = docx_content::non_empty(op.find_text.as_deref());
    let limit = op.occurrence.unwrap_or(1);
    let mut applied = 0usize;
    let mut matched = 0usize;
    for content in cell.children.iter_mut() {
        if let docx_rs::TableCellContent::Paragraph(para) = content {
            if find_text.is_some() && limit > 0 && matched >= limit {
                break;
            }
            let (formatted, matches) = if find_text.is_some() {
                format_matching_runs(para, find_text, spec, limit.saturating_sub(matched))?
            } else {
                let (formatted, _) = format_matching_runs(para, None, spec, 0)?;
                (formatted, 1)
            };
            applied += formatted;
            matched += matches;
        }
    }
    if find_text.is_some() && matched == 0 {
        return Err(format!(
            "No run in the cell (table {}, row {}, col {}) matches '{}'.",
            table_index,
            row_index,
            col_index,
            find_text.unwrap_or("")
        ));
    }
    if find_text.is_none() && applied == 0 {
        return Err(format!(
            "The cell (table {}, row {}, col {}) has no text run.",
            table_index, row_index, col_index
        ));
    }
    Ok((
        applied,
        format!(
            "Applied text format to {} run(s) in the cell (table {}, row {}, col {}).{}",
            applied, table_index, row_index, col_index, note
        ),
    ))
}

/// `target=paragraph`: applies `ParagraphFormatSpec` to the addressed
/// paragraph (index) or to paragraphs matching `find_text` (occurrence).
fn format_docx_paragraph(
    docx: &mut docx_rs::Docx,
    op: &OfficeParams,
    spec: &ParagraphFormatSpec,
) -> Result<(usize, String), String> {
    if let Some(index) = crate::mcp::tools::office::resolve_paragraph_index(op)? {
        let paragraph_count = count_paragraphs(&docx.document.children);
        let para = paragraph_at_mut(docx, index).ok_or_else(|| {
            format!(
                "paragraph_index {} is out of range (the document has {} paragraph(s)).",
                index, paragraph_count
            )
        })?;
        docx_content::apply_paragraph_format(para, spec)?;
        return Ok((
            1,
            format!("Applied paragraph format to paragraph {}.", index),
        ));
    }

    let find_text = op.find_text.as_deref().unwrap_or("");
    let limit = op.occurrence.unwrap_or(1);
    let mut applied = 0usize;
    let mut matched = 0usize;
    for child in docx.document.children.iter_mut() {
        if limit > 0 && matched >= limit {
            break;
        }
        if let docx_rs::DocumentChild::Paragraph(para) = child {
            if !collect_paragraph_text(para).contains(find_text) {
                continue;
            }
            matched += 1;
            if limit == 0 || applied < limit {
                docx_content::apply_paragraph_format(para, spec)?;
                applied += 1;
            }
        }
    }
    if matched == 0 {
        return Err(format!(
            "Could not find '{}' in the DOCX document. Please verify the exact text.",
            find_text
        ));
    }
    Ok((
        applied,
        format!(
            "Applied paragraph format to {} paragraph(s) matching '{}'.",
            applied, find_text
        ),
    ))
}

/// `target=table`: applies `TableOptions` to the addressed table (the nested
/// `target_ref.table_index` overrides the top-level `table_index`). With
/// `row_index`/`col_index` the call addresses one cell instead (F-O4a): the
/// cell branch accepts `cell_fill | border | vertical_align | width`.
fn format_docx_table(
    docx: &mut docx_rs::Docx,
    op: &OfficeParams,
    spec: &TableOptions,
) -> Result<(usize, String), String> {
    let refs = op
        .format_options
        .as_ref()
        .and_then(|options| options.target_ref.as_ref());
    let index = refs
        .and_then(|refs| refs.table_index)
        .or(op.table_index)
        .unwrap_or(0);
    let table_count = count_tables(&docx.document.children);
    if index >= table_count {
        return Err(format!(
            "table_index {} is out of range (the document has {} table(s)).",
            index, table_count
        ));
    }
    let table = table_at_mut(docx, index)
        .ok_or_else(|| format!("table_index {} not found in DOCX", index))?;
    // r6-office-23 (F-O4a): row_index/col_index switch to the cell branch
    // (the missing side defaults to 0, mirroring set_cell).
    let row = refs.and_then(|refs| refs.row_index).or(op.row_index);
    let col = refs.and_then(|refs| refs.col_index).or(op.col_index);
    if row.is_some() || col.is_some() {
        let row_index = row.unwrap_or(0);
        let col_index = col.unwrap_or(0);
        // M-3: the address resolves against merged cells (anchor semantics).
        let resolved = resolve_table_cell(table, index, row_index, col_index)?;
        let note = merged_note(&resolved, row_index, col_index);
        let cell = table_cell_entry_mut(table, resolved.row, resolved.cell)?;
        docx_content::apply_table_options_to_cell(cell, spec)?;
        return Ok((
            1,
            format!(
                "Applied cell options to table {}, row {}, col {}.{}",
                index, row_index, col_index, note
            ),
        ));
    }
    docx_content::apply_table_options_to_table(table, spec)?;
    Ok((1, format!("Applied table options to table {}.", index)))
}

/// Mutable access to the `index`-th top-level paragraph (document order).
fn paragraph_at_mut(docx: &mut docx_rs::Docx, index: usize) -> Option<&mut docx_rs::Paragraph> {
    let mut seen = 0usize;
    for child in docx.document.children.iter_mut() {
        if let docx_rs::DocumentChild::Paragraph(para) = child {
            if seen == index {
                return Some(para.as_mut());
            }
            seen += 1;
        }
    }
    None
}

/// Number of top-level paragraphs.
fn count_paragraphs(children: &[docx_rs::DocumentChild]) -> usize {
    children
        .iter()
        .filter(|child| matches!(child, docx_rs::DocumentChild::Paragraph(_)))
        .count()
}

/// Index (among top-level paragraphs) of the first paragraph containing
/// `find_text`.
fn find_paragraph_by_text(children: &[docx_rs::DocumentChild], find_text: &str) -> Option<usize> {
    let mut index = 0usize;
    for child in children {
        if let docx_rs::DocumentChild::Paragraph(para) = child {
            if collect_paragraph_text(para).contains(find_text) {
                return Some(index);
            }
            index += 1;
        }
    }
    None
}

/// Formats runs of `para` that contain `find_text` (`None` = every run), up to
/// `limit` formatted runs (0 = no limit). Returns `(formatted, matching)`.
fn format_matching_runs(
    para: &mut docx_rs::Paragraph,
    find_text: Option<&str>,
    spec: &TextFormatSpec,
    limit: usize,
) -> Result<(usize, usize), String> {
    let mut formatted = 0usize;
    let mut matching = 0usize;
    for child in para.children.iter_mut() {
        match child {
            docx_rs::ParagraphChild::Run(run) => {
                if !run_contains_text(run, find_text) {
                    continue;
                }
                matching += 1;
                if limit == 0 || formatted < limit {
                    docx_content::apply_text_format(run, spec)?;
                    formatted += 1;
                }
            }
            docx_rs::ParagraphChild::Insert(insert) => {
                for inner in insert.children.iter_mut() {
                    if let docx_rs::InsertChild::Run(run) = inner {
                        if !run_contains_text(run, find_text) {
                            continue;
                        }
                        matching += 1;
                        if limit == 0 || formatted < limit {
                            docx_content::apply_text_format(run, spec)?;
                            formatted += 1;
                        }
                    }
                }
            }
            docx_rs::ParagraphChild::Hyperlink(link) => {
                for inner in link.children.iter_mut() {
                    if let docx_rs::ParagraphChild::Run(run) = inner {
                        if !run_contains_text(run, find_text) {
                            continue;
                        }
                        matching += 1;
                        if limit == 0 || formatted < limit {
                            docx_content::apply_text_format(run, spec)?;
                            formatted += 1;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok((formatted, matching))
}

/// `true` when the run carries text containing `find_text` (`None` matches any
/// run).
fn run_contains_text(run: &docx_rs::Run, find_text: Option<&str>) -> bool {
    match find_text {
        None => true,
        Some(needle) => run.children.iter().any(|child| match child {
            docx_rs::RunChild::Text(text) => text.text.contains(needle),
            _ => false,
        }),
    }
}

/// Applies `spec` to characters `range` of `para` by splitting **pure-text**
/// runs only; hyperlink/insert runs and runs with embedded objects (images,
/// breaks) keep their structure and are formatted whole (R-9). Returns
/// `(formatted, whole_run_fallbacks)` where the second value counts the runs
/// that could not be split and were therefore formatted in full.
fn format_range_in_paragraph(
    para: &mut docx_rs::Paragraph,
    range: &CharRange,
    spec: &TextFormatSpec,
) -> Result<(usize, usize), String> {
    if range.start >= range.end {
        return Err(format!(
            "format_options.target_ref.char_range must satisfy start<end (got {}..{}).",
            range.start, range.end
        ));
    }
    let total = collect_paragraph_text(para).chars().count();
    if range.start as usize >= total || range.end as usize > total {
        return Err(format!(
            "char_range {}..{} is out of range: the paragraph has {} character(s).",
            range.start, range.end, total
        ));
    }

    let mut cursor = 0usize;
    let mut formatted = 0usize;
    let mut whole_run_fallbacks = 0usize;
    let mut rebuilt: Vec<docx_rs::ParagraphChild> = Vec::with_capacity(para.children.len());
    for child in std::mem::take(&mut para.children) {
        let start = cursor;
        cursor += paragraph_child_text_len(&child);
        let overlaps = (range.start as usize) < cursor && (range.end as usize) > start;
        match child {
            docx_rs::ParagraphChild::Run(run) => {
                if !overlaps {
                    rebuilt.push(docx_rs::ParagraphChild::Run(run));
                    continue;
                }
                let (pieces, applied, whole_run) = split_run(*run, start, range, spec)?;
                formatted += applied;
                if whole_run {
                    whole_run_fallbacks += 1;
                }
                rebuilt.extend(pieces);
            }
            mut other => {
                if overlaps {
                    let applied = apply_spec_to_child_runs(&mut other, spec)?;
                    formatted += applied;
                    whole_run_fallbacks += applied;
                }
                rebuilt.push(other);
            }
        }
    }
    para.children = rebuilt;
    Ok((formatted, whole_run_fallbacks))
}

/// Splits a pure-text run at the range boundaries (head / formatted body /
/// tail). Runs with non-text children are formatted whole and kept intact;
/// the third return value flags that whole-run fallback.
fn split_run(
    run: docx_rs::Run,
    run_start: usize,
    range: &CharRange,
    spec: &TextFormatSpec,
) -> Result<(Vec<docx_rs::ParagraphChild>, usize, bool), String> {
    let pure_text = run
        .children
        .iter()
        .all(|child| matches!(child, docx_rs::RunChild::Text(_)));
    if !pure_text {
        let mut run = run;
        docx_content::apply_text_format(&mut run, spec)?;
        return Ok((vec![docx_rs::ParagraphChild::Run(Box::new(run))], 1, true));
    }
    let text: String = run
        .children
        .iter()
        .filter_map(|child| match child {
            docx_rs::RunChild::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect();
    let length = text.chars().count();
    let overlap_start = (range.start as usize).saturating_sub(run_start).min(length);
    let overlap_end = (range.end as usize).saturating_sub(run_start).min(length);
    if overlap_start >= overlap_end {
        return Ok((vec![docx_rs::ParagraphChild::Run(Box::new(run))], 0, false));
    }

    let head: String = text.chars().take(overlap_start).collect();
    let body: String = text
        .chars()
        .skip(overlap_start)
        .take(overlap_end - overlap_start)
        .collect();
    let tail: String = text.chars().skip(overlap_end).collect();

    let mut pieces: Vec<docx_rs::ParagraphChild> = Vec::new();
    if !head.is_empty() {
        pieces.push(run_piece(&run, head));
    }
    let mut body_run = run.clone();
    body_run.children = vec![docx_rs::RunChild::Text(docx_rs::Text::new(body))];
    docx_content::apply_text_format(&mut body_run, spec)?;
    pieces.push(docx_rs::ParagraphChild::Run(Box::new(body_run)));
    if !tail.is_empty() {
        pieces.push(run_piece(&run, tail));
    }
    Ok((pieces, 1, false))
}

/// A copy of `run` carrying a single text child.
fn run_piece(run: &docx_rs::Run, text: String) -> docx_rs::ParagraphChild {
    let mut piece = run.clone();
    piece.children = vec![docx_rs::RunChild::Text(docx_rs::Text::new(text))];
    docx_rs::ParagraphChild::Run(Box::new(piece))
}

/// Formats the inner runs of a hyperlink/insert child (structure untouched).
fn apply_spec_to_child_runs(
    child: &mut docx_rs::ParagraphChild,
    spec: &TextFormatSpec,
) -> Result<usize, String> {
    let mut applied = 0usize;
    match child {
        docx_rs::ParagraphChild::Run(run) => {
            docx_content::apply_text_format(run, spec)?;
            applied += 1;
        }
        docx_rs::ParagraphChild::Insert(insert) => {
            for inner in insert.children.iter_mut() {
                if let docx_rs::InsertChild::Run(run) = inner {
                    docx_content::apply_text_format(run, spec)?;
                    applied += 1;
                }
            }
        }
        docx_rs::ParagraphChild::Hyperlink(link) => {
            for inner in link.children.iter_mut() {
                if let docx_rs::ParagraphChild::Run(run) = inner {
                    docx_content::apply_text_format(run, spec)?;
                    applied += 1;
                }
            }
        }
        _ => {}
    }
    Ok(applied)
}

/// Character length of a paragraph child's text — mirrors
/// [`collect_paragraph_text`] ordering.
fn paragraph_child_text_len(child: &docx_rs::ParagraphChild) -> usize {
    match child {
        docx_rs::ParagraphChild::Run(run) => run_text_len(run),
        docx_rs::ParagraphChild::Insert(insert) => insert
            .children
            .iter()
            .filter_map(|inner| match inner {
                docx_rs::InsertChild::Run(run) => Some(run_text_len(run)),
                _ => None,
            })
            .sum(),
        docx_rs::ParagraphChild::Hyperlink(link) => link
            .children
            .iter()
            .filter_map(|inner| match inner {
                docx_rs::ParagraphChild::Run(run) => Some(run_text_len(run)),
                _ => None,
            })
            .sum(),
        _ => 0,
    }
}

fn run_text_len(run: &docx_rs::Run) -> usize {
    run.children
        .iter()
        .filter_map(|child| match child {
            docx_rs::RunChild::Text(text) => Some(text.text.chars().count()),
            _ => None,
        })
        .sum()
}

fn edit_docx_insert_table(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    let markdown = match op.markdown.as_deref() {
        Some(m) => m,
        None => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(
                    "markdown parameter is required for office_insert_table mode".to_string(),
                ),
                mode: Some("office_insert_table".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("read DOCX", e)),
                mode: Some("office_insert_table".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let mut docx = match docx_rs::read_docx(&data) {
        Ok(d) => d,
        Err(e) => {
            return FileEditResult {
                file: display_path.to_string(),
                success: false,
                error: Some(tool_err!("parse DOCX", e)),
                mode: Some("office_insert_table".to_string()),
                replacements: None,
                lines: None,
                inserted_lines: None,
                deleted_lines: None,
                preview: None,
                total_lines: None,
                created: None,
            }
        }
    };

    let mut table = markdown_table_to_docx(markdown);
    if let Some(options) = op.table_options.as_ref() {
        if let Some(style) = docx_content::non_empty(options.style.as_deref()) {
            docx_content::ensure_table_style_registered(&mut docx, style);
        }
        if let Err(e) = docx_content::apply_table_options_to_table(&mut table, options) {
            return edit_failure(display_path, "office_insert_table", e);
        }
    }

    if let Some(find_text) = op.find_text.as_deref() {
        let location = op.location.as_deref().unwrap_or("after");
        let mut insert_idx = None;
        for (i, child) in docx.document.children.iter().enumerate() {
            match child {
                docx_rs::DocumentChild::Paragraph(para) => {
                    let text = collect_paragraph_text(para);
                    if text.contains(find_text) {
                        insert_idx = if location == "before" {
                            Some(i)
                        } else {
                            Some(i + 1)
                        };
                        break;
                    }
                }
                docx_rs::DocumentChild::Table(tbl) => {
                    let text = collect_table_text(tbl);
                    if text.contains(find_text) {
                        insert_idx = if location == "before" {
                            Some(i)
                        } else {
                            Some(i + 1)
                        };
                        break;
                    }
                }
                _ => {}
            }
        }
        if let Some(idx) = insert_idx {
            docx.document
                .children
                .insert(idx, docx_rs::DocumentChild::Table(Box::new(table)));
        } else {
            docx.document
                .children
                .push(docx_rs::DocumentChild::Table(Box::new(table)));
        }
    } else {
        docx.document
            .children
            .push(docx_rs::DocumentChild::Table(Box::new(table)));
    }

    if let Err(e) = pack_docx(docx, path) {
        return FileEditResult {
            file: display_path.to_string(),
            success: false,
            error: Some(e),
            mode: Some("office_insert_table".to_string()),
            replacements: None,
            lines: None,
            inserted_lines: None,
            deleted_lines: None,
            preview: None,
            total_lines: None,
            created: None,
        };
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some("office_insert_table".to_string()),
        replacements: Some(0),
        lines: None,
        inserted_lines: None,
        deleted_lines: None,
        preview: Some(vec!["Inserted table into DOCX.".to_string()]),
        total_lines: None,
        created: Some(false),
    }
}

// ---- P0-1: table cell text replacement ----

fn edit_docx_set_cell(path: &Path, display_path: &str, op: &OfficeParams) -> FileEditResult {
    let table_index = op.table_index.unwrap_or(0);
    let row_index = op.row_index.unwrap_or(0);
    let col_index = op.col_index.unwrap_or(0);
    let cell_text = match op.cell_text.as_deref() {
        Some(t) => t,
        None => return set_cell_error(display_path, "cell_text is required for set_cell mode"),
    };

    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => return set_cell_error(display_path, &tool_err!("read DOCX", e)),
    };
    let mut docx = match docx_rs::read_docx(&data) {
        Ok(d) => d,
        Err(e) => return set_cell_error(display_path, &tool_err!("parse DOCX", e)),
    };

    let table_count = docx
        .document
        .children
        .iter()
        .filter(|c| matches!(c, docx_rs::DocumentChild::Table(_)))
        .count();
    if table_index >= table_count {
        return set_cell_error(
            display_path,
            &format!(
                "table_index {} out of range (0-{})",
                table_index,
                table_count.saturating_sub(1)
            ),
        );
    }

    let mut seen = 0;
    let mut target: Option<&mut docx_rs::Table> = None;
    for child in &mut docx.document.children {
        if let docx_rs::DocumentChild::Table(table) = child {
            if seen == table_index {
                target = Some(table);
                break;
            }
            seen += 1;
        }
    }
    let table = match target {
        Some(t) => t,
        None => return set_cell_error(display_path, "table_index not found in DOCX"),
    };

    let row_count = table.rows.len();
    if row_index >= row_count {
        return set_cell_error(
            display_path,
            &format!(
                "row_index {} out of range (0-{}) in table {}",
                row_index,
                row_count.saturating_sub(1),
                table_index
            ),
        );
    }
    let row = match table.rows.get_mut(row_index) {
        Some(docx_rs::TableChild::TableRow(row)) => row,
        _ => return set_cell_error(display_path, "row_index does not point to a table row"),
    };

    let col_count = row.cells.len();
    if col_index >= col_count {
        return set_cell_error(
            display_path,
            &format!(
                "col_index {} out of range (0-{}) in table {} row {}",
                col_index,
                col_count.saturating_sub(1),
                table_index,
                row_index
            ),
        );
    }
    let cell = match row.cells.get_mut(col_index) {
        Some(docx_rs::TableRowChild::TableCell(cell)) => cell,
        _ => return set_cell_error(display_path, "col_index does not point to a table cell"),
    };

    set_cell_text(cell, cell_text);

    if let Err(e) = pack_docx(docx, path) {
        return set_cell_error(display_path, &e);
    }

    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some("set_cell".to_string()),
        replacements: Some(1),
        lines: None,
        inserted_lines: None,
        deleted_lines: None,
        preview: Some(vec![format!(
            "Set cell (table {}, row {}, col {}) to '{}' in DOCX.",
            table_index, row_index, col_index, cell_text
        )]),
        total_lines: None,
        created: Some(false),
    }
}

fn set_cell_error(display_path: &str, error: &str) -> FileEditResult {
    FileEditResult {
        file: display_path.to_string(),
        success: false,
        error: Some(error.to_string()),
        mode: Some("set_cell".to_string()),
        replacements: None,
        lines: None,
        inserted_lines: None,
        deleted_lines: None,
        preview: None,
        total_lines: None,
        created: None,
    }
}

/// Replace the cell's content with a single paragraph holding `text`, keeping
/// the first paragraph's style and the first run's character properties.
fn set_cell_text(cell: &mut docx_rs::TableCell, text: &str) {
    let mut para = docx_rs::Paragraph::new();
    let mut run_property = None;
    for content in &mut cell.children {
        if let docx_rs::TableCellContent::Paragraph(existing) = content {
            para.property = existing.property.clone();
            run_property = existing.children.iter().find_map(|pc| match pc {
                docx_rs::ParagraphChild::Run(run) => Some(run.run_property.clone()),
                _ => None,
            });
            break;
        }
    }
    let mut run = docx_rs::Run::new().add_text(text);
    if let Some(rp) = run_property {
        run.run_property = rp;
    }
    para.children
        .push(docx_rs::ParagraphChild::Run(Box::new(run)));
    cell.children = vec![docx_rs::TableCellContent::Paragraph(Box::new(para))];
}

/// F-D13: builds the image for `insert_image`. `image_options` takes over the
/// legacy `image_width` (both may be given only when they agree); a single
/// side keeps the original aspect ratio.
fn insert_image_pic(
    op: &OfficeParams,
    img_path: &Path,
    img_data: &[u8],
    working_dir: &Path,
) -> Result<docx_rs::Pic, String> {
    let options = op.image_options.as_ref();
    let option_width = options.and_then(|options| options.width);
    if let (Some(width), Some(option_width)) = (op.image_width, option_width) {
        if (width - option_width).abs() > f64::EPSILON {
            return Err(
                "image_width and image_options.width disagree: pass only one of them.".to_string(),
            );
        }
    }
    let width = op.image_width.or(option_width);
    let height = options.and_then(|options| options.height);
    // F-O12: rotation/crop/grayscale transform the pixels **at insertion time**
    // (in memory; the source file is never modified).
    if let Some(transform) = requested_image_transform(options)? {
        let (data, px_w, px_h) = transform_image(img_data, transform)?;
        let (width_emu, height_emu) = docx_content::image_emu(px_w, px_h, width, height)?;
        return Ok(docx_rs::Pic::new(&data).size(width_emu, height_emu));
    }
    if height.is_none() {
        return match width {
            Some(width) => pic_with_width(img_path, img_data, width),
            None => Ok(docx_rs::Pic::new(img_data)),
        };
    }
    docx_content::load_image_pic(&img_path.to_string_lossy(), width, height, working_dir)
}

/// The F-O12 image transform of one `image_options` value: `None` when no
/// transform was requested, an error for an unsupported request (a rotation
/// that is not a multiple of 90).
fn requested_image_transform(
    options: Option<&ImageOptions>,
) -> Result<Option<ImageTransform>, String> {
    let Some(options) = options else {
        return Ok(None);
    };
    let rotation = options.rotation.unwrap_or(0);
    if rotation % 90 != 0 {
        return Err(format!(
            "invalid image_options.rotation {rotation}: use a multiple of 90 (90 | 180 | 270; 0 and 360 are no-ops)."
        ));
    }
    let grayscale = options.grayscale.unwrap_or(false);
    if rotation == 0 && options.crop.is_none() && !grayscale {
        return Ok(None);
    }
    Ok(Some(ImageTransform {
        rotation: rotation.rem_euclid(360),
        crop: options.crop,
        grayscale,
    }))
}

/// One F-O12 image transform (normalized rotation, crop in source pixels,
/// grayscale flag).
#[derive(Debug, Clone, Copy)]
struct ImageTransform {
    rotation: i64,
    crop: Option<crate::mcp::tools::office::ImageCrop>,
    grayscale: bool,
}

/// Applies an F-O12 transform in memory and returns the PNG bytes plus the
/// pixel size of the result (the DOCX writer stores every image as `.png`, so
/// re-encoding keeps the package consistent).
fn transform_image(data: &[u8], transform: ImageTransform) -> Result<(Vec<u8>, u32, u32), String> {
    let mut image =
        image::load_from_memory(data).map_err(|e| tool_err!("decode the image to transform", e))?;
    if let Some(crop) = transform.crop {
        if crop.width == 0 || crop.height == 0 {
            return Err(format!(
                "invalid image_options.crop: width and height must be positive (got {}x{}).",
                crop.width, crop.height
            ));
        }
        let (width, height) = (image.width(), image.height());
        if crop.x.saturating_add(crop.width) > width || crop.y.saturating_add(crop.height) > height
        {
            return Err(format!(
                "image_options.crop ({},{}) {}x{} is out of bounds: the image is {width}x{height} pixels.",
                crop.x, crop.y, crop.width, crop.height
            ));
        }
        image = image.crop_imm(crop.x, crop.y, crop.width, crop.height);
    }
    image = match transform.rotation {
        0 => image,
        90 => image.rotate90(),
        180 => image.rotate180(),
        270 => image.rotate270(),
        other => {
            return Err(format!(
                "invalid image_options.rotation {other}: use a multiple of 90 (90 | 180 | 270)."
            ));
        }
    };
    if transform.grayscale {
        image = image.grayscale();
    }
    let (width, height) = (image.width(), image.height());
    let mut png = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| tool_err!("encode the transformed image", e))?;
    Ok((png, width, height))
}

/// Paragraph carrying the image, with the optional F-D13 alignment.
fn image_paragraph(pic: docx_rs::Pic, align: Option<&str>) -> Result<docx_rs::Paragraph, String> {
    let mut paragraph = docx_rs::Paragraph::new();
    if let Some(align) = align {
        paragraph = paragraph.align(docx_content::parse_alignment(align)?);
    }
    Ok(paragraph.add_run(docx_rs::Run::new().add_image(pic)))
}

/// Build a Pic scaled to `width_inches` wide, preserving the image aspect ratio.
fn pic_with_width(
    img_path: &Path,
    img_data: &[u8],
    width_inches: f64,
) -> Result<docx_rs::Pic, String> {
    if !width_inches.is_finite() || width_inches <= 0.0 {
        return Err(format!(
            "image_width must be a positive number of inches, got {}",
            width_inches
        ));
    }
    let (px_w, px_h) =
        image::image_dimensions(img_path).map_err(|e| tool_err!("read image dimensions", e))?;
    if px_w == 0 || px_h == 0 {
        return Err("Image has zero width or height".to_string());
    }
    let width_emu = width_inches * 914_400.0;
    if width_emu > f64::from(u32::MAX) {
        return Err(format!("image_width {} inches is too large", width_inches));
    }
    let width_emu = width_emu.round() as u64;
    let height_emu = (width_emu * u64::from(px_h) / u64::from(px_w)).max(1);
    Ok(docx_rs::Pic::new(img_data).size(width_emu as u32, height_emu as u32))
}

fn markdown_table_to_docx(markdown: &str) -> docx_rs::Table {
    crate::utils::markdown_to_docx::markdown_table_to_docx_full(markdown)
}

fn collect_paragraph_text(para: &docx_rs::Paragraph) -> String {
    let mut text = String::new();
    for child in &para.children {
        match child {
            docx_rs::ParagraphChild::Run(run) => {
                for rc in &run.children {
                    if let docx_rs::RunChild::Text(t) = rc {
                        text.push_str(&t.text);
                    }
                }
            }
            docx_rs::ParagraphChild::Insert(ins) => {
                for ic in &ins.children {
                    if let docx_rs::InsertChild::Run(run) = ic {
                        for rc in &run.children {
                            if let docx_rs::RunChild::Text(t) = rc {
                                text.push_str(&t.text);
                            }
                        }
                    }
                }
            }
            docx_rs::ParagraphChild::Hyperlink(hl) => {
                for hc in &hl.children {
                    if let docx_rs::ParagraphChild::Run(run) = hc {
                        for rc in &run.children {
                            if let docx_rs::RunChild::Text(t) = rc {
                                text.push_str(&t.text);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    text
}

// ============================================================================
// F-D11 document merge (fix2-office batch 3b)
// ============================================================================

/// Numbering id base for re-based source definitions (mirrors `docx_content`'s
/// custom base; the writer always emits its own abstract definition 1 / num 1,
/// so new ids must stay above the built-in pair).
const MERGE_NUMBERING_ID_BASE: usize = 100;

/// Fresh relationship-id prefixes for pictures/hyperlinks carried over from a
/// source document (R-11). Collisions with the target's own ids and with ids
/// handed out earlier are avoided through one shared taken-set (document.xml
/// relationship ids share a single id space across images and hyperlinks).
const MERGE_IMAGE_ID_PREFIX: &str = "rIdImageMerge";
const MERGE_HYPERLINK_ID_PREFIX: &str = "rIdHyperlinkMerge";

/// First free `<prefix>{n}` id, recording it in `taken`.
fn fresh_merge_id(
    taken: &mut std::collections::HashSet<String>,
    next: &mut usize,
    prefix: &str,
) -> String {
    loop {
        *next += 1;
        let candidate = format!("{prefix}{next}");
        if taken.insert(candidate.clone()) {
            return candidate;
        }
    }
}

/// Mutable state of one traversal pass over a document subtree.
struct MergeTransform<'a> {
    /// Image bytes of the document the subtree came from (`Docx.images`).
    images: &'a std::collections::HashMap<String, Vec<u8>>,
    /// `true` for source subtrees: pictures/hyperlinks get fresh ids.
    reidentify: bool,
    /// Source numbering id → target numbering id; `None` on the target pass
    /// (no remapping, no unresolved counting).
    numbering: Option<&'a std::collections::HashMap<usize, usize>>,
    /// Ids already used by the target (plus ids handed out so far).
    taken: &'a mut std::collections::HashSet<String>,
    next_image: usize,
    next_hyperlink: usize,
    pictures: usize,
    links: usize,
    remapped_numbering: usize,
    unresolved_numbering: usize,
}

impl MergeTransform<'_> {
    /// Re-attaches the media bytes of one picture and, on the source pass,
    /// hands it a fresh id. Missing media fails loudly (no silent empty parts).
    fn picture(&mut self, picture: &mut docx_rs::Pic) -> Result<(), String> {
        let bytes = self.images.get(&picture.id).ok_or_else(|| {
            format!(
                "the image '{}' has no media part, so its bytes cannot be re-attached; \
                 the merge was aborted without writing.",
                picture.id
            )
        })?;
        picture.image = bytes.clone();
        if self.reidentify {
            picture.id = fresh_merge_id(self.taken, &mut self.next_image, MERGE_IMAGE_ID_PREFIX);
            self.pictures += 1;
        } else {
            self.taken.insert(picture.id.clone());
        }
        Ok(())
    }

    /// Re-ids an external hyperlink on the source pass; the target pass only
    /// records its id.
    fn hyperlink(&mut self, link: &mut docx_rs::Hyperlink) {
        let docx_rs::HyperlinkData::External { rid, .. } = &mut link.link else {
            return;
        };
        if self.reidentify {
            *rid = fresh_merge_id(
                self.taken,
                &mut self.next_hyperlink,
                MERGE_HYPERLINK_ID_PREFIX,
            );
            self.links += 1;
        } else {
            self.taken.insert(rid.clone());
        }
    }

    /// Re-maps a paragraph's `numId` through the source numbering map.
    fn paragraph(&mut self, paragraph: &mut docx_rs::Paragraph) {
        let Some(map) = self.numbering else {
            return;
        };
        let Some(property) = &mut paragraph.property.numbering_property else {
            return;
        };
        let Some(id) = &property.id else {
            return;
        };
        match map.get(&id.id) {
            Some(new_id) => {
                property.id = Some(docx_rs::NumberingId::new(*new_id));
                self.remapped_numbering += 1;
            }
            None => self.unresolved_numbering += 1,
        }
    }
}

/// Applies the merge transform to one run (pictures only; text boxes carry no
/// media in the docx-rs model).
fn transform_run(run: &mut docx_rs::Run, ctx: &mut MergeTransform) -> Result<(), String> {
    for child in &mut run.children {
        if let docx_rs::RunChild::Drawing(drawing) = child {
            if let Some(docx_rs::DrawingData::Pic(picture)) = &mut drawing.data {
                ctx.picture(picture)?;
            }
        }
    }
    Ok(())
}

/// Walks every run container of a paragraph child list.
fn transform_paragraph_children(
    children: &mut [docx_rs::ParagraphChild],
    ctx: &mut MergeTransform,
) -> Result<(), String> {
    for child in children {
        match child {
            docx_rs::ParagraphChild::Run(run) => transform_run(run, ctx)?,
            docx_rs::ParagraphChild::Insert(insert) => {
                for inner in &mut insert.children {
                    if let docx_rs::InsertChild::Run(run) = inner {
                        transform_run(run, ctx)?;
                    }
                }
            }
            docx_rs::ParagraphChild::Delete(delete) => {
                for inner in &mut delete.children {
                    if let docx_rs::DeleteChild::Run(run) = inner {
                        transform_run(run, ctx)?;
                    }
                }
            }
            docx_rs::ParagraphChild::MoveFrom(moved) => {
                for inner in &mut moved.children {
                    if let docx_rs::MoveFromChild::Run(run) = inner {
                        transform_run(run, ctx)?;
                    }
                }
            }
            docx_rs::ParagraphChild::MoveTo(moved) => {
                for inner in &mut moved.children {
                    match inner {
                        docx_rs::MoveToChild::Run(run) => transform_run(run, ctx)?,
                        docx_rs::MoveToChild::Delete(delete) => {
                            for nested in &mut delete.children {
                                if let docx_rs::DeleteChild::Run(run) = nested {
                                    transform_run(run, ctx)?;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            docx_rs::ParagraphChild::Hyperlink(link) => {
                ctx.hyperlink(link);
                transform_paragraph_children(&mut link.children, ctx)?;
            }
            docx_rs::ParagraphChild::StructuredDataTag(tag) => transform_sdt(tag, ctx)?,
            _ => {}
        }
    }
    Ok(())
}

/// Applies the merge transform to one paragraph (numbering + contained runs).
fn transform_paragraph(
    paragraph: &mut docx_rs::Paragraph,
    ctx: &mut MergeTransform,
) -> Result<(), String> {
    ctx.paragraph(paragraph);
    transform_paragraph_children(&mut paragraph.children, ctx)
}

/// Applies the merge transform to one structured-data tag subtree.
fn transform_sdt(
    tag: &mut docx_rs::StructuredDataTag,
    ctx: &mut MergeTransform,
) -> Result<(), String> {
    for child in &mut tag.children {
        match child {
            docx_rs::StructuredDataTagChild::Run(run) => transform_run(run, ctx)?,
            docx_rs::StructuredDataTagChild::Paragraph(paragraph) => {
                transform_paragraph(paragraph, ctx)?
            }
            docx_rs::StructuredDataTagChild::Table(table) => transform_table(table, ctx)?,
            docx_rs::StructuredDataTagChild::StructuredDataTag(nested) => {
                transform_sdt(nested, ctx)?
            }
            _ => {}
        }
    }
    Ok(())
}

/// Applies the merge transform to one table (all cell content, nested tables
/// included).
fn transform_table(table: &mut docx_rs::Table, ctx: &mut MergeTransform) -> Result<(), String> {
    for row_child in &mut table.rows {
        let docx_rs::TableChild::TableRow(row) = row_child;
        for cell_child in &mut row.cells {
            let docx_rs::TableRowChild::TableCell(cell) = cell_child;
            for content in &mut cell.children {
                match content {
                    docx_rs::TableCellContent::Paragraph(paragraph) => {
                        transform_paragraph(paragraph, ctx)?
                    }
                    docx_rs::TableCellContent::Table(nested) => transform_table(nested, ctx)?,
                    docx_rs::TableCellContent::StructuredDataTag(tag) => transform_sdt(tag, ctx)?,
                    // TOC fields contain `instrText`, which the field-code gate
                    // refuses before a document is opened (unreachable here).
                    docx_rs::TableCellContent::TableOfContents(_) => {}
                }
            }
        }
    }
    Ok(())
}

/// Applies the merge transform to a document-child list (the transferable
/// variants; bookmarks/comments/sections/TOC are filtered by the caller).
fn transform_children(
    children: &mut [docx_rs::DocumentChild],
    ctx: &mut MergeTransform,
) -> Result<(), String> {
    for child in children {
        match child {
            docx_rs::DocumentChild::Paragraph(paragraph) => transform_paragraph(paragraph, ctx)?,
            docx_rs::DocumentChild::Table(table) => transform_table(table, ctx)?,
            docx_rs::DocumentChild::StructuredDataTag(tag) => transform_sdt(tag, ctx)?,
            _ => {}
        }
    }
    Ok(())
}

/// A source child that carries transferable content (paragraph/table/SDT).
fn is_mergeable_child(child: &docx_rs::DocumentChild) -> bool {
    matches!(
        child,
        docx_rs::DocumentChild::Paragraph(_)
            | docx_rs::DocumentChild::Table(_)
            | docx_rs::DocumentChild::StructuredDataTag(_)
    )
}

/// Re-bases the source numbering definitions into the target (fresh ids for
/// every `w:num` and its abstract definition) and returns the `numId` map the
/// cloned paragraphs are rewritten through.
fn rebase_numbering(
    target: &mut docx_rs::Docx,
    source: &docx_rs::Docx,
) -> std::collections::HashMap<usize, usize> {
    let mut map = std::collections::HashMap::new();
    for numbering in &source.numberings.numberings {
        let Some(abstract_number) = source
            .numberings
            .abstract_nums
            .iter()
            .find(|abstract_number| abstract_number.id == numbering.abstract_num_id)
        else {
            // Dangling source definition; the referencing paragraphs are
            // reported through `unresolved_numbering`.
            continue;
        };
        let abstract_id =
            docx_content::next_free_numbering_id(&target.numberings, MERGE_NUMBERING_ID_BASE);
        let mut copied_abstract = abstract_number.clone();
        copied_abstract.id = abstract_id;
        target.numberings =
            std::mem::take(&mut target.numberings).add_abstract_numbering(copied_abstract);

        let num_id =
            docx_content::next_free_numbering_id(&target.numberings, MERGE_NUMBERING_ID_BASE);
        let mut copied_numbering = numbering.clone();
        copied_numbering.id = num_id;
        copied_numbering.abstract_num_id = abstract_id;
        target.numberings = std::mem::take(&mut target.numberings).add_numbering(copied_numbering);

        map.insert(numbering.id, num_id);
    }
    map
}

/// `operation="merge_documents"` (F-D11): appends the body content of every
/// source DOCX to the target document.
///
/// Styles stay the target's ("first document wins"); each source subtree is
/// transferred at `DocumentChild` level (paragraphs, tables and structured
/// content, nested cell content included). R-11 handling: image bytes are
/// re-attached from the source `Docx.images` map (the docx-rs read→build path
/// never writes them back) and pictures/hyperlinks get fresh relationship ids;
/// source list numbering is re-based with fresh ids.
fn edit_docx_merge(
    canonical_path: &Path,
    display_path: &str,
    op: &OfficeParams,
    working_dir: &Path,
) -> FileEditResult {
    const MODE: &str = "merge_documents";
    let sources = match op.merge_paths.as_ref() {
        Some(paths) if !paths.is_empty() => paths,
        _ => {
            return edit_failure(
                display_path,
                MODE,
                "'merge_paths' (source DOCX list, at least one path) is required for operation=\"merge_documents\"."
                    .to_string(),
            )
        }
    };
    let page_breaks = op.page_breaks.unwrap_or(true);

    // Validate every source path before any document is opened.
    let mut source_paths: Vec<std::path::PathBuf> = Vec::new();
    for source in sources {
        let canonical = match crate::utils::file_utils::ensure_path_within_working_dir(
            Path::new(source),
            working_dir,
        ) {
            Ok(path) => path,
            Err(e) => return edit_failure(display_path, MODE, e),
        };
        if !canonical.is_file() {
            return edit_failure(
                display_path,
                MODE,
                format!(
                    "Source document '{}' does not exist or is not a file.",
                    source
                ),
            );
        }
        if crate::utils::file_utils::get_file_extension(&canonical).unwrap_or_default() != "docx" {
            return edit_failure(
                display_path,
                MODE,
                format!("Source document '{}' must be a .docx file.", source),
            );
        }
        source_paths.push(canonical);
    }

    let target_data = match std::fs::read(canonical_path) {
        Ok(data) => data,
        Err(e) => return edit_failure(display_path, MODE, tool_err!("read DOCX file", e)),
    };
    let mut target = match docx_rs::read_docx(&target_data) {
        Ok(docx) => docx,
        Err(e) => return edit_failure(display_path, MODE, tool_err!("parse DOCX", e)),
    };

    // Target pass: re-attach its own image bytes (the read→build path would
    // write empty media parts) and record every id already in use.
    let target_images: std::collections::HashMap<String, Vec<u8>> = target
        .images
        .iter()
        .map(|(id, _, image, _)| (id.clone(), image.0.clone()))
        .collect();
    let mut taken: std::collections::HashSet<String> = std::collections::HashSet::new();
    {
        let mut ctx = MergeTransform {
            images: &target_images,
            reidentify: false,
            numbering: None,
            taken: &mut taken,
            next_image: 0,
            next_hyperlink: 0,
            pictures: 0,
            links: 0,
            remapped_numbering: 0,
            unresolved_numbering: 0,
        };
        if let Err(e) = transform_children(&mut target.document.children, &mut ctx) {
            return edit_failure(
                display_path,
                MODE,
                format!("In the target document, {e} (the target was not modified)"),
            );
        }
    }

    let mut appended = 0usize;
    let mut page_breaks_inserted = 0usize;
    let mut pictures_reidentified = 0usize;
    let mut links_reidentified = 0usize;
    let mut numbering_remapped = 0usize;
    let mut numbering_unresolved = 0usize;
    let mut reports: Vec<String> = Vec::new();
    let mut has_content = !target.document.children.is_empty();

    for (index, source_path) in source_paths.iter().enumerate() {
        let source_display = strip_unc_prefix(&source_path.to_string_lossy());
        if let Ok(metadata) = std::fs::metadata(source_path) {
            if metadata.len() > crate::utils::file_utils::MAX_READ_FILE_SIZE {
                return edit_failure(
                    display_path,
                    MODE,
                    format!(
                        "Source document '{}' exceeds the maximum file size; the merge was aborted without writing.",
                        source_display
                    ),
                );
            }
        }
        if let Err(e) = crate::mcp::tools::office::read::check_office_uncompressed_size(
            source_path,
            crate::mcp::tools::office::read::MAX_OFFICE_UNCOMPRESSED_SIZE,
        ) {
            return edit_failure(
                display_path,
                MODE,
                format!("Source document '{}': {e}", source_display),
            );
        }
        let data = match std::fs::read(source_path) {
            Ok(data) => data,
            Err(e) => return edit_failure(display_path, MODE, tool_err!("read source DOCX", e)),
        };
        let source = match docx_rs::read_docx(&data) {
            Ok(docx) => docx,
            Err(e) => {
                return edit_failure(
                    display_path,
                    MODE,
                    tool_err!(format!("parse source DOCX '{}'", source_display), e),
                )
            }
        };

        let mut incoming: Vec<docx_rs::DocumentChild> = source
            .document
            .children
            .iter()
            .filter(|child| is_mergeable_child(child))
            .cloned()
            .collect();
        if incoming.is_empty() {
            reports.push(format!(
                "{}: '{}' has no transferable content (paragraphs/tables).",
                index + 1,
                source_display
            ));
            continue;
        }

        let numbering = rebase_numbering(&mut target, &source);
        let source_images: std::collections::HashMap<String, Vec<u8>> = source
            .images
            .iter()
            .map(|(id, _, image, _)| (id.clone(), image.0.clone()))
            .collect();
        {
            let mut ctx = MergeTransform {
                images: &source_images,
                reidentify: true,
                numbering: Some(&numbering),
                taken: &mut taken,
                next_image: 0,
                next_hyperlink: 0,
                pictures: 0,
                links: 0,
                remapped_numbering: 0,
                unresolved_numbering: 0,
            };
            if let Err(e) = transform_children(&mut incoming, &mut ctx) {
                return edit_failure(
                    display_path,
                    MODE,
                    format!(
                        "In source '{}', {e} (the target document was not modified)",
                        source_display
                    ),
                );
            }
            pictures_reidentified += ctx.pictures;
            links_reidentified += ctx.links;
            numbering_remapped += ctx.remapped_numbering;
            numbering_unresolved += ctx.unresolved_numbering;
        }

        if page_breaks && has_content {
            target
                .document
                .children
                .push(docx_rs::DocumentChild::Paragraph(Box::new(
                    docx_rs::Paragraph::new()
                        .add_run(docx_rs::Run::new().add_break(docx_rs::BreakType::Page)),
                )));
            page_breaks_inserted += 1;
        }
        appended += incoming.len();
        has_content = true;
        target.document.children.extend(incoming);
        reports.push(format!(
            "{}: appended content of '{}'.",
            index + 1,
            source_display
        ));
    }

    docx_content::ensure_docx_styles(&mut target, &[]);
    if let Err(e) = pack_docx(target, canonical_path) {
        return edit_failure(display_path, MODE, e);
    }

    let mut preview = vec![format!(
        "Merged {} source document(s) into the target DOCX ({} top-level element(s) appended).",
        source_paths.len(),
        appended
    )];
    preview.extend(reports);
    preview.push(format!(
        "Inserted {} page break(s) (page_breaks={}).",
        page_breaks_inserted, page_breaks
    ));
    if pictures_reidentified > 0 {
        preview.push(format!(
            "Re-numbered {} image(s) with fresh relationship ids (R-11).",
            pictures_reidentified
        ));
    }
    if links_reidentified > 0 {
        preview.push(format!(
            "Re-numbered {} hyperlink(s) with fresh relationship ids.",
            links_reidentified
        ));
    }
    if numbering_remapped > 0 {
        preview.push(format!(
            "Re-based {} list numbering reference(s) onto fresh target definitions.",
            numbering_remapped
        ));
    }
    if numbering_unresolved > 0 {
        preview.push(format!(
            "{} list numbering reference(s) had no definition in their source and were kept as-is.",
            numbering_unresolved
        ));
    }
    FileEditResult {
        file: display_path.to_string(),
        success: true,
        error: None,
        mode: Some(MODE.to_string()),
        replacements: Some(appended),
        lines: None,
        inserted_lines: Some(appended),
        deleted_lines: None,
        preview: Some(preview),
        total_lines: None,
        created: Some(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tools::office::docx_content::ContentBlock;

    fn params(operation: &str, path: &Path) -> OfficeParams {
        let mut params = crate::mcp::tools::office::test_fixtures::office_params(operation, path);
        params.file_type = Some("docx".to_string());
        params
    }

    fn blocks(json: serde_json::Value) -> Vec<ContentBlock> {
        serde_json::from_value(json).expect("blocks must deserialize")
    }

    fn read_zip_entry(path: &Path, entry: &str) -> String {
        let data = std::fs::read(path).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
        let mut file = archive.by_name(entry).unwrap();
        let mut out = String::new();
        std::io::Read::read_to_string(&mut file, &mut out).unwrap();
        out
    }

    /// Minimal DOCX written directly through docx-rs.
    fn write_base_docx(path: &Path, text: &str) {
        let docx = docx_rs::Docx::new()
            .add_paragraph(docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text(text)));
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .expect("pack base docx");
        std::fs::write(path, output).expect("write base docx");
    }

    fn count_occurrences(haystack: &str, needle: &str) -> usize {
        haystack.matches(needle).count()
    }

    #[test]
    fn test_insert_blocks_after_find_text() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("insert.docx");
        write_base_docx(&docx_path, "Anchor paragraph");

        let mut op = params("insert", &docx_path);
        op.find_text = Some("Anchor".to_string());
        op.location = Some("after".to_string());
        op.blocks = Some(blocks(serde_json::json!([
            {"type": "heading", "level": 1, "text": "Inserted Heading"},
            {"type": "list", "ordered": true, "items": [{"text": "item"}]}
        ])));

        let result = edit_docx_complex(&docx_path, &op, "office_insert", dir.path());
        assert!(result.success, "{result:?}");
        assert_eq!(result.inserted_lines, Some(2));

        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("Inserted Heading"), "{document}");
        assert!(
            document.contains(r#"<w:pStyle w:val="Heading1" />"#),
            "{document}"
        );
        assert!(document.contains("<w:numPr>"), "{document}");
        assert!(document.contains("Anchor paragraph"), "{document}");

        let styles = read_zip_entry(&docx_path, "word/styles.xml");
        assert!(styles.contains(r#"w:styleId="Heading1""#), "{styles}");
        let numbering = read_zip_entry(&docx_path, "word/numbering.xml");
        assert!(numbering.contains("<w:abstractNum"), "{numbering}");
    }

    #[test]
    fn test_insert_blocks_rejects_markdown_conflict() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("conflict.docx");
        write_base_docx(&docx_path, "Anchor");

        let mut op = params("insert", &docx_path);
        op.blocks = Some(blocks(
            serde_json::json!([{"type": "paragraph", "text": "b"}]),
        ));
        op.markdown = Some("## markdown".to_string());

        let result = edit_docx_complex(&docx_path, &op, "office_insert", dir.path());
        assert!(!result.success);
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("mutually exclusive"),
            "{result:?}"
        );
    }

    #[test]
    fn test_insert_requires_a_content_source() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("empty.docx");
        write_base_docx(&docx_path, "Anchor");

        let op = params("insert", &docx_path);
        let result = edit_docx_complex(&docx_path, &op, "office_insert", dir.path());
        assert!(!result.success);
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("markdown or blocks is required"),
            "{result:?}"
        );
    }

    #[test]
    fn test_insert_markdown_still_works() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("markdown.docx");
        write_base_docx(&docx_path, "Anchor");

        let mut op = params("insert", &docx_path);
        op.markdown = Some("## Markdown Section".to_string());

        let result = edit_docx_complex(&docx_path, &op, "office_insert", dir.path());
        assert!(result.success, "{result:?}");
        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("Markdown Section"), "{document}");
        // the markdown path also upgrades the style baseline (P0-A fix).
        let styles = read_zip_entry(&docx_path, "word/styles.xml");
        assert!(styles.contains(r#"w:styleId="Heading2""#), "{styles}");
    }

    #[test]
    fn test_insert_does_not_duplicate_existing_styles() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("existing-style.docx");
        let docx = docx_rs::Docx::new()
            .add_style(
                docx_rs::Style::new("Heading1", docx_rs::StyleType::Paragraph)
                    .name("Heading 1")
                    .size(48),
            )
            .add_paragraph(docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("A")));
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .unwrap();
        std::fs::write(&docx_path, output).unwrap();

        let mut op = params("insert", &docx_path);
        op.blocks = Some(blocks(
            serde_json::json!([{"type": "heading", "level": 1, "text": "H"}]),
        ));

        let result = edit_docx_complex(&docx_path, &op, "office_insert", dir.path());
        assert!(result.success, "{result:?}");
        let styles = read_zip_entry(&docx_path, "word/styles.xml");
        assert_eq!(
            count_occurrences(&styles, r#"w:styleId="Heading1""#),
            1,
            "existing style definition must not be duplicated: {styles}"
        );
    }

    #[test]
    fn test_replace_with_blocks_replaces_matched_element() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("replace.docx");
        write_base_docx(&docx_path, "Old paragraph to replace");

        let mut op = params("replace", &docx_path);
        op.find_text = Some("Old paragraph".to_string());
        op.blocks = Some(blocks(serde_json::json!([
            {"type": "heading", "level": 2, "text": "New Heading"},
            {"type": "quote", "text": "new quote"}
        ])));

        let result = edit_docx_complex(&docx_path, &op, "office_replace", dir.path());
        assert!(result.success, "{result:?}");
        assert_eq!(result.replacements, Some(1));

        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("New Heading"), "{document}");
        assert!(document.contains("new quote"), "{document}");
        assert!(
            !document.contains("Old paragraph to replace"),
            "matched element must be replaced: {document}"
        );
        let styles = read_zip_entry(&docx_path, "word/styles.xml");
        assert!(styles.contains(r#"w:styleId="Quote""#), "{styles}");
    }

    #[test]
    fn test_replace_with_blocks_requires_match() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("nomatch.docx");
        write_base_docx(&docx_path, "Some text");

        let mut op = params("replace", &docx_path);
        op.find_text = Some("missing".to_string());
        op.blocks = Some(blocks(
            serde_json::json!([{"type": "paragraph", "text": "x"}]),
        ));

        let result = edit_docx_complex(&docx_path, &op, "office_replace", dir.path());
        assert!(!result.success);
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("Could not find 'missing'"),
            "{result:?}"
        );
    }

    #[test]
    fn test_replace_blocks_conflict_with_new_string() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("conflict-replace.docx");
        write_base_docx(&docx_path, "Some text");

        let mut op = params("replace", &docx_path);
        op.find_text = Some("Some".to_string());
        op.new_string = Some("Other".to_string());
        op.blocks = Some(blocks(
            serde_json::json!([{"type": "paragraph", "text": "x"}]),
        ));

        let result = edit_docx_complex(&docx_path, &op, "office_replace", dir.path());
        assert!(!result.success);
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("mutually exclusive"),
            "{result:?}"
        );
    }

    #[test]
    fn test_replace_with_empty_blocks_is_rejected() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("empty-blocks.docx");
        write_base_docx(&docx_path, "Some text");

        let mut op = params("replace", &docx_path);
        op.find_text = Some("Some".to_string());
        op.blocks = Some(Vec::new());

        let result = edit_docx_complex(&docx_path, &op, "office_replace", dir.path());
        assert!(!result.success);
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("must not be empty"),
            "{result:?}"
        );
    }

    #[test]
    fn test_replace_text_path_still_works() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("text-replace.docx");
        write_base_docx(&docx_path, "plain text");

        let mut op = params("replace", &docx_path);
        op.find_text = Some("plain".to_string());
        op.new_string = Some("fancy".to_string());

        let result = edit_docx_complex(&docx_path, &op, "office_replace", dir.path());
        assert!(result.success, "{result:?}");
        assert_eq!(result.replacements, Some(1));
        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("fancy text"), "{document}");
    }

    #[test]
    fn test_insert_blocks_with_numbering_registers_numbering_part() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("numbering.docx");
        write_base_docx(&docx_path, "Anchor");

        let mut op = params("insert", &docx_path);
        op.blocks = Some(blocks(serde_json::json!([{
            "type": "list", "ordered": false,
            "items": [{"text": "first", "level": 1}]
        }])));

        let result = edit_docx_complex(&docx_path, &op, "office_insert", dir.path());
        assert!(result.success, "{result:?}");
        let rels = read_zip_entry(&docx_path, "word/_rels/document.xml.rels");
        assert!(rels.contains("numbering.xml"), "{rels}");
        let numbering = read_zip_entry(&docx_path, "word/numbering.xml");
        assert!(
            numbering.contains(r#"<w:numFmt w:val="bullet" />"#),
            "{numbering}"
        );
    }

    // ---- fix2-office 批 2: format_options (F-D5/F-D6/F-D7) ----

    fn format_options(json: &str) -> crate::mcp::tools::office::FormatOptions {
        serde_json::from_str(json).expect("format options JSON")
    }

    fn tiny_bmp_bytes() -> Vec<u8> {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            2,
            2,
            image::Rgb([0, 128, 255]),
        ));
        let mut cursor = std::io::Cursor::new(Vec::new());
        img.write_to(&mut cursor, image::ImageFormat::Bmp).unwrap();
        cursor.into_inner()
    }

    /// Paragraph 0 = plain "HelloWorld"; paragraph 1 = external hyperlink;
    /// paragraph 2 = embedded image.
    fn write_rich_docx(path: &Path) {
        let link = docx_rs::Hyperlink::new(
            "https://example.com".to_string(),
            docx_rs::HyperlinkType::External,
        )
        .add_run(docx_rs::Run::new().add_text("link text"));
        let pic = docx_rs::Pic::new_with_dimensions(tiny_bmp_bytes(), 2, 2);
        let docx = docx_rs::Docx::new()
            .add_paragraph(
                docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("HelloWorld")),
            )
            .add_paragraph(docx_rs::Paragraph::new().add_hyperlink(link))
            .add_paragraph(docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_image(pic)));
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .expect("pack rich docx");
        std::fs::write(path, output).expect("write rich docx");
    }

    #[test]
    fn test_format_text_char_range_splits_run_without_breaking_hyperlinks_or_images() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("char-range.docx");
        write_rich_docx(&docx_path);

        let mut op = params("format", &docx_path);
        op.format_options = Some(format_options(
            r#"{"text":{"bold":true},"target_ref":{"paragraph_index":0,"char_range":{"start":5,"end":10}}}"#,
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(result.success, "{result:?}");
        assert_eq!(result.replacements, Some(1));
        // P2-3: pure-text splitting needs no whole-run fallback note.
        let preview = result.preview.as_deref().unwrap_or_default().join(" ");
        assert!(!preview.contains("unsplittable"), "{preview}");

        let document = read_zip_entry(&docx_path, "word/document.xml");
        // "World" is now its own bold run, "Hello" stayed plain.
        assert_eq!(document.matches("<w:b />").count(), 1, "{document}");
        assert!(document.contains(">Hello<"), "{document}");
        assert!(document.contains(">World<"), "{document}");
        // hyperlink and image runs are untouched (R-9).
        assert_eq!(document.matches("<w:hyperlink").count(), 1, "{document}");
        assert_eq!(document.matches("<w:drawing>").count(), 1, "{document}");
        assert!(document.contains("link text"), "{document}");
    }

    #[test]
    fn test_format_text_char_range_on_hyperlink_reports_whole_run_fallback() {
        // P2-3: a range inside the hyperlink paragraph cannot be split without
        // rebuilding the hyperlink, so the whole run is formatted — and the
        // response must say so instead of claiming range-exact formatting.
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("char-range-hyperlink.docx");
        write_rich_docx(&docx_path);

        let mut op = params("format", &docx_path);
        op.format_options = Some(format_options(
            r#"{"text":{"bold":true},"target_ref":{"paragraph_index":1,"char_range":{"start":2,"end":5}}}"#,
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(result.success, "{result:?}");
        let preview = result.preview.as_deref().unwrap_or_default().join(" ");
        assert!(
            preview.contains("unsplittable run(s)") && preview.contains("formatted whole"),
            "{preview}"
        );

        let document = read_zip_entry(&docx_path, "word/document.xml");
        // The hyperlink structure survives (only its run was formatted whole).
        assert_eq!(document.matches("<w:hyperlink").count(), 1, "{document}");
        assert_eq!(document.matches("<w:drawing>").count(), 1, "{document}");
        assert!(document.contains("link text"), "{document}");
        assert!(document.contains("<w:b />"), "{document}");
    }

    #[test]
    fn test_format_text_find_text_formats_matching_runs() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("run-format.docx");
        write_rich_docx(&docx_path);

        // find_text matches inside the hyperlink run: the run is formatted and
        // the hyperlink structure survives.
        let mut op = params("format", &docx_path);
        op.find_text = Some("link".to_string());
        op.format_options = Some(format_options(
            r##"{"text":{"italic":true,"color":"#FF0000"}}"##,
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(result.success, "{result:?}");

        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert_eq!(document.matches("<w:hyperlink").count(), 1, "{document}");
        assert!(document.contains("<w:i />"), "{document}");
        assert!(document.contains("FF0000"), "{document}");

        // Plain text path: bold the first run of paragraph 0.
        let mut op = params("format", &docx_path);
        op.find_text = Some("Hello".to_string());
        op.format_options = Some(format_options(r#"{"text":{"bold":true}}"#));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(result.success, "{result:?}");
        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("<w:b />"), "{document}");
        assert_eq!(document.matches("<w:drawing>").count(), 1, "{document}");
    }

    #[test]
    fn test_format_paragraph_applies_alignment_and_indent() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("para-format.docx");
        let docx = docx_rs::Docx::new()
            .add_paragraph(docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("one")))
            .add_paragraph(docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("two")));
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .unwrap();
        std::fs::write(&docx_path, output).unwrap();

        let mut op = params("format", &docx_path);
        op.format_options = Some(format_options(
            r#"{"paragraph":{"align":"center","indent_left":0.5,"line_spacing":1.5},"target_ref":{"paragraph_index":1}}"#,
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(result.success, "{result:?}");
        assert_eq!(result.replacements, Some(1));

        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert_eq!(
            document.matches(r#"<w:jc w:val="center" />"#).count(),
            1,
            "{document}"
        );
        assert!(document.contains(r#"w:left="720""#), "{document}");
        assert!(document.contains(r#"w:line="360""#), "{document}");
    }

    #[test]
    fn test_format_table_applies_merge_shading_and_widths() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("table-format.docx");
        let cell = |text: &str| {
            docx_rs::TableCell::new().add_paragraph(
                docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text(text)),
            )
        };
        let table = docx_rs::Table::new(vec![
            docx_rs::TableRow::new(vec![cell("h1"), cell("h2")]),
            docx_rs::TableRow::new(vec![cell("a"), cell("b")]),
        ]);
        let docx = docx_rs::Docx::new().add_table(table);
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .unwrap();
        std::fs::write(&docx_path, output).unwrap();

        let mut op = params("format", &docx_path);
        op.table_index = Some(0);
        op.format_options = Some(format_options(
            r#"{"table":{"header":true,"header_fill":"ABC123","column_widths":[1.0,2.0],"merge":{"start_row":0,"start_col":0,"end_row":1,"end_col":1}}}"#,
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(result.success, "{result:?}");

        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("ABC123"), "header shading: {document}");
        assert_eq!(
            document.matches(r#"<w:gridSpan w:val="2" />"#).count(),
            2,
            "{document}"
        );
        assert!(
            document.contains(r#"<w:vMerge w:val="restart" />"#),
            "{document}"
        );
        assert!(
            document.contains(r#"<w:vMerge w:val="continue" />"#),
            "{document}"
        );
        assert!(
            document.contains(r#"<w:gridCol w:w="1440" w:type="dxa" />"#),
            "{document}"
        );
        assert!(
            document.contains(r#"<w:gridCol w:w="2880" w:type="dxa" />"#),
            "{document}"
        );

        // Out-of-range table index fails loudly.
        let mut op = params("format", &docx_path);
        op.table_index = Some(3);
        op.format_options = Some(format_options(r#"{"table":{"header":true}}"#));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(!result.success);
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("table_index 3 is out of range"),
            "{result:?}"
        );
    }

    #[test]
    fn test_format_document_applies_page_settings() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("page-format.docx");
        write_base_docx(&docx_path, "body");

        let mut op = params("format", &docx_path);
        op.format_options = Some(format_options(
            r#"{"document":{"page_size":"letter","orientation":"landscape","margins":{"top":1.0,"left":0.5}}}"#,
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(result.success, "{result:?}");
        assert_eq!(result.replacements, Some(1));

        let document = read_zip_entry(&docx_path, "word/document.xml");
        // D11: landscape swaps the axes (Letter portrait is 12240x15840).
        assert!(document.contains(r#"w:w="15840""#), "{document}");
        assert!(document.contains(r#"w:h="12240""#), "{document}");
        assert!(document.contains(r#"w:orient="landscape""#), "{document}");
        assert!(document.contains(r#"<w:pgMar w:top="1440""#), "{document}");
        assert!(document.contains(r#"w:left="720""#), "{document}");
        // untouched margins keep the defaults (bottom/right = 1701).
        assert!(document.contains(r#"w:bottom="1701""#), "{document}");
    }

    #[test]
    fn test_insert_table_with_table_options() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("insert-table-options.docx");
        write_base_docx(&docx_path, "Anchor");

        let mut op = params("insert_table", &docx_path);
        op.markdown = Some("| A | B |\n| --- | --- |\n| 1 | 2 |".to_string());
        op.table_options = Some(
            serde_json::from_str(r#"{"header_fill":"ABC123","column_widths":[1.0,2.0]}"#)
                .expect("table options"),
        );
        let result = edit_docx_complex(&docx_path, &op, "office_insert_table", dir.path());
        assert!(result.success, "{result:?}");

        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("ABC123"), "{document}");
        assert!(
            document.contains(r#"<w:gridCol w:w="1440" w:type="dxa" />"#),
            "{document}"
        );
        assert!(
            document.contains(r#"<w:gridCol w:w="2880" w:type="dxa" />"#),
            "{document}"
        );
    }

    // ---- F-D9: semantic block replacement ----

    /// Heading skeleton used by the block-replacement cases: a TOC entry that
    /// repeats the first heading's text, then H1/H2 levels down to a final H1.
    fn write_block_fixture(path: &Path) {
        let mut docx = docx_rs::Docx::new();
        docx_content::ensure_docx_styles(&mut docx, &[]);
        let paragraph = |style: Option<&str>, text: &str| {
            let mut paragraph = docx_rs::Paragraph::new();
            if let Some(style) = style {
                paragraph = paragraph.style(style);
            }
            paragraph.add_run(docx_rs::Run::new().add_text(text))
        };
        for (style, text) in [
            (Some("TOC1"), "Section A"),
            (Some("Heading1"), "Section A"),
            (None, "intro a"),
            (Some("Heading2"), "Sub A1"),
            (None, "body a1"),
            (Some("Heading2"), "Sub A2"),
            (None, "body a2"),
            (Some("Heading1"), "Section B"),
            (None, "body b"),
        ] {
            docx = docx.add_paragraph(paragraph(style, text));
        }
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .expect("pack fixture");
        std::fs::write(path, output).expect("write fixture");
    }

    #[test]
    fn test_replace_block_below_same_level_stops_at_next_heading() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("block-below-same.docx");
        write_block_fixture(&docx_path);

        let mut op = params("replace", &docx_path);
        op.find_text = Some("Sub A1".to_string());
        op.location = Some("block_below".to_string());
        op.blocks = Some(blocks(
            serde_json::json!([{"type": "paragraph", "text": "new a1"}]),
        ));

        let result = edit_docx_complex(&docx_path, &op, "office_replace", dir.path());
        assert!(result.success, "{result:?}");
        assert_eq!(result.deleted_lines, Some(1));

        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("new a1"), "{document}");
        assert!(!document.contains("body a1"), "{document}");
        // same-level heading and everything else survive.
        assert!(document.contains("Sub A2"), "{document}");
        assert!(document.contains("body a2"), "{document}");
        assert!(document.contains("Section B"), "{document}");
    }

    #[test]
    fn test_replace_block_below_higher_level_heading_ends_block() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("block-below-higher.docx");
        write_block_fixture(&docx_path);

        let mut op = params("replace", &docx_path);
        op.find_text = Some("Sub A2".to_string());
        op.location = Some("block_below".to_string());
        op.markdown = Some("replacement a2".to_string());

        let result = edit_docx_complex(&docx_path, &op, "office_replace", dir.path());
        assert!(result.success, "{result:?}");

        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("replacement a2"), "{document}");
        assert!(!document.contains("body a2"), "{document}");
        // the higher-level (Heading1) follower closes the block.
        assert!(document.contains("Section B"), "{document}");
        assert!(document.contains("body b"), "{document}");
    }

    #[test]
    fn test_replace_block_below_nested_headings_until_document_end() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("block-below-end.docx");
        write_block_fixture(&docx_path);

        let mut op = params("replace", &docx_path);
        op.find_text = Some("Section A".to_string());
        op.location = Some("block_below".to_string());
        op.blocks = Some(blocks(
            serde_json::json!([{"type": "paragraph", "text": "rewritten section a"}]),
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_replace", dir.path());
        assert!(result.success, "{result:?}");

        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("rewritten section a"), "{document}");
        for removed in ["intro a", "Sub A1", "body a1", "Sub A2", "body a2"] {
            assert!(
                !document.contains(removed),
                "{removed} should be gone: {document}"
            );
        }
        assert!(document.contains("body b"), "{document}");

        // The TOC entry is not a heading, so the anchor resolved to the real
        // Heading1: the TOC paragraph survives (two "Section A" paragraphs).
        assert_eq!(count_occurrences(&document, "Section A"), 2, "{document}");

        // The last block of a document runs to the end of the body.
        let mut op_tail = params("replace", &docx_path);
        op_tail.find_text = Some("Section B".to_string());
        op_tail.location = Some("block_below".to_string());
        op_tail.blocks = Some(blocks(
            serde_json::json!([{"type": "paragraph", "text": "tail"}]),
        ));
        let result = edit_docx_complex(&docx_path, &op_tail, "office_replace", dir.path());
        assert!(result.success, "{result:?}");
        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(!document.contains("body b"), "{document}");
        assert!(document.contains("tail"), "{document}");
    }

    #[test]
    fn test_replace_block_between_removes_only_the_inner_elements() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("block-between.docx");
        write_block_fixture(&docx_path);

        let mut op = params("replace", &docx_path);
        op.find_text = Some("Sub A1".to_string());
        op.end_text = Some("Sub A2".to_string());
        op.location = Some("block_between".to_string());
        op.blocks = Some(blocks(
            serde_json::json!([{"type": "paragraph", "text": "between content"}]),
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_replace", dir.path());
        assert!(result.success, "{result:?}");
        assert_eq!(result.deleted_lines, Some(1));

        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("between content"), "{document}");
        assert!(!document.contains("body a1"), "{document}");
        assert!(document.contains("Sub A1"), "{document}");
        assert!(document.contains("Sub A2"), "{document}");
        assert!(document.contains("body a2"), "{document}");
    }

    #[test]
    fn test_block_between_requires_end_text_and_anchor() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("block-between-errors.docx");
        write_block_fixture(&docx_path);

        let mut op = params("replace", &docx_path);
        op.find_text = Some("Sub A1".to_string());
        op.location = Some("block_between".to_string());
        op.blocks = Some(blocks(
            serde_json::json!([{"type": "paragraph", "text": "x"}]),
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_replace", dir.path());
        assert!(!result.success);
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("end_text"),
            "{result:?}"
        );

        op.end_text = Some("missing anchor".to_string());
        let result = edit_docx_complex(&docx_path, &op, "office_replace", dir.path());
        assert!(!result.success);
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("end anchor 'missing anchor'"),
            "{result:?}"
        );
    }

    #[test]
    fn test_block_below_requires_a_heading_anchor() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("block-below-non-heading.docx");
        write_block_fixture(&docx_path);

        let mut op = params("replace", &docx_path);
        op.find_text = Some("body a1".to_string());
        op.location = Some("block_below".to_string());
        op.blocks = Some(blocks(
            serde_json::json!([{"type": "paragraph", "text": "x"}]),
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_replace", dir.path());
        assert!(!result.success);
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("Heading1..Heading9"),
            "{result:?}"
        );
    }

    #[test]
    fn test_block_below_falls_back_to_substring_anchor() {
        // P3-3: no paragraph matches "Sub A" exactly, so the substring fallback
        // must pick the Heading2 "Sub A1" (and still treat it as the anchor).
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("block-substring.docx");
        write_block_fixture(&docx_path);

        let mut op = params("replace", &docx_path);
        op.find_text = Some("Sub A".to_string());
        op.location = Some("block_below".to_string());
        op.blocks = Some(blocks(
            serde_json::json!([{"type": "paragraph", "text": "via substring"}]),
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_replace", dir.path());
        assert!(result.success, "{result:?}");

        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("via substring"), "{document}");
        assert!(!document.contains("body a1"), "{document}");
        assert!(document.contains("Sub A2"), "{document}");
    }

    // ---- P1-1: field-code gate (fix round) ----

    /// DOCX whose footer carries a PAGE field — exactly the shape batch 3's
    /// `format target=document` produces.
    fn write_field_docx(path: &Path) {
        let mut docx = docx_rs::Docx::new();
        docx_content::ensure_docx_styles(&mut docx, &[]);
        docx = docx
            .add_paragraph(docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("Body")));
        let spec: crate::mcp::tools::office::DocumentFormatSpec =
            serde_json::from_str(r#"{"footer":"Page {page} of {numpages}"}"#)
                .expect("document spec");
        docx_content::apply_document_format(&mut docx, &spec, None).expect("footer with fields");
        pack_docx(docx, path).expect("pack field docx");
    }

    /// DOCX with a TOC field (batch 1 output shape).
    fn write_toc_docx(path: &Path) {
        let mut docx = docx_rs::Docx::new();
        let spec = blocks(serde_json::json!([
            {"type": "heading", "level": 1, "text": "Chapter"},
            {"type": "toc", "title": "Contents", "max_level": 2}
        ]));
        docx_content::ensure_docx_styles(&mut docx, &spec);
        let children =
            docx_content::blocks_to_children(&spec, Path::new("."), None).expect("children");
        for child in children {
            match child {
                docx_rs::DocumentChild::TableOfContents(toc) => {
                    docx = docx.add_table_of_contents(*toc);
                }
                other => docx.document.children.push(other),
            }
        }
        pack_docx(docx, path).expect("pack toc docx");
    }

    /// D06: a PAGE/NUMPAGES footer written by `format document` must not lock
    /// the document — the edit goes through and the field survives the round
    /// trip (previously the whole edit face refused the file).
    #[test]
    fn d06_page_field_footer_document_stays_editable() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("field-footer.docx");
        write_field_docx(&docx_path);

        let mut op = params("insert", &docx_path);
        op.find_text = Some("Body".to_string());
        op.blocks = Some(blocks(
            serde_json::json!([{"type": "paragraph", "text": "added"}]),
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_insert", dir.path());
        assert!(result.success, "{result:?}");

        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("added"), "{document}");
        let footer = read_zip_entry(&docx_path, "word/footer1.xml");
        assert!(footer.contains("<w:instrText>PAGE</w:instrText>"), "{footer}");
        assert!(
            footer.contains("<w:instrText>NUMPAGES</w:instrText>"),
            "{footer}"
        );
        assert!(footer.contains("fldCharType=\"begin\""), "{footer}");
        assert!(footer.contains("fldCharType=\"end\""), "{footer}");
    }

    /// DOCX whose body carries a field code shaped the way Word writes one:
    /// leading and trailing space in the instruction text plus the
    /// `xml:space="preserve"` the writer adds for it (D5).
    fn write_space_field_docx(path: &Path) {
        let run = docx_rs::Run::new()
            .add_field_char(docx_rs::FieldCharType::Begin, false)
            .add_instr_text(docx_rs::InstrText::Unsupported(
                " PAGE  \\* MERGEFORMAT ".to_string(),
            ))
            .add_field_char(docx_rs::FieldCharType::Separate, false)
            .add_text("1")
            .add_field_char(docx_rs::FieldCharType::End, false);
        let docx = docx_rs::Docx::new().add_paragraph(
            docx_rs::Paragraph::new()
                .add_run(docx_rs::Run::new().add_text("Body"))
                .add_run(run),
        );
        pack_docx(docx, path).expect("pack space-field docx");
    }

    /// D5: the `xml:space="preserve"` of a field code survives a real edit. The
    /// `docx-rs` model carries the instruction text only, so the write exit
    /// re-emits the attribute the text calls for; before that, the first edit of
    /// a Word-authored file dropped it.
    #[test]
    fn d5_field_code_keeps_xml_space_preserve_across_edits() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("space-field.docx");
        write_space_field_docx(&docx_path);

        // The instruction text and its attribute survive an edit of the body.
        let field = r#"<w:instrText xml:space="preserve"> PAGE  \* MERGEFORMAT </w:instrText>"#;
        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains(field), "{document}");

        let (message, count) = edit_docx_string(&docx_path, "Body", "Changed", 0).expect("replace");
        assert_eq!(count, 1, "{message}");
        let after = read_zip_entry(&docx_path, "word/document.xml");
        assert!(after.contains("Changed"), "{after}");
        assert!(after.contains(field), "{after}");
    }

    /// D06: a TOC field must survive every write operation; the document stays
    /// editable afterwards (format, replace_text and a second insert).
    #[test]
    fn d06_toc_document_stays_editable() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("field-toc.docx");
        write_toc_docx(&docx_path);

        let mut op = params("format", &docx_path);
        op.format_options =
            Some(serde_json::from_str(r#"{"text":{"bold":true}}"#).expect("format options"));
        op.find_text = Some("Chapter".to_string());
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(result.success, "{result:?}");

        let toc = read_zip_entry(&docx_path, "word/document.xml");
        assert!(toc.contains("<w:instrText>TOC"), "{toc}");

        // The replace_text path (edit_docx_string) works on the same file.
        let (message, count) = edit_docx_string(&docx_path, "Chapter", "Renamed", 0).expect("replace");
        assert_eq!(count, 1, "{message}");
        let after = read_zip_entry(&docx_path, "word/document.xml");
        assert!(after.contains("Renamed"), "{after}");
        assert!(after.contains("<w:instrText>TOC"), "{after}");

        // And the field-bearing file is editable again after its own edit.
        let mut op = params("insert", &docx_path);
        op.find_text = Some("Renamed".to_string());
        op.blocks = Some(blocks(
            serde_json::json!([{"type": "paragraph", "text": "after toc"}]),
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_insert", dir.path());
        assert!(result.success, "{result:?}");
        let final_xml = read_zip_entry(&docx_path, "word/document.xml");
        assert!(final_xml.contains("after toc"), "{final_xml}");
        assert!(final_xml.contains("<w:instrText>TOC"), "{final_xml}");
    }

    #[test]
    fn test_document_without_fields_is_still_editable() {
        // Reverse direction: the gate must not touch ordinary documents.
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("plain.docx");
        write_base_docx(&docx_path, "Anchor paragraph");

        let mut op = params("insert", &docx_path);
        op.find_text = Some("Anchor".to_string());
        op.blocks = Some(blocks(
            serde_json::json!([{"type": "paragraph", "text": "plain insert"}]),
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_insert", dir.path());
        assert!(result.success, "{result:?}");
        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("plain insert"), "{document}");
    }

    #[test]
    fn test_delete_block_below_removes_the_block() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("delete-block.docx");
        write_block_fixture(&docx_path);

        let mut op = params("delete", &docx_path);
        op.find_text = Some("Sub A1".to_string());
        op.location = Some("block_below".to_string());
        let result = edit_docx_complex(&docx_path, &op, "office_delete", dir.path());
        assert!(result.success, "{result:?}");
        assert_eq!(result.deleted_lines, Some(1));

        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(!document.contains("body a1"), "{document}");
        assert!(document.contains("Sub A1"), "{document}");
        assert!(document.contains("body a2"), "{document}");
    }

    // ---- §5.10: zip-level document properties ----

    /// All package parts of a DOCX (name -> bytes) for the byte-identity check.
    fn package_parts(path: &Path) -> Vec<(String, Vec<u8>)> {
        let data = std::fs::read(path).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
        let mut parts = Vec::new();
        for index in 0..archive.len() {
            let mut file = archive.by_index(index).unwrap();
            let name = file.name().to_string();
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut file, &mut bytes).unwrap();
            parts.push((name, bytes));
        }
        parts
    }

    #[test]
    fn test_rewrite_document_properties_touches_only_the_property_parts() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("properties.docx");
        write_base_docx(&docx_path, "Body text");
        let before = package_parts(&docx_path);

        let properties: DocProperties = serde_json::from_str(
            r#"{"title":"T & <report>","author":"Alice","subject":"S","keywords":"a,b","comments":"note","category":"Cat"}"#,
        )
        .expect("properties");
        let updated = rewrite_document_properties(
            &docx_path,
            &PropertyUpdates {
                properties: &properties,
                timestamp: None,
                creator_fallback: "",
            },
        )
        .expect("rewrite properties");
        assert_eq!(
            updated,
            vec![
                "creator".to_string(),
                "title".to_string(),
                "subject".to_string(),
                "comments".to_string(),
                "keywords".to_string(),
                "category".to_string()
            ],
            "{updated:?}"
        );

        let core = read_zip_entry(&docx_path, "docProps/core.xml");
        assert!(
            core.contains("<dc:title>T &amp; &lt;report&gt;</dc:title>"),
            "{core}"
        );
        assert!(core.contains("<dc:creator>Alice</dc:creator>"), "{core}");
        assert!(
            core.contains("<cp:lastModifiedBy>Alice</cp:lastModifiedBy>"),
            "{core}"
        );
        assert!(core.contains("<dc:subject>S</dc:subject>"), "{core}");
        assert!(core.contains("<cp:keywords>a,b</cp:keywords>"), "{core}");
        assert!(
            core.contains("<dc:description>note</dc:description>"),
            "{core}"
        );
        // untouched timestamps (the writer's placeholder values stay).
        assert!(core.contains("1970-01-01T00:00:00Z"), "{core}");

        let app = read_zip_entry(&docx_path, "docProps/app.xml");
        assert!(app.contains("<Category>Cat</Category>"), "{app}");

        // Every other part is byte-identical; only the two property parts differ.
        let after = package_parts(&docx_path);
        assert_eq!(before.len(), after.len(), "part count changed");
        for (name, before_bytes) in &before {
            let after_bytes = after
                .iter()
                .find(|(candidate, _)| candidate == name)
                .map(|(_, bytes)| bytes)
                .unwrap_or_else(|| panic!("part '{name}' disappeared"));
            if name == "docProps/core.xml" || name == "docProps/app.xml" {
                assert_ne!(before_bytes, after_bytes, "{name} must change");
            } else {
                assert_eq!(before_bytes, after_bytes, "{name} must stay byte-identical");
            }
        }

        // The rewritten package is still a valid DOCX: docx-rs parses it, so
        // the zip-level swap cannot leave a broken package behind.
        let bytes = std::fs::read(&docx_path).unwrap();
        docx_rs::read_docx(&bytes).expect("rewritten package must parse");
    }

    #[test]
    fn test_rewrite_document_properties_sets_timestamp_and_creator_fallback() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("create-properties.docx");
        write_base_docx(&docx_path, "Body text");

        let properties = DocProperties::default();
        rewrite_document_properties(
            &docx_path,
            &PropertyUpdates {
                properties: &properties,
                timestamp: Some("2026-09-11T05:24:00Z"),
                creator_fallback: "Alice",
            },
        )
        .expect("rewrite properties");

        let core = read_zip_entry(&docx_path, "docProps/core.xml");
        assert!(core.contains("<dc:creator>Alice</dc:creator>"), "{core}");
        assert!(core.contains("<dcterms:created"), "{core}");
        assert!(core.contains("2026-09-11T05:24:00Z"), "{core}");
        assert!(core.contains("<dcterms:modified"), "{core}");
        assert!(!core.contains("1970-01-01"), "{core}");
        assert!(!core.contains("unknown"), "{core}");
    }

    #[test]
    fn test_rewrite_document_properties_missing_core_part_fails_untouched() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("no-core.docx");
        // A package without docProps/core.xml (and without [Content_Types].xml
        // overrides) must be refused, never patched up (§5.10).
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file(
            "word/document.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"<w:document/>").unwrap();
        zip.finish().unwrap();
        let before = std::fs::read(&path).unwrap();

        let properties = DocProperties::default();
        let err = rewrite_document_properties(
            &path,
            &PropertyUpdates {
                properties: &properties,
                timestamp: Some("2026-09-11T05:24:00Z"),
                creator_fallback: "Alice",
            },
        )
        .expect_err("missing core part must fail");
        assert!(err.contains("docProps/core.xml"), "{err}");
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "file must stay untouched"
        );
    }

    // ---- fix2-office 批 3b: merge_documents (F-D11) ----

    /// Source with a paragraph plus a table (the DocumentChild-level transfer
    /// must carry both).
    fn write_source_with_table(path: &Path) {
        let table = docx_rs::Table::new(vec![docx_rs::TableRow::new(vec![
            docx_rs::TableCell::new().add_paragraph(
                docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("cell A")),
            ),
            docx_rs::TableCell::new().add_paragraph(
                docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("cell B")),
            ),
        ])]);
        let docx = docx_rs::Docx::new()
            .add_paragraph(
                docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("Source body")),
            )
            .add_table(table);
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .expect("pack source docx");
        std::fs::write(path, output).expect("write source docx");
    }

    /// Minimal one-paragraph list document (decimal numbering, `numId`).
    fn write_numbered_docx(path: &Path, num_id: usize, text: &str) {
        let abstract_num = docx_rs::AbstractNumbering::new(num_id).add_level(docx_rs::Level::new(
            0,
            docx_rs::Start::new(1),
            docx_rs::NumberFormat::new("decimal"),
            docx_rs::LevelText::new("%1."),
            docx_rs::LevelJc::new("left"),
        ));
        let numberings = docx_rs::Numberings::new()
            .add_abstract_numbering(abstract_num)
            .add_numbering(docx_rs::Numbering::new(num_id, num_id));
        let docx = docx_rs::Docx::new().numberings(numberings).add_paragraph(
            docx_rs::Paragraph::new()
                .numbering(
                    docx_rs::NumberingId::new(num_id),
                    docx_rs::IndentLevel::new(0),
                )
                .add_run(docx_rs::Run::new().add_text(text)),
        );
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .expect("pack numbered docx");
        std::fs::write(path, output).expect("write numbered docx");
    }

    /// `word/media/*` entries with their raw bytes (R-11 evidence).
    fn read_zip_media(path: &Path) -> Vec<(String, Vec<u8>)> {
        let data = std::fs::read(path).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
        let mut out = Vec::new();
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).unwrap();
            let name = entry.name().to_string();
            if name.starts_with("word/media/") && !name.ends_with('/') {
                let mut bytes = Vec::new();
                std::io::Read::read_to_end(&mut entry, &mut bytes).unwrap();
                out.push((name, bytes));
            }
        }
        out
    }

    /// Every `w:numId w:val="N"` value of a document part, in document order.
    fn numbering_ids(xml: &str) -> Vec<usize> {
        let mut ids = Vec::new();
        let mut rest = xml;
        while let Some(pos) = rest.find("<w:numId w:val=\"") {
            let after = &rest[pos + "<w:numId w:val=\"".len()..];
            let Some(end) = after.find('"') else { break };
            if let Ok(id) = after[..end].parse() {
                ids.push(id);
            }
            rest = &after[end..];
        }
        ids
    }

    #[test]
    fn test_merge_documents_appends_content_and_honors_page_breaks() {
        let dir = tempfile::TempDir::new().unwrap();
        let target = dir.path().join("target.docx");
        let source = dir.path().join("source.docx");
        write_base_docx(&target, "Target intro");
        write_source_with_table(&source);

        let mut op = params("merge_documents", &target);
        op.merge_paths = Some(vec![source.to_string_lossy().to_string()]);
        let result = edit_docx_complex(&target, &op, "merge_documents", dir.path());
        assert!(result.success, "{result:?}");
        assert_eq!(result.replacements, Some(2), "{result:?}");
        assert_eq!(result.mode.as_deref(), Some("merge_documents"));

        let document = read_zip_entry(&target, "word/document.xml");
        assert!(document.contains("Target intro"), "{document}");
        assert!(document.contains("Source body"), "{document}");
        assert!(document.contains("cell A"), "{document}");
        assert_eq!(document.matches("<w:tbl>").count(), 1, "{document}");
        // default page break between the two documents.
        assert_eq!(
            document.matches(r#"w:type="page""#).count(),
            1,
            "{document}"
        );

        // Second source with page_breaks=false: only the first break stays.
        let second = dir.path().join("second.docx");
        write_base_docx(&second, "Second source");
        let mut op = params("merge_documents", &target);
        op.merge_paths = Some(vec![second.to_string_lossy().to_string()]);
        op.page_breaks = Some(false);
        let result = edit_docx_complex(&target, &op, "merge_documents", dir.path());
        assert!(result.success, "{result:?}");
        let document = read_zip_entry(&target, "word/document.xml");
        assert!(document.contains("Second source"), "{document}");
        assert_eq!(
            document.matches(r#"w:type="page""#).count(),
            1,
            "{document}"
        );
    }

    #[test]
    fn test_merge_documents_rebases_source_numbering() {
        let dir = tempfile::TempDir::new().unwrap();
        let target = dir.path().join("target.docx");
        let source = dir.path().join("source.docx");
        // Both documents use numId 5 for their own list: the source definition
        // must be re-based, the target's must stay untouched.
        write_numbered_docx(&target, 5, "Target item");
        write_numbered_docx(&source, 5, "Source item");

        let mut op = params("merge_documents", &target);
        op.merge_paths = Some(vec![source.to_string_lossy().to_string()]);
        let result = edit_docx_complex(&target, &op, "merge_documents", dir.path());
        assert!(result.success, "{result:?}");
        let preview = result.preview.as_deref().unwrap_or_default().join(" ");
        assert!(preview.contains("Re-based 1 list numbering"), "{preview}");

        let document = read_zip_entry(&target, "word/document.xml");
        let ids = numbering_ids(&document);
        assert_eq!(ids.len(), 2, "{document}");
        assert_eq!(ids[0], 5, "target list keeps its id: {document}");
        assert_ne!(ids[1], 5, "source list must be re-based: {document}");
        assert!(ids[1] >= 100, "fresh id base: {document}");

        let numbering = read_zip_entry(&target, "word/numbering.xml");
        assert!(
            numbering.contains(&format!(r#"<w:num w:numId="{}""#, ids[1])),
            "{numbering}"
        );
    }

    #[test]
    fn test_merge_documents_reidentifies_images_and_keeps_bytes() {
        let dir = tempfile::TempDir::new().unwrap();
        let target = dir.path().join("target.docx");
        let source = dir.path().join("source.docx");
        write_base_docx(&target, "Target intro");

        let picture = docx_rs::Pic::new_with_dimensions(tiny_bmp_bytes(), 2, 2);
        let docx = docx_rs::Docx::new().add_paragraph(
            docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_image(picture)),
        );
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .expect("pack image docx");
        std::fs::write(&source, output).expect("write image docx");
        let original = docx_rs::read_docx(&std::fs::read(&source).unwrap())
            .expect("read image docx")
            .images;
        assert_eq!(original.len(), 1);
        let original_bytes = original[0].2 .0.clone();
        assert!(!original_bytes.is_empty(), "fixture must carry media bytes");

        let mut op = params("merge_documents", &target);
        op.merge_paths = Some(vec![source.to_string_lossy().to_string()]);
        let result = edit_docx_complex(&target, &op, "merge_documents", dir.path());
        assert!(result.success, "{result:?}");
        let preview = result.preview.as_deref().unwrap_or_default().join(" ");
        assert!(preview.contains("Re-numbered 1 image"), "{preview}");

        let document = read_zip_entry(&target, "word/document.xml");
        assert!(document.contains(MERGE_IMAGE_ID_PREFIX), "{document}");
        let rels = read_zip_entry(&target, "word/_rels/document.xml.rels");
        assert!(rels.contains(MERGE_IMAGE_ID_PREFIX), "{rels}");

        // R-11 evidence: the media part exists with the source bytes (the plain
        // docx-rs read→build path would zero it).
        let media = read_zip_media(&target);
        assert_eq!(media.len(), 1, "{media:?}");
        assert_eq!(media[0].1, original_bytes, "media bytes must survive");
    }

    #[test]
    fn test_merge_documents_missing_source_keeps_target_untouched() {
        let dir = tempfile::TempDir::new().unwrap();
        let target = dir.path().join("target.docx");
        write_base_docx(&target, "Target intro");
        let before = std::fs::read(&target).unwrap();

        let missing = dir.path().join("missing.docx");
        let mut op = params("merge_documents", &target);
        op.merge_paths = Some(vec![missing.to_string_lossy().to_string()]);
        let result = edit_docx_complex(&target, &op, "merge_documents", dir.path());
        assert!(!result.success, "{result:?}");
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("does not exist"),
            "{result:?}"
        );
        assert_eq!(std::fs::read(&target).unwrap(), before, "target untouched");
    }

    #[test]
    fn test_merge_documents_requires_source_list() {
        let dir = tempfile::TempDir::new().unwrap();
        let target = dir.path().join("target.docx");
        write_base_docx(&target, "Target intro");

        let op = params("merge_documents", &target);
        let result = edit_docx_complex(&target, &op, "merge_documents", dir.path());
        assert!(!result.success, "{result:?}");
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("'merge_paths'"),
            "{result:?}"
        );

        let mut op = params("merge_documents", &target);
        op.merge_paths = Some(Vec::new());
        let result = edit_docx_complex(&target, &op, "merge_documents", dir.path());
        assert!(!result.success, "{result:?}");
    }

    /// D06: a source document carrying a field is merged instead of rejected.
    #[test]
    fn d06_merge_documents_accepts_field_code_source() {
        let dir = tempfile::TempDir::new().unwrap();
        let target = dir.path().join("target.docx");
        let source = dir.path().join("source.docx");
        write_base_docx(&target, "Target intro");
        let docx = docx_rs::Docx::new()
            .add_paragraph(docx_rs::Paragraph::new().add_page_num(docx_rs::PageNum::new()));
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .expect("pack field-code docx");
        std::fs::write(&source, output).expect("write field-code docx");

        let mut op = params("merge_documents", &target);
        op.merge_paths = Some(vec![source.to_string_lossy().to_string()]);
        let result = edit_docx_complex(&target, &op, "merge_documents", dir.path());
        assert!(result.success, "{result:?}");
        let document = read_zip_entry(&target, "word/document.xml");
        assert!(document.contains("Target intro"), "{document}");
        assert!(document.contains("<w:instrText>PAGE</w:instrText>"), "{document}");
    }

    // ---- fix2-office imgfix: every DOCX write path must keep media bytes ----
    //
    // `read_docx` stores media bytes only in the reader-only `Docx.images`
    // list, so a read→build round trip used to write 0-byte `word/media/*`
    // parts for every picture the document already had. These cases pin the
    // bytes (not just the XML) for the affected operation families.

    /// Single-color 2x2 BMP (distinct bytes per color, valid for docx-rs).
    fn tiny_bmp_colored(rgb: [u8; 3]) -> Vec<u8> {
        let img =
            image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(2, 2, image::Rgb(rgb)));
        let mut cursor = std::io::Cursor::new(Vec::new());
        img.write_to(&mut cursor, image::ImageFormat::Bmp).unwrap();
        cursor.into_inner()
    }

    fn pack_fixture_docx(path: &Path, docx: docx_rs::Docx) {
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .expect("pack fixture docx");
        std::fs::write(path, output).expect("write fixture docx");
    }

    /// Fixture: a body paragraph plus one embedded image.
    fn write_docx_with_body_image(path: &Path, image: &[u8]) {
        pack_fixture_docx(
            path,
            docx_rs::Docx::new()
                .add_paragraph(
                    docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("Anchor text")),
                )
                .add_paragraph(docx_rs::Paragraph::new().add_run(
                    docx_rs::Run::new().add_image(docx_rs::Pic::new_with_dimensions(
                        image.to_vec(),
                        2,
                        2,
                    )),
                )),
        );
    }

    /// Fixture: a body paragraph plus two paragraphs with distinct images.
    fn write_docx_with_two_images(path: &Path, first: &[u8], second: &[u8]) {
        let image_paragraph = |bytes: &[u8]| {
            docx_rs::Paragraph::new().add_run(
                docx_rs::Run::new().add_image(docx_rs::Pic::new_with_dimensions(
                    bytes.to_vec(),
                    2,
                    2,
                )),
            )
        };
        pack_fixture_docx(
            path,
            docx_rs::Docx::new()
                .add_paragraph(
                    docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("Anchor text")),
                )
                .add_paragraph(image_paragraph(first))
                .add_paragraph(image_paragraph(second)),
        );
    }

    /// Fixture: a body paragraph plus one image in the default header and one
    /// in the default footer.
    fn write_docx_with_header_and_footer_images(path: &Path, header: &[u8], footer: &[u8]) {
        let image_run = |bytes: &[u8]| {
            docx_rs::Run::new().add_image(docx_rs::Pic::new_with_dimensions(bytes.to_vec(), 2, 2))
        };
        pack_fixture_docx(
            path,
            docx_rs::Docx::new()
                .add_paragraph(
                    docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("Anchor text")),
                )
                .header(
                    docx_rs::Header::new()
                        .add_paragraph(docx_rs::Paragraph::new().add_run(image_run(header))),
                )
                .footer(
                    docx_rs::Footer::new()
                        .add_paragraph(docx_rs::Paragraph::new().add_run(image_run(footer))),
                ),
        );
    }

    /// `word/media/*` byte contents, in package order.
    fn media_bytes(path: &Path) -> Vec<Vec<u8>> {
        read_zip_media(path)
            .into_iter()
            .map(|(_, bytes)| bytes)
            .collect()
    }

    #[test]
    fn test_replace_text_keeps_existing_image_bytes() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("replace-image.docx");
        let image = tiny_bmp_colored([255, 0, 0]);
        write_docx_with_body_image(&docx_path, &image);

        let (message, count) = edit_docx_string(&docx_path, "Anchor text", "Replaced text", 0)
            .expect("replace_text must succeed");
        assert_eq!(count, 1, "{message}");

        let media = media_bytes(&docx_path);
        assert_eq!(media.len(), 1, "one media part expected");
        assert_eq!(
            media[0], image,
            "replace_text must keep the existing image bytes"
        );
    }

    #[test]
    fn test_format_options_keeps_existing_image_bytes() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("format-image.docx");
        let image = tiny_bmp_colored([255, 0, 0]);
        write_docx_with_body_image(&docx_path, &image);

        let mut op = params("format", &docx_path);
        op.find_text = Some("Anchor".to_string());
        op.format_options = Some(format_options(r#"{"text":{"bold":true}}"#));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(result.success, "{result:?}");
        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert!(document.contains("<w:b />"), "{document}");

        let media = media_bytes(&docx_path);
        assert_eq!(media.len(), 1, "one media part expected");
        assert_eq!(
            media[0], image,
            "format with format_options must keep the existing image bytes"
        );
    }

    #[test]
    fn test_insert_image_keeps_existing_image_bytes() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("insert-image.docx");
        let existing = tiny_bmp_colored([255, 0, 0]);
        let added = tiny_bmp_colored([0, 255, 0]);
        write_docx_with_body_image(&docx_path, &existing);
        let added_path = dir.path().join("added.bmp");
        std::fs::write(&added_path, &added).expect("write added image");

        // Independent reference for the inserted image: the same insert into a
        // document without images. `Pic::new` re-encodes to PNG, so the raw
        // file bytes are not what the package should carry.
        let reference_path = dir.path().join("only-added.docx");
        write_base_docx(&reference_path, "Anchor text");
        let mut reference_op = params("insert_image", &reference_path);
        reference_op.image_path = Some(added_path.to_string_lossy().to_string());
        let reference = edit_docx_complex(
            &reference_path,
            &reference_op,
            "office_insert_image",
            dir.path(),
        );
        assert!(reference.success, "{reference:?}");
        let expected_added = media_bytes(&reference_path);
        assert_eq!(expected_added.len(), 1, "{expected_added:?}");

        let mut op = params("insert_image", &docx_path);
        op.image_path = Some(added_path.to_string_lossy().to_string());
        let result = edit_docx_complex(&docx_path, &op, "office_insert_image", dir.path());
        assert!(result.success, "{result:?}");

        let media = media_bytes(&docx_path);
        assert_eq!(media.len(), 2, "existing + inserted media parts expected");
        assert!(
            media.contains(&existing),
            "insert_image must keep the existing image bytes"
        );
        assert!(
            media.contains(&expected_added[0]),
            "insert_image must keep the inserted image bytes"
        );
    }

    #[test]
    fn test_merge_documents_keeps_header_and_footer_image_bytes() {
        let dir = tempfile::TempDir::new().unwrap();
        let target = dir.path().join("target-header-footer.docx");
        let source = dir.path().join("source.docx");
        let header = tiny_bmp_colored([255, 0, 0]);
        let footer = tiny_bmp_colored([0, 0, 255]);
        write_docx_with_header_and_footer_images(&target, &header, &footer);
        write_base_docx(&source, "Source text");

        let mut op = params("merge_documents", &target);
        op.merge_paths = Some(vec![source.to_string_lossy().to_string()]);
        let result = edit_docx_complex(&target, &op, "merge_documents", dir.path());
        assert!(result.success, "{result:?}");

        let media = media_bytes(&target);
        assert!(
            media.iter().all(|bytes| !bytes.is_empty()),
            "merge must not leave 0-byte header/footer media parts"
        );
        assert!(
            media.contains(&header),
            "merge must keep the header image bytes"
        );
        assert!(
            media.contains(&footer),
            "merge must keep the footer image bytes"
        );
    }

    #[test]
    fn test_edit_keeps_two_distinct_images_without_dedup() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("two-images.docx");
        let first = tiny_bmp_colored([255, 0, 0]);
        let second = tiny_bmp_colored([0, 255, 0]);
        write_docx_with_two_images(&docx_path, &first, &second);
        assert_ne!(first, second, "fixture images must differ");

        let mut op = params("format", &docx_path);
        op.find_text = Some("Anchor".to_string());
        op.format_options = Some(format_options(r#"{"text":{"italic":true}}"#));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(result.success, "{result:?}");

        let media = media_bytes(&docx_path);
        assert_eq!(
            media.len(),
            2,
            "two distinct images must stay two media parts (no empty-part dedup)"
        );
        assert!(media.contains(&first), "first image bytes lost");
        assert!(media.contains(&second), "second image bytes lost");
    }

    /// Bytes of the first picture of the body (test probe for the restore table).
    fn first_body_picture_bytes(docx: &docx_rs::Docx) -> Vec<u8> {
        for child in &docx.document.children {
            if let docx_rs::DocumentChild::Paragraph(paragraph) = child {
                if let Some(bytes) = first_paragraph_picture_bytes(paragraph) {
                    return bytes;
                }
            }
        }
        panic!("no body picture found");
    }

    /// Bytes of the first picture of the default header (test probe).
    fn first_header_picture_bytes(docx: &docx_rs::Docx) -> Vec<u8> {
        let Some((_, header)) = docx.document.section_property.header.as_ref() else {
            panic!("no default header part");
        };
        for child in &header.children {
            if let docx_rs::HeaderChild::Paragraph(paragraph) = child {
                if let Some(bytes) = first_paragraph_picture_bytes(paragraph) {
                    return bytes;
                }
            }
        }
        panic!("no header picture found");
    }

    fn first_paragraph_picture_bytes(paragraph: &docx_rs::Paragraph) -> Option<Vec<u8>> {
        for child in &paragraph.children {
            if let docx_rs::ParagraphChild::Run(run) = child {
                for run_child in &run.children {
                    if let docx_rs::RunChild::Drawing(drawing) = run_child {
                        if let Some(docx_rs::DrawingData::Pic(picture)) = &drawing.data {
                            return Some(picture.image.clone());
                        }
                    }
                }
            }
        }
        None
    }

    #[test]
    fn test_restore_picture_bytes_prefers_body_and_skips_ambiguous_part_ids() {
        // The relationship-id spaces of body and header/footer parts are
        // independent, so a shared id is ambiguous for the header/footer side.
        // Body entries come last in `Docx.images` (reader part order) and win
        // there; for the furniture the guard must leave the picture untouched
        // instead of leaking another part's bytes.
        let body_bytes = tiny_bmp_colored([255, 0, 0]);
        let header_bytes = tiny_bmp_colored([0, 0, 255]);
        let mut body_pic = docx_rs::Pic::new_with_dimensions(Vec::new(), 2, 2);
        body_pic.id = "rId1".to_string();
        let mut header_pic = docx_rs::Pic::new_with_dimensions(Vec::new(), 2, 2);
        header_pic.id = "rId1".to_string();
        let mut docx = docx_rs::Docx::new()
            .add_paragraph(
                docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_image(body_pic)),
            )
            .header(docx_rs::Header::new().add_paragraph(
                docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_image(header_pic)),
            ));
        docx.images = vec![
            (
                "rId1".to_string(),
                "word/media/header1.png".to_string(),
                docx_rs::Image(header_bytes),
                docx_rs::Png(Vec::new()),
            ),
            (
                "rId1".to_string(),
                "word/media/image1.png".to_string(),
                docx_rs::Image(body_bytes.clone()),
                docx_rs::Png(Vec::new()),
            ),
        ];

        restore_picture_bytes(&mut docx);

        assert_eq!(
            first_body_picture_bytes(&docx),
            body_bytes,
            "the body picture takes the body media entry (last entry wins)"
        );
        assert!(
            first_header_picture_bytes(&docx).is_empty(),
            "an ambiguous shared id must not leak body bytes into the header"
        );
    }

    // ---- r6-office-23 (F-O4a): table depth + cell formatting ----

    #[test]
    fn test_insert_table_applies_depth_options() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("depth.docx");
        write_base_docx(&docx_path, "Anchor");

        let mut op = params("insert_table", &docx_path);
        op.markdown = Some("| H1 | H2 |\n| --- | --- |\n| a | b |\n| c | d |".to_string());
        op.table_options = Some(
            serde_json::from_str(
                r#"{"header":true,"header_fill":"AABBCC","alternating_rows":true,"alternating_fill":"F2F2F2","layout":"autofit","width":6.0,"cell_margins":{"top":0.05,"bottom":0.1,"left":0.15,"right":0.2}}"#,
            )
            .expect("table options"),
        );
        let result = edit_docx_complex(&docx_path, &op, "office_insert_table", dir.path());
        assert!(result.success, "{result:?}");

        let document = read_zip_entry(&docx_path, "word/document.xml");
        // Autofit layout and the overall table width (6 in = 8640 dxa).
        assert!(document.contains(r#"w:type="autofit""#), "{document}");
        assert!(document.contains(r#"w:tblW w:w="8640""#), "{document}");
        // Four independent margins (0.05/0.1/0.15/0.2 in → 72/144/216/288 dxa).
        let margins = &document[document.find("<w:tblCellMar>").expect("margins")..];
        assert!(
            margins.contains(r#"<w:top w:w="72" w:type="dxa" />"#),
            "{margins}"
        );
        assert!(
            margins.contains(r#"<w:left w:w="216" w:type="dxa" />"#),
            "{margins}"
        );
        assert!(
            margins.contains(r#"<w:bottom w:w="144" w:type="dxa" />"#),
            "{margins}"
        );
        assert!(
            margins.contains(r#"<w:right w:w="288" w:type="dxa" />"#),
            "{margins}"
        );
        // Header row fill and the alternate (2nd) row band.
        assert_eq!(count_occurrences(&document, "AABBCC"), 2, "{document}");
        assert_eq!(count_occurrences(&document, "F2F2F2"), 2, "{document}");
    }

    #[test]
    fn test_format_table_cell_branch_and_guard_rails() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("cell.docx");
        write_base_docx(&docx_path, "Anchor");
        let mut op = params("insert_table", &docx_path);
        op.markdown = Some("| H1 | H2 |\n| --- | --- |\n| a | b |".to_string());
        let result = edit_docx_complex(&docx_path, &op, "office_insert_table", dir.path());
        assert!(result.success, "{result:?}");

        // row_index/col_index switch target=table to the cell branch.
        let mut op = params("format", &docx_path);
        op.table_index = Some(0);
        op.row_index = Some(1);
        op.col_index = Some(0);
        op.format_options = Some(format_options(
            r#"{"target":"table","table":{"cell_fill":"112233","vertical_align":"bottom"}}"#,
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(result.success, "{result:?}");
        assert!(
            result.preview.as_deref().unwrap_or_default()[0].contains("table 0, row 1, col 0"),
            "{result:?}"
        );
        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert_eq!(count_occurrences(&document, "112233"), 1, "{document}");
        assert!(
            document.contains(r#"w:vAlign w:val="bottom""#),
            "{document}"
        );

        // Table-level fields fail loudly in the cell branch.
        let mut op = params("format", &docx_path);
        op.table_index = Some(0);
        op.row_index = Some(1);
        op.format_options = Some(format_options(
            r#"{"target":"table","table":{"cell_fill":"112233","column_widths":[1.0,2.0]}}"#,
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(!result.success, "{result:?}");
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("cell formatting (row_index/col_index) supports cell_fill | border | vertical_align | width"),
            "{result:?}"
        );

        // cell_padding and cell_margins are mutually exclusive.
        let mut op = params("format", &docx_path);
        op.table_index = Some(0);
        op.format_options = Some(format_options(
            r#"{"target":"table","table":{"cell_padding":0.1,"cell_margins":{"top":0.1}}}"#,
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(!result.success, "{result:?}");
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("mutually exclusive"),
            "{result:?}"
        );

        // Out-of-range addressing names the actual row count.
        let mut op = params("format", &docx_path);
        op.table_index = Some(0);
        op.row_index = Some(9);
        op.format_options = Some(format_options(
            r#"{"target":"table","table":{"cell_fill":"112233"}}"#,
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(!result.success, "{result:?}");
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("row_index 9 out of range (0-1) in table 0"),
            "{result:?}"
        );
    }

    /// DOCX whose only table holds one cell with an external hyperlink.
    fn write_table_link_docx(path: &Path) {
        let link = docx_rs::Hyperlink::new(
            "https://example.com".to_string(),
            docx_rs::HyperlinkType::External,
        )
        .add_run(docx_rs::Run::new().add_text("link text"));
        let cell =
            docx_rs::TableCell::new().add_paragraph(docx_rs::Paragraph::new().add_hyperlink(link));
        let table = docx_rs::Table::new(vec![docx_rs::TableRow::new(vec![cell])]);
        let docx = docx_rs::Docx::new().add_table(table);
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .expect("pack table link docx");
        std::fs::write(path, output).expect("write table link docx");
    }

    #[test]
    fn test_format_text_scoped_to_cell_keeps_hyperlink_runs() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("cell-link.docx");
        write_table_link_docx(&docx_path);
        let before = read_zip_entry(&docx_path, "word/document.xml");
        assert!(before.contains("hyperlink"), "{before}");

        // row/col scope the run-level formatting to the addressed cell.
        let mut op = params("format", &docx_path);
        op.table_index = Some(0);
        op.row_index = Some(0);
        op.col_index = Some(0);
        op.format_options = Some(format_options(
            r#"{"target":"text","text":{"bold":true},"target_ref":{"table_index":0,"row_index":0,"col_index":0}}"#,
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(result.success, "{result:?}");
        assert_eq!(result.replacements, Some(1), "{result:?}");

        let document = read_zip_entry(&docx_path, "word/document.xml");
        // The hyperlink structure survives; only the run formatting changed.
        assert!(document.contains("hyperlink"), "{document}");
        assert!(document.contains("link text"), "{document}");
        assert!(document.contains("<w:b />"), "{document}");
        assert_eq!(
            count_occurrences(&document, "r:id="),
            count_occurrences(&before, "r:id=")
        );

        // Out-of-range cell addressing fails loudly (top-level fallback).
        let mut op = params("format", &docx_path);
        op.table_index = Some(0);
        op.row_index = Some(9);
        op.format_options = Some(format_options(r#"{"target":"text","text":{"bold":true}}"#));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(!result.success, "{result:?}");
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("row_index 9 out of range (0-0) in table 0"),
            "{result:?}"
        );
    }

    /// DOCX whose table carries merges: grid column 0 is vertically merged
    /// across the two rows, and the first row's second cell spans grid columns
    /// 1-2 (`w:gridSpan`). Grid layout: row 0 = [VAnchor, ASpan(1-2), D],
    /// row 1 = [VContinue, B, C, E] — four grid columns.
    fn write_merged_table_docx(path: &Path) {
        let text_cell = |text: &str| {
            docx_rs::TableCell::new().add_paragraph(
                docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text(text)),
            )
        };
        let row0 = docx_rs::TableRow::new(vec![
            text_cell("VAnchor").vertical_merge(docx_rs::VMergeType::Restart),
            text_cell("ASpan").grid_span(2),
            text_cell("D"),
        ]);
        let row1 = docx_rs::TableRow::new(vec![
            text_cell("VContinue").vertical_merge(docx_rs::VMergeType::Continue),
            text_cell("B"),
            text_cell("C"),
            text_cell("E"),
        ]);
        let table = docx_rs::Table::new(vec![row0, row1]);
        let docx = docx_rs::Docx::new().add_table(table);
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .expect("pack merged table docx");
        std::fs::write(path, output).expect("write merged table docx");
    }

    /// The `<w:tc>` cell block that carries the shading `fill`.
    fn shaded_cell(document: &str, fill: &str) -> String {
        let position = document.find(fill).expect("cell fill");
        let start = document[..position].rfind("<w:tc>").expect("cell start");
        let end = position + document[position..].find("</w:tc>").expect("cell end");
        document[start..end].to_string()
    }

    #[test]
    fn test_format_cell_addressing_resolves_merged_regions() {
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("merged.docx");
        write_merged_table_docx(&docx_path);

        // M-3: an address inside the vertical merge resolves to its anchor.
        let mut op = params("format", &docx_path);
        op.table_index = Some(0);
        op.row_index = Some(1);
        op.col_index = Some(0);
        op.format_options = Some(format_options(
            r#"{"target":"table","table":{"cell_fill":"112233"}}"#,
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(result.success, "{result:?}");
        let preview = result.preview.as_deref().unwrap_or_default().join(" ");
        assert!(
            preview.contains("falls inside the merged region anchored at row 0, col 0"),
            "{preview}"
        );
        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert_eq!(count_occurrences(&document, "112233"), 1, "{document}");
        let cell = shaded_cell(&document, "112233");
        assert!(
            cell.contains("VAnchor") && !cell.contains("VContinue"),
            "{cell}"
        );

        // M-3: an address inside a `w:gridSpan` resolves to the spanning cell.
        let mut op = params("format", &docx_path);
        op.table_index = Some(0);
        op.row_index = Some(0);
        op.col_index = Some(2);
        op.format_options = Some(format_options(
            r#"{"target":"table","table":{"cell_fill":"445566"}}"#,
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(result.success, "{result:?}");
        let preview = result.preview.as_deref().unwrap_or_default().join(" ");
        assert!(
            preview.contains("falls inside the merged region anchored at row 0, col 1"),
            "{preview}"
        );
        let cell = shaded_cell(&read_zip_entry(&docx_path, "word/document.xml"), "445566");
        assert!(cell.contains("ASpan"), "{cell}");

        // A plain grid column keeps addressing its own cell (no note).
        let mut op = params("format", &docx_path);
        op.table_index = Some(0);
        op.row_index = Some(1);
        op.col_index = Some(3);
        op.format_options = Some(format_options(
            r#"{"target":"table","table":{"cell_fill":"778899"}}"#,
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(result.success, "{result:?}");
        let preview = result.preview.as_deref().unwrap_or_default().join(" ");
        assert!(!preview.contains("merged region"), "{preview}");
        let cell = shaded_cell(&read_zip_entry(&docx_path, "word/document.xml"), "778899");
        assert!(cell.contains("E"), "{cell}");

        // Out of range: the grid column count of the addressed row is reported.
        let mut op = params("format", &docx_path);
        op.table_index = Some(0);
        op.row_index = Some(0);
        op.col_index = Some(4);
        op.format_options = Some(format_options(
            r#"{"target":"table","table":{"cell_fill":"000000"}}"#,
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(!result.success, "{result:?}");
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("col_index 4 out of range (0-3) in table 0 row 0"),
            "{result:?}"
        );
    }

    /// Fixture A of the review (P1-1): a vertical merge in grid column 2 whose
    /// chain crosses a row with a horizontal merge to its left, so the cell
    /// entry indices drift between rows.
    /// `row0 = [A0|restart, B0|restart, C0|restart]`,
    /// `row1 = [A1|continue, B1|continue, C1|restart]`,
    /// `row2 = [H2(gridSpan 2), C2|continue]` — the anchor of (2,2) is C1.
    fn write_crossing_merge_docx_a(path: &Path) {
        let text_cell = |text: &str| {
            docx_rs::TableCell::new().add_paragraph(
                docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text(text)),
            )
        };
        let row0 = docx_rs::TableRow::new(vec![
            text_cell("A0").vertical_merge(docx_rs::VMergeType::Restart),
            text_cell("B0").vertical_merge(docx_rs::VMergeType::Restart),
            text_cell("C0").vertical_merge(docx_rs::VMergeType::Restart),
        ]);
        let row1 = docx_rs::TableRow::new(vec![
            text_cell("A1").vertical_merge(docx_rs::VMergeType::Continue),
            text_cell("B1").vertical_merge(docx_rs::VMergeType::Continue),
            text_cell("C1").vertical_merge(docx_rs::VMergeType::Restart),
        ]);
        let row2 = docx_rs::TableRow::new(vec![
            text_cell("H2").grid_span(2),
            text_cell("C2").vertical_merge(docx_rs::VMergeType::Continue),
        ]);
        let table = docx_rs::Table::new(vec![row0, row1, row2]);
        let docx = docx_rs::Docx::new().add_table(table);
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .expect("pack crossing merge docx A");
        std::fs::write(path, output).expect("write crossing merge docx A");
    }

    /// Fixture B of the review (P1-1): a legal address whose upper row merges
    /// two grid columns (so the addressed row's entry index would run past
    /// that row's entries).
    /// `row0 = [A0, B0, C0|restart]`, `row1 = [H1(gridSpan 2), C1|continue]`,
    /// `row2 = [A2, B2, C2|continue]` — the anchor of (2,2) is C0.
    fn write_crossing_merge_docx_b(path: &Path) {
        let text_cell = |text: &str| {
            docx_rs::TableCell::new().add_paragraph(
                docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text(text)),
            )
        };
        let row0 = docx_rs::TableRow::new(vec![
            text_cell("A0"),
            text_cell("B0"),
            text_cell("C0").vertical_merge(docx_rs::VMergeType::Restart),
        ]);
        let row1 = docx_rs::TableRow::new(vec![
            text_cell("H1").grid_span(2),
            text_cell("C1").vertical_merge(docx_rs::VMergeType::Continue),
        ]);
        let row2 = docx_rs::TableRow::new(vec![
            text_cell("A2"),
            text_cell("B2"),
            text_cell("C2").vertical_merge(docx_rs::VMergeType::Continue),
        ]);
        let table = docx_rs::Table::new(vec![row0, row1, row2]);
        let docx = docx_rs::Docx::new().add_table(table);
        let mut output = Vec::new();
        docx.build()
            .pack(&mut std::io::Cursor::new(&mut output))
            .expect("pack crossing merge docx B");
        std::fs::write(path, output).expect("write crossing merge docx B");
    }

    #[test]
    fn test_format_cell_addressing_crosses_horizontal_merges() {
        // Fixture A: (2, 2) must resolve to C1 — the old entry-index climb
        // walked the B column instead and silently shaded C0.
        let dir = tempfile::TempDir::new().unwrap();
        let docx_path = dir.path().join("merged-cross-a.docx");
        write_crossing_merge_docx_a(&docx_path);
        let mut op = params("format", &docx_path);
        op.table_index = Some(0);
        op.row_index = Some(2);
        op.col_index = Some(2);
        op.format_options = Some(format_options(
            r#"{"target":"table","table":{"cell_fill":"112233"}}"#,
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(result.success, "{result:?}");
        let preview = result.preview.as_deref().unwrap_or_default().join(" ");
        assert!(
            preview.contains("falls inside the merged region anchored at row 1, col 2"),
            "{preview}"
        );
        let document = read_zip_entry(&docx_path, "word/document.xml");
        assert_eq!(count_occurrences(&document, "112233"), 1, "{document}");
        let cell = shaded_cell(&document, "112233");
        assert!(cell.contains("C1") && !cell.contains("C0"), "{cell}");

        // Fixture B: (2, 2) is legal and resolves to C0 (the old climb ran off
        // the shortened row 1 and reported "the cell index does not point to a
        // table cell").
        let docx_path = dir.path().join("merged-cross-b.docx");
        write_crossing_merge_docx_b(&docx_path);
        let mut op = params("format", &docx_path);
        op.table_index = Some(0);
        op.row_index = Some(2);
        op.col_index = Some(2);
        op.format_options = Some(format_options(
            r#"{"target":"table","table":{"cell_fill":"445566"}}"#,
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(result.success, "{result:?}");
        let preview = result.preview.as_deref().unwrap_or_default().join(" ");
        assert!(
            preview.contains("falls inside the merged region anchored at row 0, col 2"),
            "{preview}"
        );
        let document = read_zip_entry(&docx_path, "word/document.xml");
        let cell = shaded_cell(&document, "445566");
        assert!(cell.contains("C0"), "{cell}");

        // The same fixture's (1, 1) address lands inside the spanning H1 cell
        // (grid column 1, the cell starts at column 0).
        let mut op = params("format", &docx_path);
        op.table_index = Some(0);
        op.row_index = Some(1);
        op.col_index = Some(1);
        op.format_options = Some(format_options(
            r#"{"target":"table","table":{"cell_fill":"778899"}}"#,
        ));
        let result = edit_docx_complex(&docx_path, &op, "office_format", dir.path());
        assert!(result.success, "{result:?}");
        let preview = result.preview.as_deref().unwrap_or_default().join(" ");
        assert!(
            preview.contains("falls inside the merged region anchored at row 1, col 0"),
            "{preview}"
        );
        let cell = shaded_cell(&read_zip_entry(&docx_path, "word/document.xml"), "778899");
        assert!(cell.contains("H1"), "{cell}");
    }
}

// ============================================================================
// fullfix RUN-2A regression tests (D01/D02/D03/D07/D10/D11/D13)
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

    fn base_docx(path: &Path, paragraphs: &[&str]) {
        let mut docx = docx_rs::Docx::new();
        for text in paragraphs {
            docx = docx.add_paragraph(
                docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text(*text)),
            );
        }
        let bytes = docx_content::pack_docx_bytes(docx).expect("pack");
        std::fs::write(path, bytes).expect("write");
    }

    fn entry(path: &Path, name: &str) -> Option<String> {
        let data = std::fs::read(path).expect("read package");
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(data)).expect("zip");
        let mut file = archive.by_name(name).ok()?;
        let mut text = String::new();
        std::io::Read::read_to_string(&mut file, &mut text).expect("read entry");
        Some(text)
    }

    fn body(path: &Path) -> String {
        entry(path, "word/document.xml").expect("document.xml")
    }

    #[test]
    fn d01_insert_location_replace_replaces_the_anchor() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("d01.docx");
        base_docx(&path, &["Alpha", "Anchor", "Omega"]);

        let mut op = params("insert", &path);
        op.find_text = Some("Anchor".to_string());
        op.location = Some("replace".to_string());
        op.markdown = Some("Replacement".to_string());
        let result = edit_docx_complex(&path, &op, "office_insert", dir.path());
        assert!(result.success, "{result:?}");

        let xml = body(&path);
        assert!(xml.contains("Replacement"), "{xml}");
        assert!(!xml.contains(">Anchor<"), "{xml}");
        let replacement = xml.find("Replacement").expect("payload");
        let omega = xml.find("Omega").expect("tail");
        assert!(replacement < omega, "payload must stay at the anchor: {xml}");
    }

    #[test]
    fn d01_insert_replace_without_anchor_fails_loudly() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("d01b.docx");
        base_docx(&path, &["Alpha"]);
        let before = std::fs::read(&path).unwrap();

        let mut op = params("insert", &path);
        op.find_text = Some("Missing".to_string());
        op.location = Some("replace".to_string());
        op.markdown = Some("Payload".to_string());
        let result = edit_docx_complex(&path, &op, "office_insert", dir.path());
        assert!(!result.success, "{result:?}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "no write on failure");
    }

    #[test]
    fn d02_replace_with_markdown_writes_the_payload() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("d02.docx");
        base_docx(&path, &["Alpha", "Anchor", "Omega"]);

        let mut op = params("replace", &path);
        op.find_text = Some("Anchor".to_string());
        op.markdown = Some("Replaced bold payload".to_string());
        let result = edit_docx_complex(&path, &op, "office_replace", dir.path());
        assert!(result.success, "{result:?}");

        let xml = body(&path);
        assert!(xml.contains("Replaced"), "{xml}");
        assert!(xml.contains("payload"), "{xml}");
        assert!(!xml.contains(">Anchor<"), "{xml}");
    }

    #[test]
    fn d03_delete_paragraph_and_heading_remove_the_element() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("d03.docx");
        let mut docx = docx_rs::Docx::new();
        docx = docx.add_paragraph(
            docx_rs::Paragraph::new()
                .style("Heading1")
                .add_run(docx_rs::Run::new().add_text("Heading Anchor")),
        );
        docx = docx.add_paragraph(
            docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("Body Anchor")),
        );
        std::fs::write(&path, docx_content::pack_docx_bytes(docx).unwrap()).unwrap();

        let mut op = params("delete", &path);
        op.find_text = Some("Heading Anchor".to_string());
        op.element_type = Some("heading".to_string());
        let result = edit_docx_complex(&path, &op, "office_delete", dir.path());
        assert!(result.success, "{result:?}");
        let xml = body(&path);
        assert!(!xml.contains("Heading Anchor"), "{xml}");
        assert!(xml.contains("Body Anchor"), "{xml}");

        let mut op = params("delete", &path);
        op.find_text = Some("Body Anchor".to_string());
        op.element_type = Some("any".to_string());
        let result = edit_docx_complex(&path, &op, "office_delete", dir.path());
        assert!(result.success, "{result:?}");
        assert!(!body(&path).contains("Body Anchor"));
    }

    #[test]
    fn d03_delete_heading_type_rejects_a_plain_paragraph() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("d03b.docx");
        base_docx(&path, &["Plain paragraph"]);
        let before = std::fs::read(&path).unwrap();

        let mut op = params("delete", &path);
        op.find_text = Some("Plain paragraph".to_string());
        op.element_type = Some("heading".to_string());
        let result = edit_docx_complex(&path, &op, "office_delete", dir.path());
        assert!(!result.success, "{result:?}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn d10_replace_text_occurrence_first_and_all() {
        let dir = tempfile::TempDir::new().unwrap();
        let first = dir.path().join("d10-first.docx");
        let all = dir.path().join("d10-all.docx");
        base_docx(&first, &["Bullet one Bullet two"]);
        base_docx(&all, &["Bullet one Bullet two"]);

        let (message, count) =
            edit_docx_string(&first, "Bullet", "ITEM", 1).expect("occurrence=1");
        assert_eq!(count, 1, "{message}");
        let xml = body(&first);
        assert_eq!(xml.matches("ITEM").count(), 1, "{xml}");
        assert_eq!(xml.matches("Bullet").count(), 1, "{xml}");

        let (message, count) =
            edit_docx_string(&all, "Bullet", "ITEM", 0).expect("occurrence=0");
        assert_eq!(count, 2, "{message}");
        let xml = body(&all);
        assert_eq!(xml.matches("ITEM").count(), 2, "{xml}");
        assert_eq!(xml.matches("Bullet").count(), 0, "{xml}");
    }

    fn pg_sz_tag(bytes: Vec<u8>) -> String {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut xml = String::new();
        std::io::Read::read_to_string(
            &mut archive.by_name("word/document.xml").unwrap(),
            &mut xml,
        )
        .unwrap();
        let tag = xml.split("<w:pgSz").nth(1).expect("pgSz");
        tag.split('>').next().unwrap().to_string()
    }

    fn tag_number(tag: &str, attr: &str) -> u32 {
        let key = format!("{attr}=\"");
        tag.split(&key)
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("attribute")
            .parse()
            .expect("number")
    }

    #[test]
    fn d11_landscape_swaps_the_page_axes() {
        let spec: crate::mcp::tools::office::DocumentFormatSpec =
            serde_json::from_str(r#"{"page_size":"letter","orientation":"landscape"}"#).unwrap();
        let mut docx = docx_rs::Docx::new();
        docx_content::apply_document_format(&mut docx, &spec, Some((12240, 15840)))
            .expect("format applies");
        let tag = pg_sz_tag(docx_content::pack_docx_bytes(docx).expect("pack"));
        assert!(tag.contains("w:orient=\"landscape\""), "{tag}");
        assert_eq!(
            (tag_number(&tag, "w:w"), tag_number(&tag, "w:h")),
            (15840, 12240),
            "{tag}"
        );

        // Idempotent: asking for landscape on an already landscape page keeps it.
        let mut docx = docx_rs::Docx::new();
        docx_content::apply_document_format(&mut docx, &spec, Some((15840, 12240)))
            .expect("second format");
        let tag = pg_sz_tag(docx_content::pack_docx_bytes(docx).expect("pack"));
        assert_eq!(
            (tag_number(&tag, "w:w"), tag_number(&tag, "w:h")),
            (15840, 12240),
            "{tag}"
        );
    }

    #[test]
    fn d07_and_d13_generated_package_has_no_orphan_parts() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("d07.docx");
        base_docx(&path, &["Body"]);
        assert!(entry(&path, "word/comments.xml").is_none());
        assert!(entry(&path, "word/commentsExtended.xml").is_none());
        assert!(entry(&path, "word/media/").is_none());
        let content_types = entry(&path, "[Content_Types].xml").expect("content types");
        assert!(
            !content_types.contains("wordprocessingml.comments"),
            "{content_types}"
        );
        let rels = entry(&path, "word/_rels/document.xml.rels").expect("rels");
        assert!(!rels.contains("comments.xml"), "{rels}");
        // N01: the relationship that pointed at the dropped part is gone too.
        assert!(!rels.contains("commentsExtended.xml"), "{rels}");
    }

    /// N01: no write path may leave a relationship behind that addresses a part
    /// the package-hygiene pass removed (the writer's `rId5 →
    /// commentsExtended.xml` reached every produced file, including files the
    /// edit face rewrote, and made them unopenable for strict OPC readers).
    #[test]
    fn n01_written_packages_have_no_dangling_internal_relationships() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("n01.docx");
        base_docx(&path, &["Anchor", "Tail"]);
        let package = std::fs::read(&path).expect("read");
        assert_eq!(
            docx_content::dangling_relationships(&package),
            Vec::<String>::new()
        );

        // The edit face reaches the same write exit: `insert` repacks the whole
        // document through `pack_docx_bytes`.
        let mut op = params("insert", &path);
        op.find_text = Some("Anchor".to_string());
        op.markdown = Some("Payload".to_string());
        let result = edit_docx_complex(&path, &op, "office_insert", dir.path());
        assert!(result.success, "{result:?}");
        let package = std::fs::read(&path).expect("read");
        assert_eq!(
            docx_content::dangling_relationships(&package),
            Vec::<String>::new()
        );
        let rels = entry(&path, "word/_rels/document.xml.rels").expect("rels");
        assert!(!rels.contains("commentsExtended.xml"), "{rels}");
    }

    #[test]
    fn d03_delete_image_removes_the_drawing_paragraph() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("d03c.docx");
        let png = dir.path().join("px.png");
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            2,
            2,
            image::Rgb([10, 20, 30]),
        ));
        image
            .save_with_format(&png, image::ImageFormat::Png)
            .expect("png");
        let pic = docx_content::load_image_pic(&png.to_string_lossy(), None, None, dir.path())
            .expect("pic");
        let mut docx = docx_rs::Docx::new();
        docx = docx.add_paragraph(
            docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("caption text")),
        );
        docx = docx.add_paragraph(
            docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_image(pic)),
        );
        docx = docx.add_paragraph(
            docx_rs::Paragraph::new().add_run(docx_rs::Run::new().add_text("tail")),
        );
        std::fs::write(&path, docx_content::pack_docx_bytes(docx).unwrap()).unwrap();

        let mut op = params("delete", &path);
        op.find_text = Some("caption text".to_string());
        op.element_type = Some("image".to_string());
        let result = edit_docx_complex(&path, &op, "office_delete", dir.path());
        assert!(result.success, "{result:?}");
        let xml = body(&path);
        assert!(!xml.contains("<w:drawing"), "{xml}");
        assert!(xml.contains("caption text"), "{xml}");
        assert!(xml.contains("tail"), "{xml}");
    }

    #[test]
    fn d05_create_markdown_embeds_images_and_reports_failures() {
        let dir = tempfile::TempDir::new().unwrap();
        let png = dir.path().join("icon.png");
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            4,
            4,
            image::Rgb([200, 10, 10]),
        ));
        image
            .save_with_format(&png, image::ImageFormat::Png)
            .expect("png");
        let markdown = format!(
            "before\n\n![alt]({})\n\n![ghost](missing.png)\n",
            png.to_string_lossy()
        );
        let (children, warnings) = {
            let mut docx = docx_rs::Docx::new();
            let mut numbering = docx_content::markdown_list_numbering(&mut docx);
            docx_content::markdown_to_children_with_images(&markdown, dir.path(), &mut numbering)
                .expect("markdown with images")
        };
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("missing.png"), "{warnings:?}");
        let has_picture = children.iter().any(|child| match child {
            docx_rs::DocumentChild::Paragraph(para) => para.children.iter().any(|inner| {
                matches!(inner, docx_rs::ParagraphChild::Run(run)
                    if run.children.iter().any(|c| matches!(c, docx_rs::RunChild::Drawing(_))))
            }),
            _ => false,
        });
        assert!(has_picture, "the existing image must be embedded");
        let text: String = children
            .iter()
            .filter_map(|child| match child {
                docx_rs::DocumentChild::Paragraph(para) => {
                    Some(collect_paragraph_text(para))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!text.contains("[Image:"), "{text}");
    }
}
