//! PDF 字体：系统 CJK 字体探测、TrueType 子集嵌入与 WinAnsi 文本编码。
//!
//! 第六轮 r6-pdf-cd 新增（方案 `round6-pdf-features-plan.md` v2.2 §2.8/§3.2/§4.3）。
//! `pdf_insert_text` 的非拉丁文本走这里的子集嵌入（Type0 / CIDFontType2 /
//! FontFile2 / ToUnicode / W 对象图）；创建引擎（pdfrs）只复用
//! [`detect_system_font`] —— 它自己读取 `PDFRS_UNICODE_FONT_PATH`（§5.4），
//! 本模块不替它写那个变量。
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// pdfrs 读取的字体环境变量（§5.4）。设置点在 `main` 体开头，进程内永不修改。
pub(crate) const PDFRS_FONT_ENV: &str = "PDFRS_UNICODE_FONT_PATH";

/// 一次嵌入的字体句柄（方案 §3.1）。
pub(crate) struct PdfFontEmbed {
    /// 首选资源名（如 `b"Fpdf1"`）；[`add_font_to_page`] 遇冲突时递增。
    pub resource_name: Vec<u8>,
    /// 字符 -> CID（= 子集内新 GID）。
    pub code_map: BTreeMap<char, u16>,
    /// CID -> 宽度（1000 单位制）。
    pub widths: BTreeMap<u16, u16>,
    /// FontDescriptor /BaseFont。
    pub postscript_name: String,
    /// `embed_subset` 建立的 Type0 对象 ID。
    ///
    /// 方案 §3.1 字段表的补充：`add_font_to_page` 只收到文档、页对象与句柄，
    /// 没有这个 ID 就无法把字体挂到页面 `/Resources` 上。
    pub font_object_id: lopdf::ObjectId,
}

/// 系统 CJK 字体候选（探测顺序：msyh → simsun → simhei → Noto/WQY/PingFang）。
const CJK_FONT_CANDIDATES: &[&str] = &[
    // Windows（简体优先）
    "msyh.ttc",
    "msyh.ttf",
    "simsun.ttc",
    "simsun.ttf",
    "simhei.ttf",
    "msjh.ttc",
    // Microsoft YaHei 的次选字面（部分系统只有单字面文件）
    "msyhl.ttc",
    "Deng.ttf",
    // Noto / 文泉驿 / Source Han（Linux 常见）
    "NotoSansCJK-Regular.ttc",
    "NotoSansCJKsc-Regular.otf",
    "NotoSansSC-Regular.ttf",
    "NotoSansSC-Regular.otf",
    "NotoSerifCJK-Regular.ttc",
    "NotoSerifSC-Regular.ttf",
    "wqy-microhei.ttc",
    "wqy-zenhei.ttc",
    "SourceHanSansSC-Regular.otf",
    "SourceHanSansSC-Regular.ttf",
    "SourceHanSansCN-Regular.otf",
    // macOS / 通用
    "PingFang.ttc",
    "Hiragino Sans GB.ttc",
    "Songti.ttc",
    "STHeiti Light.ttc",
    "Arial Unicode.ttf",
];

/// 用于判定"该字体确实能画中文"的探针字符。
const CJK_PROBE_CHARS: [char; 3] = ['中', '文', '汉'];

/// 探测系统中可用的 CJK 字体，返回 `(路径, TTC index)`。
///
/// index 恒为 0：`ttf-parser`、`subsetter` 与 pdfrs 都只解析 index 0
/// （MS YaHei / SimSun 的 index 0 即简体正体字面）。
pub(crate) fn detect_system_font() -> Result<(PathBuf, u32), String> {
    for root in font_roots() {
        for candidate in CJK_FONT_CANDIDATES {
            let path = root.join(candidate);
            if is_usable_cjk_font(&path) {
                return Ok((path, 0));
            }
        }
    }
    // 各发行版把 Noto/WQY 放在多层子目录里：按前缀做一次有界递归兜底。
    for root in font_roots() {
        if let Some(path) =
            find_font_by_prefix(&root, &["NotoSansSC", "NotoSerifSC", "NotoSansCJK"])
        {
            return Ok((path, 0));
        }
    }
    Err("No CJK font was found on this system.".to_string())
}

/// 字体文件尺寸门（P2-2，修正轮）：读前按 metadata 判定，超限响亮失败。
///
/// 取值 64 MiB：容纳 Windows 常见 CJK 字体（msyh.ttc ≈19.7 MB / simsun.ttc ≈18.3 MB /
/// simhei.ttf ≈9.7 MB / Deng.ttf ≈16.3 MB）与 Linux 常见
/// NotoSansSC/NotoSerifSC TTF（≈16–25 MB），同时为"伪装成字体的几百 MB 文件"
/// 提供硬边界。注意：`NotoSansCJK-Regular.ttc`（≈130 MB 全语言集合）会被本门拒绝，
/// 该平台需回落到更小的字体或显式指定其它字体文件。
pub(crate) const MAX_FONT_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// 读取字体文件（尺寸门先行，禁止先整读再判定）。
pub(crate) fn read_font_file(path: &Path) -> Result<Vec<u8>, String> {
    let metadata = std::fs::metadata(path)
        .map_err(|e| format!("Font file '{}' could not be read: {}", path.display(), e))?;
    if metadata.len() > MAX_FONT_FILE_BYTES {
        return Err(font_too_large_error(
            &path.display().to_string(),
            metadata.len(),
        ));
    }
    std::fs::read(path)
        .map_err(|e| format!("Font file '{}' could not be read: {}", path.display(), e))
}

