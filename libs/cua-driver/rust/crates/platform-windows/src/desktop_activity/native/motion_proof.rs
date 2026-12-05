// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Synthetic contact sheets of the native renderer's geometry, timing and paint.
//! No display, capture APIs, input injection, user settings or real windows are used.

use super::list::Frame;
use super::motion::REVEAL_MS;
use super::paint::Thumbnail;
use super::*;
use crate::overlay::fade_hud_channel;
use std::sync::Arc;
use tiny_skia::PixmapPaint;

const TIMES: [u64; 5] = [0, 24, 56, 104, REVEAL_MS];
const FADE_TIMES: [u64; 5] = [0, 80, 160, 280, FADE_MS];
const DRAG_DELTAS: [(i32, i32); 5] = [(0, 0), (-17, -10), (-45, -35), (-65, -15), (-65, -15)];

fn fixture() -> Row {
    Row {
        name: "Atlas".into(),
        pid: Some(4120),
        intent: "Review the quarterly notes".into(),
        title: "Quarterly notes — Editor".into(),
        app: "Editor".into(),
        action: "Read · Observed".into(),
        detail: String::new(),
        age: Some(2),
        state: State::Working,
        accent: [85, 172, 246, 255],
        shared: false,
    }
}

fn thumbnail() -> Arc<Pixmap> {
    let mut image = Pixmap::new(192, 108).unwrap();
    fill(&mut image, 0, 0, 192, 108, [235, 243, 254, 255]);
    fill(&mut image, 0, 0, 192, 23, [66, 104, 162, 255]);
    line(&mut image, "Synthetic document", 9, 4, 174, 13, [255; 4]);
    for (i, title) in ["Overview", "Review notes", "Desktop evidence"]
        .into_iter()
        .enumerate()
    {
        let y = 27 + i as i32 * 25;
        fill(&mut image, 6, y, 180, 22, [204, 223, 249, 255]);
        line(&mut image, title, 13, y + 3, 168, 12, [37, 58, 84, 255]);
    }
    Arc::new(image)
}

struct Scheme {
    name: &'static str,
    background: [u8; 4],
    paper: [u8; 4],
    ink: [u8; 4],
    rule: [u8; 4],
}

struct Sheet<'a> {
    pixmap: Pixmap,
    scheme: &'a Scheme,
    width: i32,
    height: i32,
    scale: u32,
}

impl<'a> Sheet<'a> {
    fn new(scheme: &'a Scheme, scale: u32, title: &str, lanes: i32, tile_width: i32) -> Self {
        let width = scaled(tile_width, scale);
        let height = scaled(330, scale);
        let mut pixmap = Pixmap::new((width * 5 + 6) as u32, (height * lanes + 42) as u32).unwrap();
        fill(
            &mut pixmap,
            0,
            0,
            width * 5 + 6,
            height * lanes + 42,
            scheme.background,
        );
        line(
            &mut pixmap,
            &format!("{title} · {} background · {scale}% DPI", scheme.name),
            12,
            8,
            width * 5 - 24,
            20,
            scheme.ink,
        );
        Self {
            pixmap,
            scheme,
            width,
            height,
            scale,
        }
    }

    fn tile(&mut self, lane: i32, index: usize, title: &str) -> ActivityRect {
        let x = index as i32 * self.width + 3;
        let y = lane * self.height + 38;
        let w = self.width - 6;
        let h = self.height - 30;
        let scheme = self.scheme;
        line(
            &mut self.pixmap,
            title,
            x + 7,
            y + 1,
            w - 14,
            14,
            scheme.ink,
        );
        let y = y + 23;
        fill(&mut self.pixmap, x, y, w, h, scheme.paper);
        let s = |n| scaled(n, self.scale);
        for (i, offset) in (s(25)..h - s(10)).step_by(s(17) as usize).enumerate() {
            fill(
                &mut self.pixmap,
                x + s(12),
                y + offset,
                w - s(24),
                1,
                scheme.rule,
            );
            if i % 3 == 1 {
                line(
                    &mut self.pixmap,
                    "Quarterly notes  /  Build log  /  Review workspace",
                    x + s(13),
                    y + offset + s(2),
                    w - s(26),
                    s(10),
                    scheme.ink,
                );
            }
        }
        rect(x, y, w, h).unwrap()
    }

