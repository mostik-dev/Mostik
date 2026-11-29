//! What a file is by its name. The kind picks the icon and the colour of its tile in the composer,
//! in a message and in the "Files" tab, so a PDF, a document and a spreadsheet look different, as
//! in Slack. The icons are our own, in the Lucide style.

use leptos::prelude::*;

use crate::icons::{I, Icon};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileKind {
    Pdf,
    Document,
    Spreadsheet,
    Presentation,
    Archive,
    Audio,
    Video,
    Image,
    Code,
    Text,
    Other,
}

impl FileKind {
    /// The kind of a file named `name`, by its extension.
    pub(crate) fn of(name: &str) -> Self {
        let Some((_, ext)) = name.rsplit_once('.') else {
            return Self::Other;
        };
        match ext.to_ascii_lowercase().as_str() {
            "pdf" => Self::Pdf,
            "doc" | "docx" | "docm" | "dot" | "dotx" | "odt" | "rtf" | "pages" => Self::Document,
            "xls" | "xlsx" | "xlsm" | "xlsb" | "ods" | "csv" | "tsv" | "numbers" => Self::Spreadsheet,
            "ppt" | "pptx" | "pps" | "ppsx" | "odp" | "key" => Self::Presentation,
            "zip" | "rar" | "7z" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "cab" => Self::Archive,
            "mp3" | "wav" | "ogg" | "oga" | "opus" | "flac" | "m4a" | "aac" | "wma" | "amr" => Self::Audio,
            "mp4" | "mov" | "avi" | "mkv" | "webm" | "m4v" | "wmv" | "flv" | "3gp" => Self::Video,
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "heic" | "heif" | "tif" | "tiff" | "ico"
            | "avif" => Self::Image,
            "rs" | "js" | "mjs" | "ts" | "tsx" | "jsx" | "py" | "go" | "c" | "h" | "cpp" | "hpp" | "cc" | "cs"
            | "java" | "kt" | "swift" | "rb" | "php" | "sh" | "bash" | "ps1" | "bat" | "json" | "yaml" | "yml"
            | "toml" | "xml" | "html" | "htm" | "css" | "scss" | "sql" | "lua" | "dart" | "zig" => Self::Code,
            "txt" | "md" | "log" | "ini" | "cfg" | "conf" => Self::Text,
            _ => Self::Other,
        }
    }

    fn icon(self) -> I {
        match self {
            Self::Pdf | Self::Text => I::FileText,
            Self::Document => I::FileType,
            Self::Spreadsheet => I::FileSheet,
            Self::Presentation => I::Presentation,
            Self::Archive => I::FileArchive,
            Self::Audio => I::Music,
            Self::Video => I::Film,
            Self::Image => I::Image,
            Self::Code => I::FileCode,
            Self::Other => I::Files,
        }
    }

    /// The class that colours the tile (dialogs.css).
    fn class(self) -> &'static str {
        match self {
            Self::Pdf => "fk-pdf",
            Self::Document => "fk-doc",
            Self::Spreadsheet => "fk-sheet",
            Self::Presentation => "fk-slides",
            Self::Archive => "fk-archive",
            Self::Audio => "fk-audio",
            Self::Video => "fk-video",
            Self::Image => "fk-image",
            Self::Code => "fk-code",
            Self::Text => "fk-text",
            Self::Other => "fk-other",
        }
    }
}

/// The tile of a file named `name`: 40 px, or 32 px when `small` (the composer's cards).
#[component]
pub(crate) fn FileIcon(#[prop(into)] name: String, #[prop(optional)] small: bool) -> impl IntoView {
    let kind = FileKind::of(&name);
    let class = format!("file-icon {}{}", kind.class(), if small { " small" } else { "" });
    view! { <span class=class><Icon icon=kind.icon() size=if small { 16 } else { 22 }/></span> }
}

#[cfg(test)]
mod tests {
    use super::FileKind::{self, *};

    #[test]
    fn kind_goes_by_the_last_extension_in_any_case() {
        assert_eq!(FileKind::of("Отчёт.PDF"), Pdf);
        assert_eq!(FileKind::of("letter.docx"), Document);
        assert_eq!(FileKind::of("budget.xlsx"), Spreadsheet);
        assert_eq!(FileKind::of("data.csv"), Spreadsheet);
        assert_eq!(FileKind::of("deck.pptx"), Presentation);
        assert_eq!(FileKind::of("backup.tar.gz"), Archive);
        assert_eq!(FileKind::of("voice.ogg"), Audio);
        assert_eq!(FileKind::of("clip.MOV"), Video);
        assert_eq!(FileKind::of("photo.jpeg"), Image);
        assert_eq!(FileKind::of("main.rs"), Code);
        assert_eq!(FileKind::of("notes.txt"), Text);
    }

    #[test]
    fn a_name_without_a_known_extension_is_other() {
        assert_eq!(FileKind::of("Makefile"), Other);
        assert_eq!(FileKind::of("archive."), Other);
        assert_eq!(FileKind::of("setup.exe"), Other);
    }
}