/// 超限文案（尺寸以 `format_file_size` 呈现）。
pub(crate) fn font_too_large_error(display: &str, size: u64) -> String {
    format!(
        "Font file '{}' is {}, exceeding the maximum font size ({}).",
        display,
        crate::utils::file_utils::format_file_size(size),
        crate::utils::file_utils::format_file_size(MAX_FONT_FILE_BYTES)
    )
}

/// CFF/OTF 拒绝（P2-4，修正轮）：本模块只以 `CIDFontType2 + FontFile2` 承载
/// **glyf**（TrueType）轮廓；CFF/OTF（sfnt flavor `OTTO`）需 FontFile3/CIDFontType0，
/// 以错误明确拒绝而不是产出阅读器可能不显示的字体。
pub(crate) fn require_glyf_outlines(bytes: &[u8], index: u32, display: &str) -> Result<(), String> {
    let face = ttf_parser::Face::parse(bytes, index).map_err(|e| {
        format!(
            "Font file '{}' is not a valid TrueType/OpenType font: {}",
            display, e
        )
    })?;
    if face.tables().glyf.is_none() {
        return Err(format!(
            "Font file '{}' uses CFF/OpenType outlines, which are not supported; use a TrueType \
             (glyf) font.",
            display
        ));
    }
    Ok(())
}

/// 已解析字体的 glyf 门（R2 纵深防御）：`embed_subset` 自行判定，不再依赖
/// 调用方先跑 [`require_glyf_outlines`]。
fn require_glyf_face(face: &ttf_parser::Face<'_>) -> Result<(), String> {
    if face.tables().glyf.is_none() {
        return Err(
            "Font uses CFF/OpenType outlines, which are not supported; use a TrueType (glyf) \
             font."
                .to_string(),
        );
    }
    Ok(())
}

/// 解析 `font_file` 参数或系统探测结果（方案 §2.8）。
///
/// `Some(path)`：读取并校验该文件是 TrueType(glyf)/OpenType 字体；`None`：系统探测。
/// 两条路径都过尺寸门（P2-2）与 CFF 拒绝（P2-4）。
pub(crate) fn load_font(font_file: Option<&Path>) -> Result<(Vec<u8>, u32), String> {
    match font_file {
        Some(path) => {
            let display = path.display().to_string();
            let bytes = read_font_file(path)?;
            require_glyf_outlines(&bytes, 0, &display)?;
            Ok((bytes, 0))
        }
        None => {
            let (path, index) = detect_system_font()?;
            let display = path.display().to_string();
            let bytes = read_font_file(&path)?;
            require_glyf_outlines(&bytes, index, &display)?;
            Ok((bytes, index))
        }
    }
}

/// 创建引擎实际会用的字体 = `PDFRS_UNICODE_FONT_PATH`（pdfrs 无公开字体 API，
/// 环境变量是**唯一**通道，§5.4）。未设置/空白 → `None`；已设置但文件不可用
/// （不存在）→ `None`（调用方按 §2.7 报文，见 [`env_font_raw`]）。
pub(crate) fn creation_font() -> Option<PathBuf> {
    env_font_path()
}

/// 环境变量的原始值（未设置/空白 → `None`）——用于区分"没设"与"设了但不可用"。
pub(crate) fn env_font_raw() -> Option<String> {
    let value = std::env::var(PDFRS_FONT_ENV).ok()?;
    let value = value.trim().to_string();
    (!value.is_empty()).then_some(value)
}

/// `PDFRS_UNICODE_FONT_PATH` 的当前值（未设置/空白 → `None`）。
pub(crate) fn env_font_path() -> Option<PathBuf> {
    let value = std::env::var(PDFRS_FONT_ENV).ok()?;
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let path = PathBuf::from(value);
    path.is_file().then_some(path)
}

/// `true` 当文本含任何非 ASCII 字符 —— pdfrs 创建路径据此判定是否需要
/// Unicode 字体（与 `pdfrs::pdf_generator::layout::document_requires_unicode`
/// 同口径：只有纯 ASCII 文档才不需要字体）。
pub(crate) fn needs_unicode_font(text: &str) -> bool {
    !text.is_ascii()
}

/// `true` 当文本含 WinAnsi 无法表示的字符 —— 此时必须走嵌入字体（方案 §2.6-④）。
pub(crate) fn has_non_latin(text: &str) -> bool {
    text.chars()
        .any(|c| c != '\n' && c != '\r' && winansi_byte(c).is_none())
}

/// WinAnsi（cp1252）编码：整串可编码时返回字节，任一字符不可编码 → `None`。
pub(crate) fn winansi_bytes(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    for c in text.chars() {
        out.push(winansi_byte(c)?);
    }
    Some(out)
}

