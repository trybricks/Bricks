//! Shared data types for reading and building office and PDF documents.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum uncompressed bytes read from a single ZIP XML entry (guards against zip bombs).
pub const MAX_ZIP_ENTRY_BYTES: usize = 32 * 1024 * 1024;
/// Default maximum characters returned by a single document read slice.
pub const DEFAULT_MAX_CHARS: usize = 32_000;

#[derive(Debug, Error)]
pub enum DocError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("unsupported document format: {0}")]
    UnsupportedFormat(String),
    #[error("invalid document input: {0}")]
    InvalidInput(String),
    #[error("document parse error: {0}")]
    Parse(String),
    #[error("document build error: {0}")]
    Build(String),
}

pub type DocResult<T> = Result<T, DocError>;

/// Supported document container formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocFormat {
    Pdf,
    Docx,
    Odt,
    Xlsx,
    Xls,
    Xlsb,
    Ods,
    Pptx,
}

impl DocFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Docx => "docx",
            Self::Odt => "odt",
            Self::Xlsx => "xlsx",
            Self::Xls => "xls",
            Self::Xlsb => "xlsb",
            Self::Ods => "ods",
            Self::Pptx => "pptx",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pdf => "PDF",
            Self::Docx => "Word (DOCX)",
            Self::Odt => "OpenDocument Text (ODT)",
            Self::Xlsx => "Excel (XLSX)",
            Self::Xls => "Excel (XLS)",
            Self::Xlsb => "Excel Binary (XLSB)",
            Self::Ods => "OpenDocument Spreadsheet (ODS)",
            Self::Pptx => "PowerPoint (PPTX)",
        }
    }

    pub fn is_spreadsheet(self) -> bool {
        matches!(self, Self::Xlsx | Self::Xls | Self::Xlsb | Self::Ods)
    }

    pub fn can_build(self) -> bool {
        matches!(self, Self::Xlsx | Self::Docx | Self::Pptx | Self::Pdf)
    }
}

/// Optional slicing parameters for reading documents.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReadDocOptions {
    /// Page range for PDFs (1-based, e.g. `"1-5"` or `"2,4,6-8"`).
    pub pages: Option<String>,
    /// Sheet name or 1-based index for spreadsheets.
    pub sheet: Option<String>,
    /// A1 range for spreadsheets (e.g. `"A1:F50"`).
    pub range: Option<String>,
    /// Slide range for presentations (1-based, e.g. `"1-8"`).
    pub slides: Option<String>,
    /// 1-based line/row offset for text/spreadsheet pagination.
    pub offset: Option<usize>,
    /// Maximum lines/rows to return.
    pub limit: Option<usize>,
    /// Maximum output characters (defaults to `DEFAULT_MAX_CHARS`).
    pub max_chars: Option<usize>,
}

/// Structured output returned when reading a document.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocOutput {
    pub format: DocFormat,
    /// Human-readable summary header (pages, sheets, slides, warnings).
    pub summary: String,
    /// Extracted content formatted as clean Markdown.
    pub content: String,
    /// True when the content was truncated or sliced and more sections exist.
    pub truncated: bool,
    /// Optional next-call guidance (e.g. how to request more pages or another sheet).
    pub next_hint: Option<String>,
}

impl DocOutput {
    /// Renders the complete tool output string ready for an LLM or preview pane.
    pub fn render_text(&self) -> String {
        let mut out = String::new();
        if !self.summary.is_empty() {
            out.push_str(&self.summary);
            if !self.content.is_empty() {
                out.push_str("\n\n");
            }
        }
        out.push_str(&self.content);
        if let Some(hint) = &self.next_hint {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push('\n');
            out.push_str(hint);
        }
        out
    }
}

/// Whether `DocBuild` creates a new document or edits an existing one in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocBuildMode {
    #[default]
    Create,
    Edit,
}

/// A spreadsheet tab specification for `DocBuild`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SheetSpec {
    pub name: String,
    #[serde(default)]
    pub headers: Vec<String>,
    #[serde(default)]
    pub rows: Vec<Vec<serde_json::Value>>,
    /// Optional column widths in character units.
    #[serde(default)]
    pub column_widths: Vec<f64>,
}

/// A single cell mutation for editing an existing `.xlsx` workbook.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CellEdit {
    pub sheet: String,
    /// A1 coordinate (e.g. `"B4"`).
    pub cell: String,
    /// Value (string, number, boolean, or formula starting with `"="`).
    #[serde(default)]
    pub value: serde_json::Value,
}

/// A structured content block for DOCX and PDF creation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum DocBlock {
    Heading {
        #[serde(default = "default_heading_level")]
        level: u8,
        text: String,
    },
    Paragraph {
        text: String,
    },
    BulletList {
        items: Vec<String>,
    },
    NumberedList {
        items: Vec<String>,
    },
    Table {
        #[serde(default)]
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    PageBreak,
}

fn default_heading_level() -> u8 {
    1
}

/// A presentation slide specification for `DocBuild` (`.pptx`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlideSpec {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub bullets: Vec<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

/// A text replacement applied when editing an existing `.docx` or `.pptx`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextReplacement {
    pub find: String,
    pub replace: String,
}

/// Full input specification for `DocBuild`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DocBuildSpec {
    #[serde(default)]
    pub mode: DocBuildMode,
    /// Optional document title / metadata.
    #[serde(default)]
    pub title: Option<String>,
    /// Markdown source automatically converted to blocks for DOCX/PDF creation.
    #[serde(default)]
    pub markdown: Option<String>,
    /// Structured blocks for DOCX and PDF creation.
    #[serde(default)]
    pub blocks: Vec<DocBlock>,
    /// Worksheets for XLSX creation or adding sheets in edit mode.
    #[serde(default)]
    pub sheets: Vec<SheetSpec>,
    /// Targeted cell updates for XLSX edit mode.
    #[serde(default)]
    pub cell_edits: Vec<CellEdit>,
    /// Slides for PPTX creation.
    #[serde(default)]
    pub slides: Vec<SlideSpec>,
    /// Text placeholder replacements for DOCX or PPTX edit mode.
    #[serde(default)]
    pub replacements: Vec<TextReplacement>,
}

/// Summary returned after building or editing a document.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocBuildSummary {
    pub format: DocFormat,
    pub mode: DocBuildMode,
    pub bytes_written: usize,
    pub details: String,
}