    fn paint<T>(
        &mut self,
        tile: ActivityRect,
        view: View,
        value: &T,
        render: fn(&mut Pixmap, &T),
    ) -> Pixmap {
        let b = view.bounds;
        let mut full = Pixmap::new(b.width, view.backing_height).unwrap();
        render(&mut full, value);
        let stride = b.width as usize * 4;
        let start = view.source_y as usize * stride;
        let mut visible = Pixmap::new(b.width, b.height).unwrap();
        visible
            .data_mut()
            .copy_from_slice(&full.data()[start..start + b.height as usize * stride]);
        if let Some((header, opacity)) = view.body {
            let start = (header - view.source_y).max(0) as usize * stride;
            for channel in &mut visible.data_mut()[start..] {
                *channel = fade_hud_channel(*channel, opacity);
            }
        }
        self.pixmap.draw_pixmap(
            tile.x + b.x,
            tile.y + b.y,
            visible.as_ref(),
            &PixmapPaint {
                opacity: f32::from(view.opacity) / 255.0,
                ..PixmapPaint::default()
            },
            Transform::identity(),
            None,
        );
        visible
    }

    fn save(&self, evidence: &Path, kind: &str) {
        if evidence.is_dir() {
            image::save_buffer(
                evidence.join(format!(
                    "desktop-activity-motion-{kind}-{}-{}.png",
                    self.scheme.name, self.scale
                )),
                self.pixmap.data(),
                self.pixmap.width(),
                self.pixmap.height(),
                image::ColorType::Rgba8,
            )
            .unwrap();
        }
    }
}

