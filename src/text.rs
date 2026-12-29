use anyhow::{Result, ensure};
use pulse_ui::{
    Palette,
    egui::{self, *},
};
use similar::{DiffTag, TextDiff};
use std::{fmt::Write, ops::Range, time::Duration};

pub const TEXT_LIMIT: usize = 4 * 1024 * 1024;
pub const HEX_LIMIT: usize = 64 * 1024;
const LINE_LIMIT: usize = 100_000;
const HEIGHT: f32 = 25.;
const GUTTER: f32 = 64.;

pub fn decode(bytes: &[u8]) -> Option<String> {
    let text = if bytes.starts_with(&[255, 254]) || bytes.starts_with(&[254, 255]) {
        let (units, rest) = bytes[2..].as_chunks::<2>();
        if !rest.is_empty() {
            return None;
        }
        let convert = if bytes[0] == 255 {
            u16::from_le_bytes
        } else {
            u16::from_be_bytes
        };
        String::from_utf16(&units.iter().copied().map(convert).collect::<Vec<_>>()).ok()?
    } else {
        std::str::from_utf8(bytes.strip_prefix(&[239, 187, 191]).unwrap_or(bytes))
            .ok()?
            .to_owned()
    };
    (!text.chars().any(|c| c.is_control() && !c.is_whitespace())).then_some(text)
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::new();
    for (i, block) in bytes[..bytes.len().min(HEX_LIMIT)].chunks(16).enumerate() {
        write!(out, "{:08X}  ", i * 16).unwrap();
        for b in block {
            write!(out, "{b:02X} ").unwrap();
        }
        out.push('\n');
    }
    out
}

struct Line {
    number: usize,
    value: String,
    highlight: Range<usize>,
}

struct Row {
    cells: [Option<Line>; 2],
    changed: bool,
}

pub struct TextView {
    label: String,
    rows: Vec<Row>,
    starts: Vec<usize>,
    current: usize,
    jump: bool,
    longest: usize,
    column: usize,
}

fn ending(line: &str) -> &'static str {
    if line.ends_with("\r\n") {
        "CRLF"
    } else if line.ends_with('\n') {
        "LF"
    } else {
        "EOF"
    }
}

fn split_row(values: [Option<(usize, &str)>; 2], changed: bool) -> Row {
    let show_ending = matches!(values, [Some((_, a)), Some((_, b))] if ending(a) != ending(b));
    let mut cells = values.map(|line| {
        line.map(|(number, raw)| {
            let trimmed = raw
                .strip_suffix("\r\n")
                .or_else(|| raw.strip_suffix('\n'))
                .unwrap_or(raw);
            let mut value = trimmed.replace('\r', "␍").replace('\t', "    ");
            if show_ending {
                value.push_str(&format!("  ‹{}›", ending(raw)));
            }
            Line {
                number,
                value,
                highlight: 0..0,
            }
        })
    });
    if changed && let [Some(a), Some(b)] = &mut cells {
        let prefix = a
            .value
            .chars()
            .zip(b.value.chars())
            .take_while(|(a, b)| a == b)
            .count();
        let left = a.value.chars().count();
        let right = b.value.chars().count();
        let suffix = a
            .value
            .chars()
            .rev()
            .zip(b.value.chars().rev())
            .take(left.min(right) - prefix)
            .take_while(|(a, b)| a == b)
            .count();
        a.highlight = prefix..left - suffix;
        b.highlight = prefix..right - suffix;
    }
    Row { cells, changed }
}

impl TextView {
    pub fn from_bytes(bytes: [&[u8]; 2], sizes: [u64; 2]) -> Self {
        if sizes.iter().all(|&s| s <= TEXT_LIMIT as u64)
            && let [Some(left), Some(right)] = bytes.map(decode)
            && let Ok(view) = Self::new([left, right], "Text".into())
        {
            return view;
        }
        let label = if sizes.iter().any(|&s| s > HEX_LIMIT as u64) {
            "Hex preview · first 64 KiB only"
        } else {
            "Hex · byte offsets"
        };
        Self::new(bytes.map(hex), label.into()).expect("bounded hex preview")
    }

