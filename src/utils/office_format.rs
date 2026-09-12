#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OfficeFormat {
    Doc,
    Docx,
    Ppt,
    Pptx,
    Xls,
    Xlsx,
    Pdf,
    Ipynb,
    Unknown,
}

pub fn detect_office_format(extension: &str) -> OfficeFormat {
    match extension.to_lowercase().as_str() {
        "doc" => OfficeFormat::Doc,
        "docx" => OfficeFormat::Docx,
        "ppt" => OfficeFormat::Ppt,
        "pptx" => OfficeFormat::Pptx,
        "xls" => OfficeFormat::Xls,
        "xlsx" => OfficeFormat::Xlsx,
        "pdf" => OfficeFormat::Pdf,
        "ipynb" => OfficeFormat::Ipynb,
        _ => OfficeFormat::Unknown,
    }
}

pub fn is_old_format(format: OfficeFormat) -> bool {
    matches!(
        format,
        OfficeFormat::Doc | OfficeFormat::Ppt | OfficeFormat::Xls
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_office_format() {
        assert_eq!(detect_office_format("docx"), OfficeFormat::Docx);
        assert_eq!(detect_office_format("DOCX"), OfficeFormat::Docx);
        assert_eq!(detect_office_format("doc"), OfficeFormat::Doc);
        assert_eq!(detect_office_format("pptx"), OfficeFormat::Pptx);
        assert_eq!(detect_office_format("ppt"), OfficeFormat::Ppt);
        assert_eq!(detect_office_format("xlsx"), OfficeFormat::Xlsx);
        assert_eq!(detect_office_format("xls"), OfficeFormat::Xls);
        assert_eq!(detect_office_format("pdf"), OfficeFormat::Pdf);
        assert_eq!(detect_office_format("ipynb"), OfficeFormat::Ipynb);
        assert_eq!(detect_office_format("txt"), OfficeFormat::Unknown);
    }

    #[test]
    fn test_is_old_format() {
        assert!(is_old_format(OfficeFormat::Doc));
        assert!(is_old_format(OfficeFormat::Ppt));
        assert!(is_old_format(OfficeFormat::Xls));
        assert!(!is_old_format(OfficeFormat::Docx));
        assert!(!is_old_format(OfficeFormat::Pptx));
        assert!(!is_old_format(OfficeFormat::Xlsx));
    }
}