fn paint_card_motion(scheme: &Scheme, scale: u32, evidence: &Path) {
    let mut sheet = Sheet::new(scheme, scale, "Protected cursor and card motion", 5, 384);
    let preview = thumbnail();
    let s = |n| scaled(n, scale);
    for lane in 0..5 {
        let mut reveal = Reveal::default();
        let close = lane == 2;
        reveal.snap(close);
        let mut previous = if close { u32::MAX } else { 0 };
        let mut previous_thumbnail = u8::MAX;
        let mark = PersistentMark {
            from: (s(35), s(35)),
            to: (s(218), s(185)),
            ..Default::default()
        };
        let times = if lane == 3 { FADE_TIMES } else { TIMES };
        for (index, now) in times.into_iter().enumerate() {
            let title = [
                "Card opens down",
                "Card opens up",
                "Card closes",
                "Inactive fade",
                "Cursor glide",
            ][lane as usize];
            let tile = sheet.tile(lane, index, &format!("{title} · {now} ms"));
            let work = rect(0, 0, tile.width as i32, tile.height as i32).unwrap();
            let area = CursorArea {
                bounds: work,
                scale,
            };
            let mut row = fixture();
            let opacity = if lane == 3 && now > 0 {
                row.state = State::Inactive;
                row.age = Some(42);
                let (opacity, animating) = cursor_fade(INACTIVE_MS + now, true, false);
                assert_eq!(animating, now < FADE_MS);
                opacity
            } else {
                255
            };
            let position = match lane {
                1 => (s(18), work.height as i32 - s(32)),
                4 => mark.position(now),
                _ => (s(18), s(10)),
            };
            let detail = if row.state == State::Inactive {
                "Inactive"
            } else {
                ""
            };
            let (glyph_bounds, glyph) = CursorGlyph::layout_on(
                position,
                &row.name,
                detail.into(),
                row.accent,
                opacity,
                Some((!close && lane != 4, false)),
                area,
            )
            .unwrap();
            let (x, y, w) = glyph.label;
            let label = rect(glyph_bounds.x + x, glyph_bounds.y + y, w, s(24)).unwrap();
            if lane != 4 {
                let (full, card) = Card::layout(
                    label,
                    work,
                    scale,
                    row,
                    opacity,
                    Some(Thumbnail::Ready(preview.clone())),
                )
                .unwrap();
                let amount = if lane == 3 {
                    1.0
                } else {
                    reveal.sample(!close, now, false)
                };
                let view = card.view(full, label, amount);
                let height = view.map_or(0, |view| view.bounds.height);
                if lane < 3 {
                    if index == 0 {
                        assert_eq!(height, if close { full.height } else { 0 });
                    } else if index == 4 {
                        assert_eq!(height, if close { 0 } else { full.height });
                    } else {
                        assert!(height > 0 && height < full.height);
                        assert_eq!(
                            height.cmp(&previous),
                            if close {
                                std::cmp::Ordering::Less
                            } else {
                                std::cmp::Ordering::Greater
                            }
                        );
                    }
                    previous = height;
                }
                if let Some(view) = view {
                    assert!(work.contains(view.bounds));
                    if lane == 1 {
                        assert_eq!(view.bounds.y + view.bounds.height as i32, label.y + s(1));
                    } else {
                        assert_eq!(view.bounds.y, label.y + label.height as i32 - s(1));
                    }
                    assert_eq!(view.backing_height, full.height);
                    let surface = sheet.paint(tile, view, &card, Card::paint);
                    if lane == 3 {
                        let blue = surface
                            .pixel(full.width / 2, full.height - s(22) as u32)
                            .unwrap()
                            .blue();
                        assert!(blue < previous_thumbnail, "thumbnail quiets progressively");
                        previous_thumbnail = blue;
                    }
                }
            } else if index == 0 || index == 4 {
                assert_eq!(position, if index == 0 { mark.from } else { mark.to });
            } else {
                assert!(position.0 > mark.from.0 && position.0 < mark.to.0);
            }
            sheet.paint(tile, View::full(glyph_bounds), &glyph, CursorGlyph::paint);
        }
    }
    sheet.save(evidence, "card");
}

fn press(place: &mut ListPlace, view: View, list: &List, local: (i32, i32), down: bool) {
    place.press(
        interaction::Press {
            hwnd: HWND::default(),
            local,
            screen: (view.bounds.x + local.0, view.bounds.y + local.1),
            down,
        },
        view.bounds,
        list,
    );
}

