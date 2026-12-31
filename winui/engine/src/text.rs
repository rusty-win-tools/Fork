use serde::Serialize;
use serde_json::{Value, json};
use similar::{DiffTag, TextDiff};
use std::{fmt::Write, ops::Range, time::Duration};

pub const TEXT_LIMIT: usize = 4 << 20;
pub const HEX_LIMIT: usize = 64 << 10;

#[derive(Serialize)]
pub struct Line {
    pub number: usize,
    pub text: String,
    #[serde(skip)]
    highlight: Range<usize>,
}

#[derive(Serialize)]
pub struct Row {
    pub changed: bool,
    pub cells: [Option<Line>; 2],
}

pub struct TextView {
    pub label: &'static str,
    pub rows: Vec<Row>,
    pub changes: Vec<usize>,
}

fn decode(bytes: &[u8]) -> Option<String> {
    let text = if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        let (words, tail) = bytes[2..].as_chunks::<2>();
        if !tail.is_empty() {
            return None;
        }
        let convert = if bytes[0] == 0xff {
            u16::from_le_bytes
        } else {
            u16::from_be_bytes
        };
        String::from_utf16(&words.iter().copied().map(convert).collect::<Vec<_>>()).ok()?
    } else {
        std::str::from_utf8(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
            .ok()?
            .to_owned()
    };
    (!text.chars().any(|c| c.is_control() && !c.is_whitespace())
        && text.split_inclusive('\n').take(100_001).count() <= 100_000)
        .then_some(text)
}

fn hex(bytes: &[u8]) -> String {
    let mut view = String::new();
    for (index, chunk) in bytes[..bytes.len().min(HEX_LIMIT)].chunks(16).enumerate() {
        write!(view, "{:08X}  ", index * 16).unwrap();
        for byte in chunk {
            write!(view, "{byte:02X} ").unwrap();
        }
        view.push('\n');
    }
    view
}

fn parts(raw: &str) -> (&str, &'static str) {
    if let Some(line) = raw.strip_suffix("\r\n") {
        (line, "CRLF")
    } else if let Some(line) = raw.strip_suffix('\n') {
        (line, "LF")
    } else {
        (raw, "EOF")
    }
}

impl TextView {
    pub fn columns(&self) -> usize {
        self.rows
            .iter()
            .flat_map(|r| r.cells.iter().flatten())
            .map(|line| line.text.chars().count())
            .max()
            .unwrap_or_default()
    }

    pub fn page(&self, offset: usize, column: usize) -> Value {
        let rows = self
            .rows
            .iter()
            .skip(offset)
            .take(80)
            .map(|row| {
                let cells = row.cells.each_ref().map(|cell| {
                    cell.as_ref().map(|line| {
                        let text: String = line.text.chars().skip(column).take(160).collect();
                        let in_slice = |index: usize| {
                            text.chars()
                                .take(index.saturating_sub(column))
                                .map(char::len_utf16)
                                .sum::<usize>()
                        };
                        let start = in_slice(line.highlight.start);
                        let end = in_slice(line.highlight.end);
                        json!({"number":line.number, "text":text,"start":start,"length":end-start})
                    })
                });
                json!({"cells":cells, "changed":row.changed})
            })
            .collect::<Vec<_>>();
        json!(rows)
    }

    pub fn from_bytes(bytes: [&[u8]; 2], sizes: [u64; 2]) -> Self {
        let (text, label) = if sizes.iter().all(|&n| n <= TEXT_LIMIT as u64)
            && let [Some(a), Some(b)] = bytes.map(decode)
        {
            ([a, b], "Text")
        } else {
            let label = if sizes.iter().any(|&n| n > HEX_LIMIT as u64) {
                "Hex · first 64 KiB only"
            } else {
                "Hex · byte offsets"
            };
            (bytes.map(hex), label)
        };
        let lines = text
            .each_ref()
            .map(|s| s.split_inclusive('\n').collect::<Vec<_>>());
        let diff = TextDiff::configure()
            .timeout(Duration::from_secs(2))
            .diff_slices(&lines[0], &lines[1]);
        let mut rows: Vec<Row> = vec![];
        let mut changes = vec![];
        for op in diff.ops() {
            let (kind, left, right) = op.as_tag_tuple();
            let changed = kind != DiffTag::Equal;
            if changed && rows.last().is_none_or(|row| !row.changed) {
                changes.push(rows.len());
            }
            for offset in 0..left.len().max(right.len()) {
                let pair = [0, 1].map(|side| {
                    let range = [&left, &right][side];
                    let index = range.start + offset;
                    (index < range.end).then(|| (index, parts(lines[side][index])))
                });
                let show_ending = matches!(pair,[Some((_,(_,a))),Some((_,(_,b)))] if a!=b);
                let mut cells = pair.map(|cell| {
                    cell.map(|(index, (raw, ending))| {
                        let mut text = raw.replace('\t', "    ").replace('\r', "␍");
                        if show_ending {
                            write!(text, " ‹{ending}›").unwrap();
                        }
                        Line {
                            number: index + 1,
                            text,
                            highlight: 0..0,
                        }
                    })
                });
                if changed && let [Some(a), Some(b)] = &mut cells {
                    let prefix = a
                        .text
                        .chars()
                        .zip(b.text.chars())
                        .take_while(|(a, b)| a == b)
                        .count();
                    let left = a.text.chars().count();
                    let right = b.text.chars().count();
                    let suffix = a
                        .text
                        .chars()
                        .rev()
                        .zip(b.text.chars().rev())
                        .take(left.min(right) - prefix)
                        .take_while(|(a, b)| a == b)
                        .count();
                    a.highlight = prefix..left - suffix;
                    b.highlight = prefix..right - suffix;
                }
                rows.push(Row { changed, cells });
            }
        }
        Self {
            label,
            rows,
            changes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_pages_keep_unicode_changes_aligned_in_winui() {
        let prefix = "ä".repeat(200);
        let a = format!("{prefix}😄🍇!");
        let b = format!("{prefix}😄ö!");
        let view = TextView::from_bytes(
            [a.as_bytes(), b.as_bytes()],
            [a.len() as u64, b.len() as u64],
        );
        assert_eq!(view.columns(), 203);
        assert_eq!(view.page(0, 0)[0]["cells"][0]["length"], 0);
        let page = view.page(0, 200);
        assert_eq!(page[0]["cells"][0]["start"], 2);
        assert_eq!(page[0]["cells"][0]["length"], 2);
        assert_eq!(page[0]["cells"][1]["length"], 1);
        assert_eq!(page[0]["cells"][1]["text"], "😄ö!");
    }

    #[test]
    fn previews_align_utf16_and_binary_without_masking_endings() {
        let view = TextView::from_bytes([&[0xff, 0xfe, b'x', 0], b"x\n"], [4, 2]);
        assert_eq!(view.changes, [0]);
        assert!(
            view.rows[0].cells[0]
                .as_ref()
                .unwrap()
                .text
                .ends_with("‹EOF›")
        );
        let binary = TextView::from_bytes([&[0, 1], &[0, 2]], [2, 2]);
        assert!(
            binary.rows[0].cells[1]
                .as_ref()
                .unwrap()
                .text
                .contains("00 02")
        );
    }
}