/// 单个字符的 WinAnsi 字节（cp1252；PDF 的 WinAnsiEncoding 与之一致）。
fn winansi_byte(c: char) -> Option<u8> {
    // 0x20..=0x7E 与 cp1252 的拉丁补充区一一对应。
    if c.is_ascii() {
        return Some(c as u8);
    }
    if ('\u{00A0}'..='\u{00FF}').contains(&c) {
        return Some(c as u32 as u8);
    }
    // cp1252 的 0x80..0x9F 段落（27 个可见字符）。
    const SPECIAL: [(char, u8); 27] = [
        ('\u{20AC}', 0x80),
        ('\u{201A}', 0x82),
        ('\u{0192}', 0x83),
        ('\u{201E}', 0x84),
        ('\u{2026}', 0x85),
        ('\u{2020}', 0x86),
        ('\u{2021}', 0x87),
        ('\u{02C6}', 0x88),
        ('\u{2030}', 0x89),
        ('\u{0160}', 0x8A),
        ('\u{2039}', 0x8B),
        ('\u{0152}', 0x8C),
        ('\u{017D}', 0x8E),
        ('\u{2018}', 0x91),
        ('\u{2019}', 0x92),
        ('\u{201C}', 0x93),
        ('\u{201D}', 0x94),
        ('\u{2022}', 0x95),
        ('\u{2013}', 0x96),
        ('\u{2014}', 0x97),
        ('\u{02DC}', 0x98),
        ('\u{2122}', 0x99),
        ('\u{0161}', 0x9A),
        ('\u{203A}', 0x9B),
        ('\u{0153}', 0x9C),
        ('\u{017E}', 0x9E),
        ('\u{0178}', 0x9F),
    ];
    SPECIAL
        .iter()
        .find(|(special, _)| *special == c)
        .map(|(_, byte)| *byte)
}

/// 去重后的字符序列（出现顺序；跳过换行）——用于 §2.7 的缺字文案。
pub(crate) fn unique_chars(text: &str) -> Vec<char> {
    let mut out = Vec::new();
    for c in text.chars() {
        if c == '\n' || c == '\r' || out.contains(&c) {
            continue;
        }
        out.push(c);
    }
    out
}

/// 字体缺少字形的字符清单（去重，保持出现顺序）。
pub(crate) fn font_missing_chars(font_bytes: &[u8], index: u32, text: &str) -> Vec<char> {
    let Ok(face) = ttf_parser::Face::parse(font_bytes, index) else {
        return unique_chars(text);
    };
    let mut missing = Vec::new();
    for c in unique_chars(text) {
        match face.glyph_index(c) {
            Some(glyph) if glyph.0 != 0 => {}
            _ => missing.push(c),
        }
    }
    missing
}

/// 缺字错误文案（方案 §2.7；最多列出 8 个字符 + 计数）。
pub(crate) fn missing_chars_error(missing: &[char]) -> String {
    format!(
        "No usable font for character(s) {}; install a CJK font or pass font_file.",
        format_char_list(missing)
    )
}

/// 创建路径的缺字文案（§2.7 创建条款的同族表述）。
pub(crate) fn creation_missing_chars_error(missing: &[char]) -> String {
    format!(
        "No usable font for character(s) {}; install a CJK font (e.g. Microsoft YaHei / SimSun) \
         or set {}.",
        format_char_list(missing),
        PDFRS_FONT_ENV
    )
}

/// 字符清单渲染：`'中', '文'`, 超过 8 个时截断并附计数（方案 §2.6/§3.2）。
pub(crate) fn format_char_list(chars: &[char]) -> String {
    const MAX: usize = 8;
    let shown: Vec<String> = chars
        .iter()
        .take(MAX)
        .map(|c| {
            if c.is_control() {
                format!("'{}'", c.escape_default())
            } else {
                format!("'{}'", c)
            }
        })
        .collect();
    if chars.len() > MAX {
        format!("{} (+{} more)", shown.join(", "), chars.len() - MAX)
    } else {
        shown.join(", ")
    }
}