    pub fn new(text: [String; 2], label: String) -> Result<Self> {
        let lines = text.each_ref().map(|s| {
            s.split_inclusive('\n')
                .take(LINE_LIMIT + 1)
                .collect::<Vec<_>>()
        });
        ensure!(
            lines.iter().all(|v| v.len() <= LINE_LIMIT),
            "Too many lines for a text preview."
        );
        let diff = TextDiff::configure()
            .timeout(Duration::from_secs(2))
            .diff_slices(&lines[0], &lines[1]);
        let mut starts = Vec::new();
        let mut rows = Vec::<Row>::new();
        let mut longest = 0;
        for op in diff.ops() {
            let (kind, a, b) = op.as_tag_tuple();
            let changed = kind != DiffTag::Equal;
            if changed && rows.last().is_none_or(|row| !row.changed) {
                starts.push(rows.len());
            }
            for i in 0..a.len().max(b.len()) {
                let get = |side: usize, range: &Range<usize>| {
                    (i < range.len()).then(|| (range.start + i + 1, lines[side][range.start + i]))
                };
                let row = split_row([get(0, &a), get(1, &b)], changed);
                for cell in row.cells.iter().flatten() {
                    longest = longest.max(cell.value.chars().count());
                }
                rows.push(row);
            }
        }
        Ok(Self {
            label,
            rows,
            starts,
            current: 0,
            jump: true,
            longest,
            column: 0,
        })
    }

    pub fn show(&mut self, ui: &mut Ui, t: Palette) {
        let visible = ((ui.available_width() * 0.5 - GUTTER - 16.) / 8.5).max(1.) as usize;
        ui.horizontal_wrapped(|ui| {
            self.jump |= navigation(ui, t, &mut self.current, self.starts.len(), "block");
            ui.label(pulse_ui::small(t, &self.label));
            if self.longest > visible {
                ui.add(Slider::new(&mut self.column, 0..=self.longest - visible).text("column"));
            } else {
                self.column = 0;
            }
        });
        if self.rows.is_empty() {
            ui.label(pulse_ui::small(t, "No content in either pane."));
            return;
        }
        let active = self.starts.get(self.current).copied();
        let mut scroll = ScrollArea::vertical()
            .id_salt("text-lines")
            .auto_shrink([false, false]);
        if std::mem::take(&mut self.jump) {
            let row = active.unwrap_or_default();
            scroll = scroll.vertical_scroll_offset(row.saturating_sub(3) as f32 * HEIGHT);
        }
        ui.spacing_mut().item_spacing.y = 0.;
        scroll.show_rows(ui, HEIGHT, self.rows.len(), |ui, range| {
            for index in range {
                let row = &self.rows[index];
                let (r, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::click());
                for (side, cell) in row.cells.iter().enumerate() {
                    let half = r.width() * 0.5;
                    let rect = Rect::from_min_size(
                        r.min + vec2(half * side as f32, 0.),
                        vec2(half - 1., HEIGHT),
                    );
                    let tint = [t.danger, t.series[0]][side];
                    let fill = if row.changed && cell.is_some() {
                        t.panel.lerp_to_gamma(tint, 0.14)
                    } else if cell.is_none() {
                        t.base
                    } else if response.hovered() {
                        t.surface
                    } else {
                        t.panel
                    };
                    ui.painter().rect_filled(rect, 0, fill);
                    if let Some(line) = cell {
                        ui.painter().text(
                            pos2(rect.left() + GUTTER - 10., rect.center().y),
                            Align2::RIGHT_CENTER,
                            line.number,
                            FontId::monospace(12.),
                            if row.changed { tint } else { t.sub },
                        );
                        let mut text_rect = rect;
                        text_rect.min.x += GUTTER;
                        paint_line(ui, t, line, self.column, text_rect, tint);
                    }
                }
                if Some(index) == active {
                    ui.painter().rect_stroke(
                        r,
                        0,
                        Stroke::new(1_f32, t.accent),
                        StrokeKind::Inside,
                    );
                }
                response.context_menu(|ui| {
                    for (side, cell) in row.cells.iter().enumerate() {
                        if let Some(line) = cell
                            && ui
                                .button(["Copy left line", "Copy right line"][side])
                                .clicked()
                        {
                            ui.ctx().copy_text(line.value.clone());
                            ui.close();
                        }
                    }
                });
            }
        });
    }
}

