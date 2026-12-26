// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Synthetic contact sheets of the native renderer's geometry, timing and paint.
//! No display, capture APIs, input injection, user settings or real windows are used.

use super::list::Frame;
use super::motion::{RevealFrame, REVEAL_MS};
use super::paint::Thumbnail;
use super::*;
use std::sync::Arc;
use tiny_skia::PixmapPaint;

const TIMES: [u64; 5] = [0, 24, 56, 104, REVEAL_MS];
const DRAG_DELTAS: [(i32, i32); 5] = [(0, 0), (-17, -10), (-45, -35), (-65, -15), (-65, -15)];

fn fixture() -> Row {
    Row {
        steps: Default::default(),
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
        let height = scaled(380, scale);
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

    fn paint<T>(&mut self, tile: ActivityRect, view: View, value: &T, raster: Raster<T>) -> Pixmap {
        let b = view.bounds;
        let mut full = Pixmap::new(b.width, view.backing_height).unwrap();
        match raster {
            Raster::Static(render) => render(&mut full, value),
            Raster::Frame(render) => {
                let mut foreground = Pixmap::new(b.width, view.backing_height).unwrap();
                let mut clip = Mask::new(b.width, view.backing_height).unwrap();
                render(&mut full, value, view, &mut foreground, &mut clip);
            }
        }
        let stride = b.width as usize * 4;
        let start = view.source_y as usize * stride;
        let mut visible = Pixmap::new(b.width, b.height).unwrap();
        visible
            .data_mut()
            .copy_from_slice(&full.data()[start..start + b.height as usize * stride]);
        self.pixmap.draw_pixmap(
            tile.x + b.x,
            tile.y + b.y,
            visible.as_ref(),
            &PixmapPaint::default(),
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

#[test]
fn tag_chevron_keeps_painted_tips_symmetric_through_the_flip() {
    const CENTER: u32 = 16;
    for scale in [100, 150] {
        let radius = scaled(4, scale);
        let terminal = |pixmap: &Pixmap, left: bool| {
            let (mut coverage, mut moment) = (0.0, 0.0);
            let edge = (radius - 1) as u32;
            for y in 0..pixmap.height() {
                for x in 0..pixmap.width() {
                    if (left && x <= CENTER - edge) || (!left && x >= CENTER + edge) {
                        let alpha = f64::from(pixmap.pixel(x, y).unwrap().alpha());
                        coverage += alpha;
                        moment += alpha * f64::from(y);
                    }
                }
            }
            assert!(coverage >= 128.0, "Both tips stay visible at {scale}%");
            moment / coverage
        };
        let render = |amount| {
            let mut glyph = Pixmap::new(2 * CENTER + 1, 2 * CENTER + 1).unwrap();
            paint::tag_chevron(
                &mut glyph,
                (CENTER as i32, CENTER as i32),
                radius,
                TagControl::new(amount, false).amount(),
                [255; 4],
            );
            glyph
        };
        let mut reveal = Reveal::default();
        reveal.sample(true, 0, false);
        for now in [24, 56] {
            let glyph = render(reveal.sample(true, now, false).amount);
            let left = terminal(&glyph, true);
            let right = terminal(&glyph, false);
            assert!(
                (left - right).abs() < 0.5,
                "Uneven tips at {now} ms / {scale}%"
            );
        }
        let flat = render(0.5);
        assert!((terminal(&flat, true) - f64::from(CENTER)).abs() < 0.5);
        assert!((terminal(&flat, false) - f64::from(CENTER)).abs() < 0.5);
        assert!(flat.pixel(CENTER, CENTER).unwrap().alpha() >= 128);

        for amount in [0.0, 1.0] {
            let mut original = Pixmap::new(2 * CENTER + 1, 2 * CENTER + 1).unwrap();
            paint::chevron_turn(
                &mut original,
                CENTER as i32,
                CENTER as i32,
                radius,
                amount,
                [255; 4],
            );
            assert_eq!(
                render(amount).data(),
                original.data(),
                "Static angle changed"
            );
        }
    }
}

fn paint_card_motion(scheme: &Scheme, scale: u32, evidence: &Path) {
    let mut sheet = Sheet::new(scheme, scale, "Protected cursor and card motion", 4, 384);
    let preview = thumbnail();
    let s = |n| scaled(n, scale);
    for lane in 0..4 {
        let mut reveal = Reveal::default();
        let close = lane == 2;
        reveal.snap(close);
        let mut previous = if close { u32::MAX } else { 0 };
        let mark = PersistentMark {
            from: (s(35), s(35)),
            to: (s(218), s(185)),
            ..Default::default()
        };
        for (index, now) in TIMES.into_iter().enumerate() {
            let title = [
                "Card opens down",
                "Card opens up",
                "Card closes",
                "Cursor glide",
            ][lane as usize];
            let tile = sheet.tile(lane, index, &format!("{title} · {now} ms"));
            let work = rect(0, 0, tile.width as i32, tile.height as i32).unwrap();
            let area = CursorArea {
                bounds: work,
                scale,
            };
            let row = fixture();
            let position = match lane {
                1 => (s(18), work.height as i32 - s(32)),
                3 => mark.position(now),
                _ => (s(18), s(10)),
            };
            let sample = reveal.sample(!close && lane != 3, now, false);
            let (glyph_bounds, glyph) = CursorGlyph::layout_on(position, row.accent, area);
            let (label, tag) = CursorTag::layout_on(
                position,
                &row.name,
                String::new(),
                row.accent,
                Some(TagControl::new(sample.amount, false)),
                area,
            )
            .unwrap();
            let tag_pixels = sheet.paint(
                tile,
                View::full(label),
                &tag,
                Raster::Static(CursorTag::paint),
            );
            assert_eq!(
                tag_pixels.pixel(s(8) as u32, s(20) as u32).unwrap().alpha(),
                255
            );
            if lane != 3 {
                let (full, card) = Card::layout(
                    label,
                    work,
                    scale,
                    row,
                    Some(Thumbnail::Ready(preview.clone())),
                )
                .unwrap();
                let view = card.view(full, sample);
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
                        assert_eq!(view.bounds.y + view.bounds.height as i32, label.y - s(6));
                    } else {
                        assert_eq!(view.bounds.y, label.y + label.height as i32 + s(6));
                    }
                    assert_eq!(view.backing_height, full.height);
                    let surface = sheet.paint(tile, view, &card, Raster::Frame(Card::paint_frame));
                    assert_eq!(
                        surface.pixel(0, 0).unwrap().alpha(),
                        0,
                        "Cropped card has rounded corners"
                    );
                    let center = surface.pixel(s(6) as u32, height / 2).unwrap();
                    match (close, index) {
                        (true, 2) => assert!(
                            (160..246).contains(&center.alpha()),
                            "Backing starts to fade as the card nears its tag"
                        ),
                        (true, 3) => {
                            assert!(
                                (1..=64).contains(&center.alpha()),
                                "The closing capsule must not remain dark"
                            );
                            assert!(
                                surface.pixels().iter().all(|pixel| pixel.alpha() < 80),
                                "The rim must fade with the backing and shadow"
                            );
                        }
                        _ => assert!(
                            (246..=248).contains(&center.alpha()),
                            "Card backing is dense even mid-reveal"
                        ),
                    }
                    if lane < 2 && index == 1 {
                        let accent = surface.pixel(s(14) as u32, s(14) as u32).unwrap();
                        assert!(
                            accent.blue() > center.blue() + 40,
                            "The title accent leads the card in either direction"
                        );
                    }
                    if lane < 2 && index == 4 {
                        let image_bottom = height - s(14) as u32;
                        let x = s(80) as u32;
                        assert_eq!(surface.pixel(x, image_bottom - 1).unwrap().alpha(), 255);
                        assert_eq!(surface.pixel(x, image_bottom).unwrap().alpha(), 247);
                    }
                }
            } else if index == 0 || index == 4 {
                assert_eq!(position, if index == 0 { mark.from } else { mark.to });
            } else {
                assert!(position.0 > mark.from.0 && position.0 < mark.to.0);
            }
            sheet.paint(
                tile,
                View::full(glyph_bounds),
                &glyph,
                Raster::Static(CursorGlyph::paint),
            );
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
        view,
        list,
    );
}

fn paint_list_motion(scheme: &Scheme, scale: u32, evidence: &Path) {
    let mut sheet = Sheet::new(scheme, scale, "Protected list motion", 5, 460);
    let work = rect(0, 0, sheet.width - 6, sheet.height - 30).unwrap();
    let monitor = Monitor {
        scale,
        work,
        screen: work,
        name: "Synthetic".into(),
    };
    let s = |n| scaled(n, scale);
    let rows = || {
        vec![
            fixture(),
            Row {
                name: "Beacon".into(),
                state: State::Ended,
                ..fixture()
            },
        ]
    };
    let run = |place: &mut ListPlace, now, pointer, down, reduced, hover| {
        place
            .layout_on(
                &monitor,
                rows(),
                Frame {
                    now,
                    controls: true,
                    reduced,
                    pointer,
                    button_down: down,
                    hover,
                },
            )
            .unwrap()
    };
    let anchor = |view: View| (view.bounds.x, view.bounds.y + view.header_offset());
    let local_center = |toggle: ActivityRect| {
        (
            toggle.x + toggle.width as i32 / 2,
            toggle.y + toggle.height as i32 / 2,
        )
    };
    for (side, above) in [true, false].into_iter().enumerate() {
        let mut state = Placement::default();
        if !above {
            let footprint = rect(s(45), s(45), List::width(scale, work.width), s(53)).unwrap();
            state.remember(&monitor, footprint);
        }
        let mut place = ListPlace::new(state);
        let (mut current, mut content, _) = run(&mut place, 0, None, false, false, None);
        let initial_anchor = anchor(current);
        let header = content.header(current.bounds.width as i32).height;
        let toggle = content.toggle(current.bounds.width as i32).unwrap();
        assert_eq!(
            toggle.x + toggle.width as i32,
            current.bounds.width as i32 - s(8),
            "Toggle and row cards share a right edge"
        );
        let local = local_center(toggle);
        for (index, opening) in [false, true].into_iter().enumerate() {
            let at = (local.0, local.1 + current.header_offset());
            assert_eq!(
                (current.bounds.x + at.0, current.bounds.y + at.1),
                (initial_anchor.0 + local.0, initial_anchor.1 + local.1),
                "Both directions start beneath the same physical mouse point"
            );
            let now = 400 + index as u64 * 400;
            press(&mut place, current, &content, at, true);
            let (_, pressed, _) = run(&mut place, now - 1, None, true, false, Some(local));
            assert_eq!(pressed.feedback, Feedback::TogglePressed);
            press(&mut place, current, &content, at, false);
            let mut previous = current.bounds.height;
            for (frame, elapsed) in TIMES.into_iter().enumerate() {
                let name = match (above, opening) {
                    (true, false) => "Bottom anchor collapses",
                    (true, true) => "Bottom anchor expands",
                    (false, false) => "Top anchor collapses",
                    (false, true) => "Top anchor expands",
                };
                let tile = sheet.tile(
                    (2 * side + index) as i32,
                    frame,
                    &format!("{name} · {elapsed} ms"),
                );
                let (view, list, save) =
                    run(&mut place, now + elapsed, None, false, false, Some(local));
                assert!(work.contains(view.bounds));
                assert_eq!(anchor(view), initial_anchor, "Header and toggle never move");
                assert_eq!(list.feedback, Feedback::Toggle);
                assert_eq!(view.header_y > 0, above);
                assert_eq!(view.backing_height, current.backing_height);
                assert_eq!(
                    view.bounds.height == header,
                    if opening { frame == 0 } else { frame == 4 }
                );
                assert_eq!(place.animating(now + elapsed), frame < 4);
                assert_eq!(save, frame == 0);
                if frame == 0 {
                    assert_eq!(view.bounds.height, previous);
                } else if opening {
                    assert!(view.bounds.height > previous);
                } else {
                    assert!(view.bounds.height < previous);
                }
                previous = view.bounds.height;
                let image = sheet.paint(tile, view, &list, Raster::Frame(List::paint_frame));
                assert_eq!(
                    image.pixel(0, 0).unwrap().alpha(),
                    0,
                    "Cropped list has rounded corners"
                );
                let header_y = view.header_offset() as u32 + s(32) as u32;
                assert_eq!(image.pixel(s(6) as u32, header_y).unwrap().alpha(), 242);
                if view.bounds.height > header + s(20) as u32 {
                    let y = if above {
                        s(12) as u32
                    } else {
                        header + s(12) as u32
                    };
                    assert_eq!(
                        image.pixel(s(6) as u32, y).unwrap().alpha(),
                        247,
                        "List backing retains contrast as the foreground fades"
                    );
                }
                current = view;
                content = list;
            }
        }
        let at = (local.0, local.1 + current.header_offset());
        press(&mut place, current, &content, at, true);
        press(&mut place, current, &content, at, false);
        let (closed, _, _) = run(&mut place, 1200, None, false, true, Some(local));
        assert_eq!(anchor(closed), initial_anchor);
        assert_eq!(
            closed.bounds.height, header,
            "Reduced motion snaps the list"
        );
        assert!(!place.animating(1200));
    }

    let mut state = Placement::default();
    let footprint = rect(s(80), s(80), List::width(scale, work.width), s(53)).unwrap();
    state.remember(&monitor, footprint);
    let mut place = ListPlace::new(state);
    let (initial, content, _) = run(&mut place, 0, None, false, false, None);
    let origin = anchor(initial);
    let local = (s(34), s(19));
    press(
        &mut place,
        initial,
        &content,
        (local.0, local.1 + initial.header_offset()),
        true,
    );
    for (frame, (dx, dy)) in DRAG_DELTAS.into_iter().enumerate() {
        let elapsed = TIMES[frame];
        let tile = sheet.tile(4, frame, &format!("Drag follows pointer · {elapsed} ms"));
        let pointer = Some((origin.0 + local.0 + dx, origin.1 + local.1 + dy));
        let (view, content, save) = run(&mut place, 400 + elapsed, pointer, frame < 3, false, None);
        assert_eq!(anchor(view), (origin.0 + dx, origin.1 + dy));
        assert_eq!(
            content.feedback,
            if frame < 3 {
                Feedback::Drag
            } else {
                Feedback::Rest
            }
        );
        assert_eq!(save, frame == 3);
        sheet.paint(tile, view, &content, Raster::Frame(List::paint_frame));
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
fn a_row_click_counts_when_the_button_reads_up_before_its_up_event() {
    let work = rect(0, 0, 1920, 1040).unwrap();
    let monitor = Monitor {
        scale: 100,
        work,
        screen: work,
        name: "Synthetic".into(),
    };
    let mut place = ListPlace::new(Placement::default());
    let run = |place: &mut ListPlace, now| {
        let row = Row {
            steps: super::paint::Steps {
                row: "atlas".into(),
                list: vec![("Click \"Save\"".into(), "Done")],
                ..Default::default()
            },
            ..fixture()
        };
        let frame = Frame {
            now,
            controls: true,
            reduced: true,
            pointer: None,
            button_down: false,
            hover: None,
        };
        place.layout_on(&monitor, vec![row], frame).unwrap()
    };
    let (view, content, _) = run(&mut place, 0);
    let width = view.bounds.width as i32;
    let y = (-2000..2000)
        .find(|y| content.row_at(width, view.header_y > 0, (10, *y)).is_some())
        .unwrap();
    let at = (10, y + view.header_offset());
    press(&mut place, view, &content, at, true);
    let (view, content, _) = run(&mut place, 100);
    press(&mut place, view, &content, at, false);
    let (_, content, _) = run(&mut place, 200);
    assert!(content.rows[0].steps.open);
}

#[test]
fn reduced_motion_jumps_the_cursor() {
    let mut cursor = super::PersistentMark::default();
    cursor.aim(1, (0, 0), 1_000, false);
    cursor.aim(1, (400, 300), 1_000, false);
    assert_ne!(cursor.position(1_001), (400, 300));
    cursor.aim(1, (800, 100), 2_000, true);
    assert_eq!(cursor.position(2_000), (800, 100));
}

#[test]
fn card_reversal_and_reduced_motion() {
    let mut reveal = Reveal::default();
    assert!(reveal.sample(true, 400, false) == RevealFrame::default());
    let half = reveal.sample(true, 440, false);
    assert!(
        half.amount > 40.0 / REVEAL_MS as f64,
        "Ease out, not a linear resize"
    );
    assert!(
        half.content > half.amount,
        "Ink appears faster than the panel grows"
    );
    assert!(
        reveal.sample(false, 440, false) == half,
        "Reversal preserves all three curves"
    );
    assert!(reveal.sample(false, 460, false).amount < half.amount);
    let now = 440 + REVEAL_MS / 2;
    let closing = reveal.sample(false, now, false);
    assert!(closing.amount > 0.0 && closing.content == 0.0);
    assert!(
        reveal.sample(true, now, false) == closing,
        "Reopening an already faded card preserves all three curves"
    );
    let full = rect(0, 0, 310, 270).unwrap();
    let faded = View::card(full, false, closing).unwrap();
    let recovering = View::card(full, false, reveal.sample(true, now + 40, false)).unwrap();
    assert!(faded.backing < recovering.backing && recovering.backing < 255);

    let end = now + REVEAL_MS;
    assert!(reveal.sample(true, end, false) == RevealFrame::OPEN);
    reveal.sample(false, end, false);
    assert!(reveal.sample(false, end + REVEAL_MS, false) == RevealFrame::default());
    assert!(!reveal.animating(end + REVEAL_MS));
    assert!(reveal.sample(true, 900, true) == RevealFrame::OPEN);
    assert!(reveal.sample(false, 900, true) == RevealFrame::default());
}