/// 把 `text` 用子集字体嵌入 `doc`，返回句柄（方案 §2.8）。
///
/// 缺字（字体无该字符）→ `Err`，不写 `.notdef`（方案 §3.2）。
pub(crate) fn embed_subset(
    doc: &mut lopdf::Document,
    font_bytes: &[u8],
    index: u32,
    text: &str,
) -> Result<PdfFontEmbed, String> {
    let face = ttf_parser::Face::parse(font_bytes, index)
        .map_err(|e| format!("Font is not a valid TrueType/OpenType font: {}", e))?;
    // R2（纵深防御）：本函数自带 glyf 门，不依赖调用方先跑 `require_glyf_outlines`。
    require_glyf_face(&face)?;

    // 1) 字符 -> 原字体 GID；缺字立即报错。
    let mut original_gids: BTreeMap<char, u16> = BTreeMap::new();
    let mut missing: Vec<char> = Vec::new();
    for c in text.chars() {
        if c == '\n' || c == '\r' || original_gids.contains_key(&c) || missing.contains(&c) {
            continue;
        }
        match face.glyph_index(c) {
            Some(glyph) if glyph.0 != 0 => {
                original_gids.insert(c, glyph.0);
            }
            _ => missing.push(c),
        }
    }
    if !missing.is_empty() {
        return Err(missing_chars_error(&missing));
    }

    // 2) 子集化：新生 GID 即 CID（`CIDToGIDMap /Identity`，方案 §3.2）。
    let mut remapper = subsetter::GlyphRemapper::new();
    // .notdef 必须保留（subsetter 与 pdfrs 的既定惯例）。
    remapper.remap(0);
    let mut code_map: BTreeMap<char, u16> = BTreeMap::new();
    for (c, old_gid) in &original_gids {
        code_map.insert(*c, remapper.remap(*old_gid));
    }
    let subset = subsetter::subset(font_bytes, index, &remapper)
        .map_err(|e| format!("Failed to subset the font: {}", e))?;

    // 3) 宽度（1000 单位制，取自原字体 GID 的 advance）。
    let units_per_em = face.units_per_em().max(1) as u32;
    let mut widths: BTreeMap<u16, u16> = BTreeMap::new();
    for (c, old_gid) in &original_gids {
        let advance = face
            .glyph_hor_advance(ttf_parser::GlyphId(*old_gid))
            .unwrap_or((units_per_em / 2) as u16) as u32;
        let width = ((advance * 1000 + units_per_em / 2) / units_per_em) as u16;
        widths.insert(code_map[c], width);
    }

    let postscript_name = postscript_name(&face).unwrap_or_else(|| "PdfSubset".to_string());
    // The handle is filled progressively: `font_object_id` is only known after
    // the Type0 dictionary has been added below.
    let mut embed = PdfFontEmbed {
        resource_name: b"Fpdf1".to_vec(),
        code_map,
        widths,
        postscript_name,
        font_object_id: (0, 0),
    };

    // 4) 对象图：FontFile2 -> FontDescriptor -> CIDFontType2 -> Type0 / ToUnicode。
    let mut font_file_dict = lopdf::Dictionary::new();
    font_file_dict.set("Length1", subset.len() as i64);
    let font_file_id = doc.add_object(lopdf::Object::Stream(lopdf::Stream::new(
        font_file_dict,
        subset,
    )));

    let scale = |value: f64| ((value * 1000.0) / f64::from(units_per_em)).round() as i64;
    let bbox = face.global_bounding_box();
    let mut descriptor = lopdf::Dictionary::new();
    descriptor.set("Type", "FontDescriptor");
    descriptor.set("FontName", embed.postscript_name.clone());
    descriptor.set("Flags", 4i64);
    descriptor.set(
        "FontBBox",
        vec![
            lopdf::Object::Integer(scale(f64::from(bbox.x_min))),
            lopdf::Object::Integer(scale(f64::from(bbox.y_min))),
            lopdf::Object::Integer(scale(f64::from(bbox.x_max))),
            lopdf::Object::Integer(scale(f64::from(bbox.y_max))),
        ],
    );
    descriptor.set("ItalicAngle", i64::from(face.italic_angle().round() as i32));
    descriptor.set("Ascent", scale(f64::from(face.ascender())));
    descriptor.set("Descent", scale(f64::from(face.descender())));
    descriptor.set(
        "CapHeight",
        scale(f64::from(face.capital_height().unwrap_or(face.ascender()))),
    );
    descriptor.set("StemV", 80i64);
    descriptor.set("FontFile2", font_file_id);
    let descriptor_id = doc.add_object(lopdf::Object::Dictionary(descriptor));

    let mut cid_font = lopdf::Dictionary::new();
    cid_font.set("Type", "Font");
    cid_font.set("Subtype", "CIDFontType2");
    cid_font.set("BaseFont", embed.postscript_name.clone());
    let mut cid_system_info = lopdf::Dictionary::new();
    cid_system_info.set("Registry", "Adobe");
    cid_system_info.set("Ordering", "Identity");
    cid_system_info.set("Supplement", 0i64);
    cid_font.set("CIDSystemInfo", cid_system_info);
    cid_font.set("FontDescriptor", descriptor_id);
    cid_font.set("CIDToGIDMap", "Identity");
    cid_font.set("DW", 1000i64);
    cid_font.set("W", widths_array(&embed.widths));
    let cid_font_id = doc.add_object(lopdf::Object::Dictionary(cid_font));

    let cmap = build_to_unicode_cmap(&embed.code_map);
    let mut cmap_dict = lopdf::Dictionary::new();
    cmap_dict.set("Length", cmap.len() as i64);
    let cmap_id = doc.add_object(lopdf::Object::Stream(lopdf::Stream::new(cmap_dict, cmap)));

    let mut type0 = lopdf::Dictionary::new();
    type0.set("Type", "Font");
    type0.set("Subtype", "Type0");
    type0.set("BaseFont", embed.postscript_name.clone());
    type0.set("Encoding", "Identity-H");
    type0.set(
        "DescendantFonts",
        vec![lopdf::Object::Reference(cid_font_id)],
    );
    type0.set("ToUnicode", cmap_id);
    embed.font_object_id = doc.add_object(lopdf::Object::Dictionary(type0));
    Ok(embed)
}

/// 把嵌入字体注册到页面 `/Resources /Font`，返回实际使用的资源名（冲突递增）。
///
/// 修正轮 P1-1：`/Resources` 与 `/Font` 的**间接引用形态**都解引用后就地增键，
/// 绝不新建字典整体替换（否则该页既有字体/图片失联）。
pub(crate) fn add_font_to_page(
    doc: &mut lopdf::Document,
    page_id: lopdf::ObjectId,
    font: &PdfFontEmbed,
) -> Result<Vec<u8>, String> {
    let fonts = page_fonts_mut(doc, page_id)?;

    let mut name = font.resource_name.clone();
    let mut suffix = 1u32;
    while fonts.get(&name).is_ok() {
        suffix += 1;
        name = format!("Fpdf{}", suffix).into_bytes();
    }
    fonts.set(name.clone(), font.font_object_id);
    Ok(name)
}

/// 2 字节 CID 序列（Identity-H，方案 §2.8）。
pub(crate) fn encode_glyph_ids(font: &PdfFontEmbed, text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.chars().count() * 2);
    for c in text.chars() {
        let cid = font.code_map.get(&c).copied().unwrap_or(0);
        out.extend_from_slice(&cid.to_be_bytes());
    }
    out
}