fn paint_line(ui: &Ui, t: Palette, line: &Line, column: usize, rect: Rect, tint: Color32) {
    let chars = (rect.width() / 6.).max(1.) as usize + 2;
    let mut job = egui::text::LayoutJob::default();
    let mut visible = line.value.chars().skip(column).take(chars);
    let before = line.highlight.start.saturating_sub(column);
    let marked = line.highlight.end.saturating_sub(column + before);
    for (len, highlight) in [(before, false), (marked, true), (chars, false)] {
        let part: String = visible.by_ref().take(len).collect();
        if !part.is_empty() {
            job.append(
                &part,
                0.,
                TextFormat {
                    font_id: FontId::monospace(14.),
                    color: t.ink,
                    background: if highlight {
                        t.panel.lerp_to_gamma(tint, 0.36)
                    } else {
                        Color32::TRANSPARENT
                    },
                    ..Default::default()
                },
            );
        }
    }
    let text = ui.painter().layout_job(job);
    let pos = pos2(rect.left(), rect.center().y - text.size().y * 0.5);
    ui.painter().with_clip_rect(rect).galley(pos, text, t.ink);
}

pub fn navigation(ui: &mut Ui, t: Palette, current: &mut usize, total: usize, name: &str) -> bool {
    if total == 0 {
        ui.label(pulse_ui::small(t, "No visible differences"));
        return false;
    }
    let previous = pulse_ui::glyph_button(ui, "\u{e70e}", "Previous change  (Shift+F7)").clicked()
        || ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::F7));
    let next = pulse_ui::glyph_button(ui, "\u{e70d}", "Next change  (F7)").clicked()
        || ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F7));
    if previous {
        *current = (*current + total - 1) % total;
    } else if next {
        *current = (*current + 1) % total;
    }
    pulse_ui::badge(
        ui,
        t,
        &format!(
            "{} / {total} {name}{}",
            *current + 1,
            if total == 1 { "" } else { "s" }
        ),
    );
    previous || next
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligns_insertions_and_highlights_a_later_unicode_change() {
        let diff = TextView::new(
            ["a\nb\néat\n".into(), "a\nadd\nb\néit\n".into()],
            String::new(),
        )
        .unwrap();
        assert_eq!(diff.starts, [1, 3]);
        assert!(diff.rows[1].cells[0].is_none());
        assert_eq!(diff.rows[2].cells[0].as_ref().unwrap().number, 2);
        assert_eq!(diff.rows[3].cells[1].as_ref().unwrap().highlight, 1..2);
    }

    #[test]
    fn decodes_utf16_and_does_not_hide_endings_or_binary_data() {
        assert_eq!(decode(&[254, 255, 0, 65]).as_deref(), Some("A"));
        let diff = TextView::from_bytes([b"line\r\n", b"line"], [6, 4]);
        assert_eq!(diff.starts, [0]);
        assert!(
            diff.rows[0].cells[0]
                .as_ref()
                .unwrap()
                .value
                .ends_with("‹CRLF›")
        );
        let binary = TextView::from_bytes([&[0, 1], &[0, 2]], [2, 2]);
        assert!(
            binary.rows[0].cells[1]
                .as_ref()
                .unwrap()
                .value
                .contains("00 02")
        );
    }
}
