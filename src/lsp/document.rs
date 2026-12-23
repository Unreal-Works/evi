use std::collections::HashMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PositionEncoding {
    Utf16,
    Utf8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

/// A file as it is in the editor.
pub struct Document {
    pub language_id: String,
    pub version: i64,
    pub text: String,
}

#[derive(Default)]
pub struct DocumentStore {
    documents: HashMap<String, Document>,
}

impl DocumentStore {
    pub fn open(&mut self, uri: String, document: Document) {
        self.documents.insert(uri, document);
    }

    pub fn close(&mut self, uri: &str) {
        self.documents.remove(uri);
    }

    pub fn get(&self, uri: &str) -> Option<&str> {
        self.documents
            .get(uri)
            .map(|document| document.text.as_str())
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Document)> {
        self.documents
            .iter()
            .map(|(uri, document)| (uri.as_str(), document))
    }

    pub fn set_version(&mut self, uri: &str, version: i64) {
        if let Some(document) = self.documents.get_mut(uri) {
            document.version = version;
        }
    }

    pub fn apply_change(
        &mut self,
        uri: &str,
        range: Option<Range>,
        new_text: &str,
        encoding: PositionEncoding,
    ) {
        let Some(Document { text: content, .. }) = self.documents.get_mut(uri) else {
            return;
        };

        let Some(range) = range else {
            content.clear();
            content.push_str(new_text);
            return;
        };

        let start = position_to_byte_offset(content, range.start, encoding);
        let end = position_to_byte_offset(content, range.end, encoding);
        if start <= end && end <= content.len() {
            content.replace_range(start..end, new_text);
        }
    }
}

pub fn position_to_byte_offset(
    text: &str,
    position: Position,
    encoding: PositionEncoding,
) -> usize {
    let mut current_line = 0u32;
    let mut line_start = 0usize;

    for (idx, ch) in text.char_indices() {
        if current_line == position.line {
            line_start = idx;
            break;
        }
        if ch == '\n' {
            current_line += 1;
            line_start = idx + 1;
        }
    }

    if current_line < position.line {
        return text.len();
    }

    let line_slice = &text[line_start..];
    let mut units = 0u32;
    for (rel_idx, ch) in line_slice.char_indices() {
        if units >= position.character || ch == '\n' || ch == '\r' {
            return line_start + rel_idx;
        }
        units += match encoding {
            PositionEncoding::Utf16 => ch.len_utf16() as u32,
            PositionEncoding::Utf8 => ch.len_utf8() as u32,
        };
    }

    let line_end = line_slice
        .find(['\n', '\r'])
        .map(|off| line_start + off)
        .unwrap_or(text.len());
    line_end
}

pub fn byte_offset_to_position(
    text: &str,
    byte_offset: usize,
    encoding: PositionEncoding,
) -> Position {
    let clamped = clamp_to_char_boundary(text, byte_offset);
    let mut line = 0u32;
    let mut line_start = 0usize;

    for (idx, ch) in text[..clamped].char_indices() {
        if ch == '\n' {
            line += 1;
            line_start = idx + 1;
        }
    }

    let col_slice = &text[line_start..clamped];
    let character = match encoding {
        PositionEncoding::Utf16 => col_slice.encode_utf16().count() as u32,
        PositionEncoding::Utf8 => col_slice.len() as u32,
    };

    Position { line, character }
}

fn clamp_to_char_boundary(text: &str, offset: usize) -> usize {
    let mut idx = offset.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_edit_and_utf16_position() {
        let mut store = DocumentStore::default();
        let uri = "file:///test.luau".to_string();
        let document = Document {
            language_id: "luau".to_string(),
            version: 1,
            text: "local s = \"😀\"\nlocal x = 1".to_string(),
        };
        store.open(uri.clone(), document);
        store.apply_change(
            &uri,
            Some(Range {
                start: Position {
                    line: 1,
                    character: 10,
                },
                end: Position {
                    line: 1,
                    character: 11,
                },
            }),
            "42",
            PositionEncoding::Utf16,
        );
        assert_eq!(store.get(&uri), Some("local s = \"😀\"\nlocal x = 42"));

        let text = store.get(&uri).unwrap();
        let emoji_end = "local s = \"😀".len();
        let pos = byte_offset_to_position(text, emoji_end, PositionEncoding::Utf16);
        assert_eq!(
            pos,
            Position {
                line: 0,
                character: 13
            }
        );
    }
}