/// 保证页面有一个"WinAnsi 可用"的简单字体资源，返回资源名（方案 §4.3 C1）。
///
/// 优先级：页面（或继承链上）已存在的 `/F1` 简单字体 → 页面首个简单字体 →
/// 新注册 base-14 Helvetica（WinAnsiEncoding）。Type0/非 WinAnsi 编码的字体
/// 不参与复用：往 CID 字体里塞 WinAnsi 字节只会得到乱码。
pub(crate) fn ensure_winansi_font(
    doc: &mut lopdf::Document,
    page_id: lopdf::ObjectId,
) -> Result<Vec<u8>, String> {
    // Phase A (immutable): look for a reusable name and collect the taken names.
    let (reusable, taken) = {
        let slot = page_resources_slot(doc, page_id)?;
        let fonts = font_slot_dict(doc, page_id, slot)?;
        let mut reusable = None;
        let mut taken = Vec::new();
        if let Some(fonts) = fonts {
            let usable = |name: &[u8], font: &lopdf::Object| {
                is_reusable_resource_name(name) && is_winansi_simple_font(doc, font)
            };
            for (name, font) in fonts.iter() {
                taken.push(name.clone());
                if reusable.is_none() && usable(name, font) {
                    reusable = Some(name.clone());
                }
            }
            // `/F1` is the historical key: prefer it when it is reusable.
            if let Ok(font) = fonts.get(b"F1") {
                if usable(b"F1", font) {
                    reusable = Some(b"F1".to_vec());
                }
            }
        }
        (reusable, taken)
    };
    if let Some(name) = reusable {
        return Ok(name);
    }

    // Phase B (mutable): register base-14 Helvetica on the existing dict.
    let mut helvetica = lopdf::Dictionary::new();
    helvetica.set("Type", "Font");
    helvetica.set("Subtype", "Type1");
    helvetica.set("BaseFont", "Helvetica");
    helvetica.set("Encoding", "WinAnsiEncoding");
    let font_id = doc.add_object(lopdf::Object::Dictionary(helvetica));

    let fonts = page_fonts_mut(doc, page_id)?;
    let mut name = b"F1".to_vec();
    let mut suffix = 1u32;
    while taken.contains(&name) || fonts.get(&name).is_ok() {
        suffix += 1;
        name = format!("F{}", suffix).into_bytes();
    }
    fonts.set(name.clone(), font_id);
    Ok(name)
}

/// 页面字体资源 `name` 的字面名：优先 `/BaseFont`（真正参与渲染的字体），取不到
/// 时回落资源名本身。
///
/// N-2：`pdf_replace_text` 的回退预览必须报出**实际复用**的字体（页面既有
/// WinAnsi 资源可能是 Courier 之类），不能固定写 Helvetica。
pub(crate) fn font_display_name(
    doc: &lopdf::Document,
    page_id: lopdf::ObjectId,
    name: &[u8],
) -> String {
    let resource_name = String::from_utf8_lossy(name).into_owned();
    let base_name = doc
        .get_page_fonts(page_id)
        .ok()
        .and_then(|fonts| fonts.get(name).copied().and_then(base_font_name));
    base_name
        .filter(|label| !label.is_empty())
        .unwrap_or(resource_name)
}

/// 字体字典的 `/BaseFont` 名（缺失或非名字对象时 `None`）。
fn base_font_name(dict: &lopdf::Dictionary) -> Option<String> {
    dict.get(b"BaseFont")
        .ok()
        .and_then(|base| base.as_name().ok())
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
}

/// `/Resources /Font` 子字典的存放位置。
enum FontSlot {
    /// `/Font` 是间接对象（就地修改目标对象）。
    Indirect(lopdf::ObjectId),
    /// `/Font` 内联在资源字典里（就地增键）。
    Inline,
    /// 缺失或形态不可用（就地新建内联字典）。
    Missing,
}

/// 页面 `/Resources /Font` 字典的可变引用：**解引用 + 就地增键**（P1-1）。
fn page_fonts_mut(
    doc: &mut lopdf::Document,
    page_id: lopdf::ObjectId,
) -> Result<&mut lopdf::Dictionary, String> {
    let slot = page_resources_slot(doc, page_id)?;
    let font_slot = {
        let fonts = font_slot_object(doc, page_id, slot)?;
        match fonts {
            Some(lopdf::Object::Reference(id)) => FontSlot::Indirect(*id),
            Some(lopdf::Object::Dictionary(_)) => FontSlot::Inline,
            _ => FontSlot::Missing,
        }
    };
    match font_slot {
        FontSlot::Indirect(id) => doc
            .get_object_mut(id)
            .and_then(lopdf::Object::as_dict_mut)
            .map_err(|e| {
                format!(
                    "PDF page /Resources /Font (object {} {}) is not a dictionary: {}",
                    id.0, id.1, e
                )
            }),
        FontSlot::Inline => resources_dict_mut(doc, page_id, slot)?
            .get_mut(b"Font")
            .and_then(lopdf::Object::as_dict_mut)
            .map_err(|e| e.to_string()),
        FontSlot::Missing => {
            let resources = resources_dict_mut(doc, page_id, slot)?;
            resources.set("Font", lopdf::Dictionary::new());
            resources
                .get_mut(b"Font")
                .and_then(lopdf::Object::as_dict_mut)
                .map_err(|e| e.to_string())
        }
    }
}

/// `/Resources /Font` 的原始对象（未解引用）——只读用。
fn font_slot_object(
    doc: &lopdf::Document,
    page_id: lopdf::ObjectId,
    slot: ResourcesSlot,
) -> Result<Option<&lopdf::Object>, String> {
    Ok(resources_dict(doc, page_id, slot)?.get(b"Font").ok())
}

/// `/Resources` 的存放位置（就地修改，禁止整体替换）。
#[derive(Clone, Copy)]
enum ResourcesSlot {
    /// 页面字典内联的 `/Resources`。
    PageInline,
    /// `/Resources` 是间接对象（对象 ID）。
    Indirect(lopdf::ObjectId),
}