fn paint_list_motion(scheme: &Scheme, scale: u32, evidence: &Path) {
    let mut sheet = Sheet::new(scheme, scale, "Protected list motion", 3, 460);
    let work = rect(0, 0, sheet.width - 6, sheet.height - 30).unwrap();
    let monitor = Monitor {
        scale,
        work,
        screen: work,
        name: "Synthetic".into(),
    };
    let rows = || {
        vec![
            fixture(),
            Row {
                name: "Beacon".into(),
                state: State::Inactive,
                ..fixture()
            },
        ]
    };
    for lane in 0..3 {
        let mut state = Placement::default();
        state.collapsed = lane == 1;
        let mut place = ListPlace::new(state);
        let now = 400;
        let run = |place: &mut ListPlace, elapsed, pointer, down, reduced| {
            place
                .layout_on(
                    &monitor,
                    rows(),
                    Frame {
                        now: now + elapsed,
                        controls: true,
                        reduced,
                        pointer,
                        button_down: down,
                        hover: None,
                    },
                )
                .unwrap()
        };
        let (initial, list, _) = run(&mut place, 0, None, false, false);
        let header = list.header(initial.bounds.width as i32).height;
        let local = if lane == 2 {
            (scaled(34, scale), scaled(19, scale))
        } else {
            let toggle = list.toggle(initial.bounds.width as i32).unwrap();
            (
                toggle.x + toggle.width as i32 / 2,
                toggle.y + toggle.height as i32 / 2,
            )
        };
        press(&mut place, initial, &list, local, true);
        if lane != 2 {
            press(&mut place, initial, &list, local, false);
        }
        let mut previous = initial.bounds.height;
        for (index, elapsed) in TIMES.into_iter().enumerate() {
            let label = ["List collapses", "List expands", "Drag follows pointer"][lane as usize];
            let tile = sheet.tile(lane, index, &format!("{label} · {elapsed} ms"));
            let (dx, dy) = DRAG_DELTAS[index];
            let pointer = (lane == 2).then_some((
                initial.bounds.x + local.0 + dx,
                initial.bounds.y + local.1 + dy,
            ));
            let (view, content, save) =
                run(&mut place, elapsed, pointer, lane == 2 && index < 3, false);
            assert!(work.contains(view.bounds));
            if lane == 2 {
                assert_eq!(
                    (view.bounds.x, view.bounds.y),
                    (initial.bounds.x + dx, initial.bounds.y + dy),
                    "drag tracks the pointer on both axes with no movement after release"
                );
                assert_eq!(content.feedback == Feedback::Drag, index < 3);
                assert_eq!(save, index == 3);
            } else {
                if index == 0 {
                    assert_eq!(view.bounds.height, previous);
                } else if lane == 0 {
                    assert!(view.bounds.height < previous);
                } else {
                    assert!(view.bounds.height > previous);
                }
                assert_eq!(place.animating(now + elapsed), index < 4);
                assert_eq!(save, index == 4);
                assert_eq!(
                    view.bounds.height == header,
                    (lane == 0 && index == 4) || (lane == 1 && index == 0)
                );
                previous = view.bounds.height;
            }
            sheet.paint(tile, view, &content, List::paint);
        }
        if lane == 1 {
            let (open, list, _) = run(&mut place, REVEAL_MS + 10, None, false, true);
            press(&mut place, open, &list, local, true);
            press(&mut place, open, &list, local, false);
            let (closed, _, _) = run(&mut place, REVEAL_MS + 11, None, false, true);
            assert_eq!(
                closed.bounds.height, header,
                "reduced motion snaps the list"
            );
            assert!(!place.animating(now + REVEAL_MS + 11));
        }
    }
    sheet.save(evidence, "list");
}

#[test]
fn protected_hud_motion_proof() {
    let evidence = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../build-evidence");
    for scheme in [
        Scheme {
            name: "light",
            background: [218, 228, 242, 255],
            paper: [244, 249, 255, 255],
            ink: [39, 67, 112, 255],
            rule: [167, 193, 221, 255],
        },
        Scheme {
            name: "dark",
            background: [12, 20, 33, 255],
            paper: [34, 47, 67, 255],
            ink: [217, 231, 251, 255],
            rule: [91, 124, 166, 255],
        },
    ] {
        for scale in [100, 150] {
            paint_card_motion(&scheme, scale, &evidence);
            paint_list_motion(&scheme, scale, &evidence);
        }
    }
}

#[test]
fn card_reversal_and_reduced_motion() {
    let mut reveal = Reveal::default();
    assert_eq!(reveal.sample(true, 400, false), 0.0);
    let half = reveal.sample(true, 440, false);
    assert!(
        half > 40.0 / REVEAL_MS as f64,
        "ease out, not a linear resize"
    );
    assert_eq!(
        reveal.sample(false, 440, false),
        half,
        "no jump on reversal"
    );
    assert!(reveal.sample(false, 460, false) < half);
    assert_eq!(reveal.sample(false, 440 + REVEAL_MS, false), 0.0);
    assert!(!reveal.animating(440 + REVEAL_MS));
    assert_eq!(reveal.sample(true, 700, true), 1.0);
    assert_eq!(reveal.sample(false, 700, true), 0.0);
    assert_eq!(
        cursor_fade(INACTIVE_MS, true, true),
        (INACTIVE_OPACITY, false)
    );
}