/// 解析页面 `/Resources`（解引用间接对象；页面缺省时把继承链上的资源物化到本页）。
fn page_resources_slot(
    doc: &mut lopdf::Document,
    page_id: lopdf::ObjectId,
) -> Result<ResourcesSlot, String> {
    let slot = {
        let page = doc.get_dictionary(page_id).map_err(|e| e.to_string())?;
        match page.get(b"Resources") {
            Ok(lopdf::Object::Reference(id)) => ResourcesSlot::Indirect(*id),
            Ok(lopdf::Object::Dictionary(_)) => ResourcesSlot::PageInline,
            _ => {
                // 缺省（或形态异常）：物化继承值（可能是祖先的间接 `/Resources`），
                // 避免新建空字典遮蔽继承资源。
                let inherited = inherited_resources(doc, page_id)?;
                let page = doc.get_dictionary_mut(page_id).map_err(|e| e.to_string())?;
                page.set("Resources", inherited);
                ResourcesSlot::PageInline
            }
        }
    };
    Ok(slot)
}

/// `/Resources` 字典的只读引用（解引用间接对象）。
fn resources_dict(
    doc: &lopdf::Document,
    page_id: lopdf::ObjectId,
    slot: ResourcesSlot,
) -> Result<&lopdf::Dictionary, String> {
    match slot {
        ResourcesSlot::Indirect(id) => doc.get_dictionary(id).map_err(|e| {
            format!(
                "PDF page /Resources (object {} {}) is not a dictionary: {}",
                id.0, id.1, e
            )
        }),
        ResourcesSlot::PageInline => doc
            .get_dictionary(page_id)
            .and_then(|page| page.get(b"Resources").and_then(lopdf::Object::as_dict))
            .map_err(|e| e.to_string()),
    }
}

/// `/Resources` 字典的可变引用（解引用间接对象）。
fn resources_dict_mut(
    doc: &mut lopdf::Document,
    page_id: lopdf::ObjectId,
    slot: ResourcesSlot,
) -> Result<&mut lopdf::Dictionary, String> {
    match slot {
        ResourcesSlot::Indirect(id) => doc
            .get_object_mut(id)
            .and_then(lopdf::Object::as_dict_mut)
            .map_err(|e| {
                format!(
                    "PDF page /Resources (object {} {}) is not a dictionary: {}",
                    id.0, id.1, e
                )
            }),
        ResourcesSlot::PageInline => doc
            .get_dictionary_mut(page_id)
            .and_then(|page| {
                page.get_mut(b"Resources")
                    .and_then(lopdf::Object::as_dict_mut)
            })
            .map_err(|e| e.to_string()),
    }
}

/// `/Resources /Font` 的只读字典（缺失/形态异常 → `None`；Phase A 用）。
fn font_slot_dict(
    doc: &lopdf::Document,
    page_id: lopdf::ObjectId,
    slot: ResourcesSlot,
) -> Result<Option<&lopdf::Dictionary>, String> {
    match font_slot_object(doc, page_id, slot)? {
        Some(lopdf::Object::Reference(id)) => doc.get_dictionary(*id).map(Some).map_err(|e| {
            format!(
                "PDF page /Resources /Font (object {} {}) is not a dictionary: {}",
                id.0, id.1, e
            )
        }),
        Some(lopdf::Object::Dictionary(dict)) => Ok(Some(dict)),
        _ => Ok(None),
    }
}

/// 资源名是否可安全拼进内容流（`/` 后直接使用，无需 `#XX` 转义）。
fn is_reusable_resource_name(name: &[u8]) -> bool {
    !name.is_empty()
        && name
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// `true` 当字体是简单字体（非 Type0/CIDFont）且用 WinAnsi（或未声明）编码。
///
/// P3（修正轮）：`/Encoding /StandardEncoding` **不再复用** —— 内容流写入的是
/// cp1252 字节，StandardEncoding 在 0x80–0x9F 段与若干位置的字形与 WinAnsi 不同，
/// 复用会得到错字形；这类页面回落新注册的 base-14 Helvetica。
fn is_winansi_simple_font(doc: &lopdf::Document, font: &lopdf::Object) -> bool {
    let dict = match font.as_reference() {
        Ok(id) => match doc.get_dictionary(id) {
            Ok(dict) => dict,
            Err(_) => return false,
        },
        Err(_) => match font.as_dict() {
            Ok(dict) => dict,
            Err(_) => return false,
        },
    };
    if matches!(
        dict.get(b"Subtype").and_then(lopdf::Object::as_name),
        Ok(b"Type0")
    ) {
        return false;
    }
    match dict.get(b"Encoding") {
        Err(_) => true,
        Ok(lopdf::Object::Name(name)) => name == b"WinAnsiEncoding",
        // 编码字典（含 /Differences）与 StandardEncoding 不复用：字节含义不可预测。
        Ok(_) => false,
    }
}

/// 页面的 `/Resources`（缺省时沿 `/Parent` 链物化继承值，避免遮蔽继承字体）。
///
/// 继承链上的 `/Resources` 可能是**间接引用**（P1-1），这里一并解引用后再克隆。
fn inherited_resources(
    doc: &lopdf::Document,
    page_id: lopdf::ObjectId,
) -> Result<lopdf::Dictionary, String> {
    let page = doc.get_dictionary(page_id).map_err(|e| e.to_string())?;
    let mut node = page
        .get(b"Parent")
        .ok()
        .and_then(|parent| parent.as_reference().ok());
    let mut depth = 0;
    while let Some(id) = node {
        depth += 1;
        if depth > 64 {
            break;
        }
        let Ok(dict) = doc.get_dictionary(id) else {
            break;
        };
        match dict.get(b"Resources") {
            Ok(lopdf::Object::Reference(resources_id)) => {
                if let Ok(resources) = doc.get_dictionary(*resources_id) {
                    return Ok(resources.clone());
                }
            }
            Ok(lopdf::Object::Dictionary(resources)) => return Ok(resources.clone()),
            _ => {}
        }
        node = dict
            .get(b"Parent")
            .ok()
            .and_then(|parent| parent.as_reference().ok());
    }
    Ok(lopdf::Dictionary::new())
}

/// `/W [ cid [w] … ]`（升序 CID）。
fn widths_array(widths: &BTreeMap<u16, u16>) -> Vec<lopdf::Object> {
    let mut out = Vec::with_capacity(widths.len() * 2);
    for (cid, width) in widths {
        out.push(lopdf::Object::Integer(i64::from(*cid)));
        out.push(lopdf::Object::Array(vec![lopdf::Object::Integer(
            i64::from(*width),
        )]));
    }
    out
}

/// ToUnicode CMap 流（标准 CMap；CID → UTF-16BE，非 BMP 用代理对）。
fn build_to_unicode_cmap(code_map: &BTreeMap<char, u16>) -> Vec<u8> {
    // 同一 CID 只写一次（源 GID 唯一 → 字符唯一，但显式去重更稳）。
    let mut by_cid: BTreeMap<u16, char> = BTreeMap::new();
    for (c, cid) in code_map {
        by_cid.entry(*cid).or_insert(*c);
    }

    let mut cmap = String::new();
    cmap.push_str("/CIDInit /ProcSet findresource begin\n");
    cmap.push_str("12 dict begin\nbegincmap\n");
    cmap.push_str("/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n");
    cmap.push_str("/CMapName /Adobe-Identity-UCS def\n");
    cmap.push_str("/CMapType 2 def\n");
    cmap.push_str("1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n");
    for chunk in by_cid.iter().collect::<Vec<_>>().chunks(100) {
        cmap.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for (cid, c) in chunk {
            let mut units = [0u16; 2];
            let utf16 = c.encode_utf16(&mut units);
            let hex: String = utf16.iter().map(|u| format!("{:04X}", u)).collect();
            cmap.push_str(&format!("<{:04X}> <{}>\n", cid, hex));
        }
        cmap.push_str("endbfchar\n");
    }
    cmap.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    cmap.into_bytes()
}

/// 字体 PostScript 名（name 表 ID 6），清洗成可作 PDF name 的形式。
fn postscript_name(face: &ttf_parser::Face<'_>) -> Option<String> {
    let name = face.names().get(6)?;
    let raw = name.to_string()?;
    let sanitized: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '+' | '.'))
        .collect();
    if sanitized.is_empty() {
        None
    } else {
        Some(sanitized)
    }
}

/// 系统字体根目录（按平台）。
fn font_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    #[cfg(windows)]
    {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_string());
        roots.push(PathBuf::from(windir).join("Fonts"));
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            roots.push(
                PathBuf::from(local)
                    .join("Microsoft")
                    .join("Windows")
                    .join("Fonts"),
            );
        }
    }
    #[cfg(target_os = "macos")]
    {
        roots.push(PathBuf::from("/System/Library/Fonts"));
        roots.push(PathBuf::from("/System/Library/Fonts/Supplemental"));
        roots.push(PathBuf::from("/Library/Fonts"));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        roots.push(PathBuf::from("/usr/share/fonts"));
        roots.push(PathBuf::from("/usr/local/share/fonts"));
        if let Ok(home) = std::env::var("HOME") {
            roots.push(PathBuf::from(home).join(".fonts"));
        }
    }
    roots
}

/// 候选文件是否可用：存在、能解析、且确实带中文字形。
fn is_usable_cjk_font(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    if std::fs::metadata(path)
        .map(|meta| meta.len())
        .unwrap_or(u64::MAX)
        > MAX_FONT_FILE_BYTES
    {
        // 尺寸门（P2-2 同口径）：超大候选直接跳过，不整读进内存。
        return false;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    let Ok(face) = ttf_parser::Face::parse(&bytes, 0) else {
        return false;
    };
    // R2：CFF/OTF 轮廓候选（如 Linux/macOS 的 NotoSansCJK-*.ttc）跳过，继续回落
    // 到下一个 glyf 候选，而不是让首选候选在 `load_font` 阶段直接报错。
    if face.tables().glyf.is_none() {
        return false;
    }
    CJK_PROBE_CHARS
        .iter()
        .any(|c| face.glyph_index(*c).is_some_and(|glyph| glyph.0 != 0))
}

/// 在字体根目录下做有界递归，找文件名以给定前缀开头的字体（Linux 的 Noto 目录布局）。
fn find_font_by_prefix(root: &Path, prefixes: &[&str]) -> Option<PathBuf> {
    const MAX_VISITED: usize = 2_000;
    const MAX_DEPTH: usize = 4;
    let mut visited = 0usize;
    let mut queue = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = queue.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_VISITED {
                return None;
            }
            let path = entry.path();
            if path.is_dir() {
                if depth < MAX_DEPTH {
                    queue.push((path, depth + 1));
                }
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            let is_font = lower.ends_with(".ttf")
                || lower.ends_with(".ttc")
                || lower.ends_with(".otf")
                || lower.ends_with(".otc");
            if !is_font {
                continue;
            }
            if prefixes
                .iter()
                .any(|prefix| name.starts_with(prefix) && is_usable_cjk_font(&path))
            {
                return Some(path);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_font_bytes() -> Option<Vec<u8>> {
        let (path, _) = detect_system_font().ok()?;
        std::fs::read(path).ok()
    }

    #[test]
    fn test_winansi_bytes_covers_cp1252_and_rejects_cjk() {
        assert_eq!(winansi_bytes("Hello, world!").unwrap(), b"Hello, world!");
        // cp1252 的扩展区与特殊段。
        assert_eq!(winansi_bytes("naïve").unwrap(), b"na\xEFve");
        assert_eq!(winansi_bytes("€").unwrap(), vec![0x80]);
        assert_eq!(winansi_bytes("—").unwrap(), vec![0x97]);
        assert!(winansi_bytes("中文").is_none());
        assert!(winansi_bytes("Ω").is_none());
        assert!(!has_non_latin("plain ASCII\nsecond line"));
        assert!(has_non_latin("中文"));
        assert!(has_non_latin("mix 中文"));
    }

    #[test]
    fn test_format_char_list_truncates_after_eight() {
        let chars: Vec<char> = "一二三四五六七八九十".chars().collect();
        let text = format_char_list(&chars);
        assert!(text.contains("'一'"), "{text}");
        assert!(text.contains("(+2 more)"), "{text}");
        let short: Vec<char> = "一二".chars().collect();
        assert_eq!(format_char_list(&short), "'一', '二'");
    }

    /// 缺失字形检测与错误文案（方案 §2.7/§3.2）。
    #[test]
    fn test_font_missing_chars_and_error_text() {
        let Some(bytes) = fixture_font_bytes() else {
            // 无字体环境（R2）：只验证文案形状。
            let error = missing_chars_error(&['中', '文']);
            assert!(
                error.contains("No usable font for character(s) '中', '文'"),
                "{error}"
            );
            return;
        };
        assert!(font_missing_chars(&bytes, 0, "中文").is_empty());
        let missing = font_missing_chars(&bytes, 0, "中文\u{10FFFF}");
        assert_eq!(missing, vec!['\u{10FFFF}']);
        let error = missing_chars_error(&missing);
        assert!(error.contains("pass font_file"), "{error}");
    }

    /// 子集嵌入的对象图（方案 §3.2）：Type0/CIDFontType2/FontFile2/ToUnicode/W。
    #[test]
    fn test_embed_subset_builds_font_object_graph() {
        let Some(bytes) = fixture_font_bytes() else {
            return;
        };
        let mut doc = lopdf::Document::with_version("1.5");
        let embed = embed_subset(&mut doc, &bytes, 0, "中文PDF").expect("embed subset");
        assert!(embed.code_map.contains_key(&'中'));
        assert_eq!(embed.widths.len(), embed.code_map.len());
        assert!(!embed.postscript_name.is_empty());

        let type0 = doc
            .get_dictionary(embed.font_object_id)
            .expect("Type0 dictionary");
        assert_eq!(
            type0
                .get(b"Subtype")
                .and_then(lopdf::Object::as_name)
                .unwrap(),
            b"Type0".as_slice()
        );
        assert_eq!(
            type0
                .get(b"Encoding")
                .and_then(lopdf::Object::as_name)
                .unwrap(),
            b"Identity-H".as_slice()
        );
        let descendant = type0
            .get(b"DescendantFonts")
            .and_then(lopdf::Object::as_array)
            .expect("DescendantFonts");
        let cid_font_id = descendant[0].as_reference().expect("CIDFont reference");
        let cid_font = doc.get_dictionary(cid_font_id).expect("CIDFont dictionary");
        assert_eq!(
            cid_font
                .get(b"Subtype")
                .and_then(lopdf::Object::as_name)
                .unwrap(),
            b"CIDFontType2".as_slice()
        );
        assert_eq!(
            cid_font.get(b"DW").and_then(lopdf::Object::as_i64).unwrap(),
            1000
        );
        assert!(!cid_font
            .get(b"W")
            .and_then(lopdf::Object::as_array)
            .expect("W array")
            .is_empty());
        let descriptor_id = cid_font
            .get(b"FontDescriptor")
            .and_then(lopdf::Object::as_reference)
            .expect("FontDescriptor");
        let descriptor = doc.get_dictionary(descriptor_id).expect("descriptor");
        assert!(descriptor.get(b"FontFile2").is_ok());

        // ToUnicode 覆盖全部字符。
        let cmap_id = type0
            .get(b"ToUnicode")
            .and_then(lopdf::Object::as_reference)
            .expect("ToUnicode");
        let cmap = doc.get_object(cmap_id).and_then(lopdf::Object::as_stream);
        let cmap_text = String::from_utf8_lossy(&cmap.expect("CMap stream").content).to_string();
        assert!(cmap_text.contains("/CMapType 2 def"), "{cmap_text}");
        assert!(cmap_text.contains(&format!("<{:04X}>", embed.code_map[&'中'])));
    }

    /// CID 序列是 Identity-H 的 2 字节大端。
    #[test]
    fn test_encode_glyph_ids_is_two_byte_identity() {
        let mut code_map = BTreeMap::new();
        code_map.insert('中', 1u16);
        code_map.insert('文', 258u16);
        let font = PdfFontEmbed {
            resource_name: b"Fpdf1".to_vec(),
            code_map,
            widths: BTreeMap::new(),
            postscript_name: "Test".to_string(),
            font_object_id: (1, 0),
        };
        assert_eq!(
            encode_glyph_ids(&font, "中文"),
            vec![0x00, 0x01, 0x01, 0x02]
        );
    }
}
