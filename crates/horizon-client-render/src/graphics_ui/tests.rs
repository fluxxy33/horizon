use super::*;
use crate::{
    bundled_text::bundled,
    graphics_style as style,
    hud::{HudAtlas, HudBatch},
    settings_shell::{Columns, Hosted, Shell, Target},
};
use winit::keyboard::KeyCode as K;

pub(super) const SIZE: (f32, f32) = (640.0, 360.0);
pub(super) const FB: [i32; 2] = [1920, 1080];
pub(super) const CLICK: Output = Output::Event(Event::ButtonClick);
pub(super) const CHANGED: Output = Output::Event(Event::Changed);
pub(super) const DRAGGED: Output = Output::Event(Event::SliderDrag);
/// A renderer whose destination offers nothing and whose display reports nothing.
pub(super) const NONE: EffectiveOutput = EffectiveOutput::NONE;

pub(super) type Ui = Shell<GraphicsScreen>;
pub(super) fn ui() -> Ui {
    let mut ui = Ui::default();
    ui.screen.framebuffer = FB;
    ui
}
/// What a window's renderer shows the screen when its display offers HDR output (`hdr`)
/// and reports `system` HDR, at 400/1000 nits.
pub(super) fn offering(hdr: bool, system: Option<bool>) -> EffectiveOutput {
    use crate::gfx::{HdrOutput, output::tests};
    let (caps, reading) = tests::window(hdr.then_some(HdrOutput::Pq), system);
    tests::snapshot(
        &crate::graphics::Graphics::default(),
        Default::default(),
        caps,
        reading,
    )
}
fn items() -> Vec<(Page, Item)> {
    rows()
        .into_iter()
        .flat_map(|(page, groups)| {
            groups
                .into_iter()
                .flat_map(|(_, rows)| rows)
                .map(move |r| (page, r.item))
        })
        .collect()
}
/// Where `item`'s row is on screen now (its page open and the list scrolled to it first).
pub(super) fn row(ui: &mut Ui, s: &Settings, item: Item) -> [f32; 4] {
    ui.show(items().into_iter().find(|(_, i)| *i == item).unwrap().0);
    let (_, y) = ui.point_at(s, SIZE, item);
    let cols = Columns::of(SIZE.0, SIZE.1);
    [cols.list_x, y - style::ROW / 2.0, cols.list_w, style::ROW]
}
pub(super) fn press(ui: &mut Ui, s: &mut Settings, at: (f32, f32)) -> Vec<Output> {
    ui.click(s, at, SIZE, false, false, false)
}
fn press_shift(ui: &mut Ui, s: &mut Settings, at: (f32, f32), shift: bool) -> Vec<Output> {
    ui.click(s, at, SIZE, false, false, shift)
}
fn key(ui: &mut Ui, s: &mut Settings, key: K) -> Vec<Output> {
    ui.key(s, key, None, false, SIZE)
}
fn focus_on(ui: &mut Ui, item: Item) {
    ui.set_focus(Some(Target::Row(item)));
}

#[test]
fn one_screen_holds_every_video_setting_once_with_a_short_description() {
    let all = items();
    for (i, (_, item)) in all.iter().enumerate() {
        assert!(!all[..i].iter().any(|(_, x)| x == item), "{item:?} twice");
    }
    // Vanilla's Video Settings options are here beside Horizon's.
    for opt in [
        Opt::RenderDistance,
        Opt::Vsync,
        Opt::GuiScale,
        Opt::Clouds,
        Opt::Mipmaps,
    ] {
        assert!(all.iter().any(|(_, i)| *i == Item::Vanilla(opt)), "{opt:?}");
    }
    // The benchmark is an optional live sheet, not a collection of settings.
    for page in Page::ALL
        .into_iter()
        .filter(|page| *page != Page::Benchmark)
    {
        assert!(all.iter().any(|(p, _)| *p == page), "{page:?} is empty");
    }
    for (_, groups) in rows() {
        for r in groups.into_iter().flat_map(|(_, rows)| rows) {
            assert!(!r.text.is_empty() && r.text.len() < 80, "{:?}", r.item);
        }
    }
}

#[test]
fn a_picked_page_shows_alone_in_its_groups_from_the_top() {
    let mut s = Settings::default();
    let mut ui = ui();
    let settings = |ui: &mut Ui, s: &Settings| {
        let (lines, _) = ui.lines_at(s, SIZE);
        assert!(
            lines[0].group.is_some(),
            "the list starts at a group's name"
        );
        ui.listed(s, SIZE)
    };
    // Upscaling shows only with TAA, off by default, and the exclusive mode only in exclusive
    // fullscreen.
    let on = |page| -> Vec<(Page, Item)> {
        items()
            .into_iter()
            .filter(|(p, i)| {
                let hidden = [
                    Item::Horizon(H::Upscaling),
                    Item::Vanilla(Opt::ExclusiveMode),
                ];
                *p == page && !hidden.contains(i)
            })
            .collect()
    };
    assert_eq!(settings(&mut ui, &s), on(Page::General));
    ui.scroll(&s, SIZE, -3.0);
    assert!(ui.scroll_amount() > 0.0);
    let [x, y, w, h] = Columns::of(SIZE.0, SIZE.1).page(1);
    assert_eq!(press(&mut ui, &mut s, (x + w / 2.0, y + h / 2.0)), [CLICK]);
    assert_eq!(settings(&mut ui, &s), on(Page::Display));
    assert_eq!(ui.scroll_amount(), 0.0);
    assert_eq!(ui.current_page(&s, SIZE), Some(Page::Display));
    // Groups sit apart: each name follows the gap under the panel before it.
    let (lines, _) = ui.lines_at(&s, SIZE);
    let names: Vec<_> = lines.iter().filter(|l| l.group.is_some()).collect();
    assert!(names.len() > 1);
    for pair in names.windows(2) {
        let (_, panel) = pair[0].group.unwrap();
        assert_eq!(
            pair[1].y,
            pair[0].y + style::GROUP_ROW + panel + style::GROUP_GAP
        );
    }
    // Opened at a page (Advanced..., the HDR key), it shows that page.
    let mut ui = Ui::default();
    ui.show(Page::Hdr);
    assert_eq!(settings(&mut ui, &s), on(Page::Hdr));
}

#[test]
fn a_720p_window_keeps_the_page_list_the_buttons_and_five_rows() {
    // 1280x720 at GUI scale 3.
    let size = (427.0, 240.0);
    let mut s = Settings::default();
    let mut ui = ui();
    ui.screen.benchmark = Some(
        BenchmarkView {
            can_start: true,
            ..BenchmarkView::default()
        }
        .into(),
    );
    let cols = Columns::of(size.0, size.1);
    assert!((cols.bottom - cols.top) / style::ROW >= 5.0);
    let [x, y, w, h] = cols.page(Page::ALL.len() - 1);
    assert!(y >= 0.0 && x + w <= size.0);
    // Done stays clear of the page list.
    assert!(cols.button(0)[1] >= y + h);
    ui.click(
        &mut s,
        (x + w / 2.0, y + h / 2.0),
        size,
        false,
        false,
        false,
    );
    assert_eq!(ui.current_page(&s, size), Some(Page::Benchmark));
    assert!(ui.listed(&s, size).contains(&(
        Page::Benchmark,
        Item::Benchmark(BenchmarkRow::Action(BenchmarkAction::Quick)),
    )));
}

#[test]
fn the_search_filters_as_you_type_and_drops_pages_left_empty() {
    let mut s = Settings::default();
    let mut ui = ui();
    let cols = Columns::of(SIZE.0, SIZE.1);
    let all = ui.listed(&s, SIZE);
    assert!(all.iter().all(|(page, _)| *page == Page::General));
    let [x, y, ..] = cols.search();
    press(&mut ui, &mut s, (x + 4.0, y + 4.0));
    assert!(ui.typing());
    for c in ["c", "l", "o", "u", "d"] {
        ui.key(&mut s, K::KeyA, Some(c), false, SIZE);
    }
    let found = ui.listed(&s, SIZE);
    assert_eq!(
        found,
        [
            (Page::Quality, Item::Vanilla(Opt::Clouds)),
            (Page::Quality, Item::Vanilla(Opt::CloudRange))
        ]
    );
    // Words of a description find it too.
    ui.set_search("tearing");
    let found = ui.listed(&s, SIZE);
    assert!(found.iter().any(|(_, i)| *i == Item::Vanilla(Opt::Vsync)));
    ui.set_search("preset");
    let found = ui.listed(&s, SIZE);
    let general = |item| (Page::General, item);
    assert!(found.contains(&general(Item::Horizon(H::Preset))));
    // The window choice answers what vanilla calls it.
    ui.set_search("fullscreen");
    assert_eq!(ui.listed(&s, SIZE), [general(Item::Horizon(H::Window))]);
    ui.set_search("hdr");
    let hdr = Page::ALL
        .iter()
        .position(|page| *page == Page::Hdr)
        .unwrap();
    let [x, y, w, h] = cols.page(hdr);
    press(&mut ui, &mut s, (x + w / 2.0, y + h / 2.0));
    assert_eq!(ui.current_page(&s, SIZE), Some(Page::Hdr));
    let [x, y, ..] = cols.clear();
    assert_eq!(press(&mut ui, &mut s, (x + 2.0, y + 2.0)), [CLICK]);
    // The clear button leaves the page picked meanwhile open, alone, from the top.
    let listed = ui.listed(&s, SIZE);
    assert!(listed.len() < items().len() && listed.iter().all(|(p, _)| *p == Page::Hdr));
    assert_eq!(ui.scroll_amount(), 0.0);
    assert_eq!(ui.current_page(&s, SIZE), Some(Page::Hdr));
}

#[test]
fn a_slider_takes_a_press_on_its_track_and_its_click_plays_on_release() {
    let mut s = Settings::default();
    let mut ui = ui();
    s.horizon.chunk_updates = 16;
    let r = row(&mut ui, &s, Item::Horizon(H::ChunkUpdates));
    let (tx, tw) = Columns::of(SIZE.0, SIZE.1).track();
    // On its name: focused, unchanged.
    assert!(press(&mut ui, &mut s, (r[0] + 4.0, r[1] + 4.0)).is_empty());
    assert_eq!(s.horizon.chunk_updates, 16);
    assert!(ui.changes_value());
    assert!(ui.release().is_none());
    // At the track's end: the most, then dragged to its start.
    assert_eq!(press(&mut ui, &mut s, (tx + tw, r[1] + 4.0)), [DRAGGED]);
    assert_eq!(H::ChunkUpdates.slider(&s), Some(1.0));
    assert_eq!(
        ui.click(&mut s, (-100.0, -100.0), SIZE, true, false, false),
        [DRAGGED]
    );
    assert_eq!(H::ChunkUpdates.slider(&s), Some(0.0));
    assert!(ui.release().is_some());
    assert!(ui.release().is_none());
}

#[test]
fn the_scrollbar_can_be_held_and_dragged() {
    // #3552: AbstractScrollArea.updateScrolling holds the scrollbar on a press over its
    // column, mouseDragged moves the list with the pointer, onRelease lets go.
    let mut s = Settings::default();
    let mut ui = ui();
    let cols = Columns::of(SIZE.0, SIZE.1);
    let (_, content) = ui.lines_at(&s, SIZE);
    let x = cols.bar_x() + 2.0;
    let drag =
        |ui: &mut Ui, s: &mut Settings, y, drag| ui.click(s, (x, y), SIZE, drag, false, false);
    assert!(drag(&mut ui, &mut s, cols.top + 5.0, false).is_empty());
    drag(&mut ui, &mut s, cols.top + 15.0, true);
    assert!(ui.scroll_amount() > 0.0);
    drag(&mut ui, &mut s, cols.bottom + 50.0, true);
    assert_eq!(ui.scroll_amount(), content - (cols.bottom - cols.top));
    drag(&mut ui, &mut s, cols.top - 50.0, true);
    assert_eq!(ui.scroll_amount(), 0.0);
    assert!(ui.release().is_none());
    drag(&mut ui, &mut s, cols.bottom + 50.0, true);
    assert_eq!(ui.scroll_amount(), 0.0);
}

#[test]
fn a_held_scroller_lets_go_when_the_window_gets_too_short_for_it() {
    let mut s = Settings::default();
    let mut ui = ui();
    let cols = Columns::of(SIZE.0, SIZE.1);
    let x = cols.bar_x() + 2.0;
    ui.click(&mut s, (x, cols.top + 5.0), SIZE, false, false, false);
    assert!(ui.scroller_held());
    // A 130-high GUI leaves the list under the 40 px the scroller's thumb needs.
    let short = (SIZE.0, 130.0);
    assert!(!Columns::of(short.0, short.1).scrolls());
    assert!(
        ui.click(&mut s, (x, 80.0), short, true, false, false)
            .is_empty()
    );
    assert!(!ui.scroller_held());
}

/// The rows only vanilla's Video Settings had work here as they do there: Max Anisotropy waits
/// for Anisotropic filtering.
#[test]
fn vanilla_video_rows_work_on_the_graphics_screen() {
    let mut s = Settings::default();
    let anisotropy = Item::Vanilla(Opt::MaxAnisotropy);
    let filtering = Item::Vanilla(Opt::TextureFiltering);
    while s.file.int("textureFiltering") == 2 {
        filtering.cycle(&mut s, false, FB, &NONE);
    }
    assert!(anisotropy.blocked(&s, &NONE).is_some());
    while s.file.int("textureFiltering") != 2 {
        filtering.cycle(&mut s, false, FB, &NONE);
    }
    assert!(anisotropy.blocked(&s, &NONE).is_none());
    // The graphics extras switch their own setting.
    let lights = Item::Extra(crate::extras::Item::DynamicLights);
    lights.cycle(&mut s, false, FB, &NONE);
    assert!(s.extras.dynamic_lights);
    assert_eq!(lights.switch(&s), Some(true));
}

/// One row steps through vanilla's two fullscreen switches, and shows the exclusive mode only
/// where it applies.
#[test]
fn the_window_row_sets_both_of_vanillas_fullscreen_options() {
    let mut s = Settings::default();
    let mode = Item::Vanilla(Opt::ExclusiveMode);
    let reads = |s: &Settings| (s.fullscreen, s.file.bool("exclusiveFullscreen"));
    for (fullscreen, exclusive) in [(true, false), (true, true), (false, true), (true, false)] {
        Item::Horizon(H::Window).cycle(&mut s, false, FB, &NONE);
        assert_eq!(reads(&s), (fullscreen, exclusive));
        assert_eq!(shown(mode, &s), fullscreen && exclusive);
    }
}

#[test]
fn a_press_on_a_preset_a_gui_scale_or_a_window_picks_it() {
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        "/nonexistent/horizon-test-assets".into(),
    ))
    .unwrap();
    let mut s = Settings::default();
    let mut ui = ui();
    let mut batch = HudBatch::scratch([2560, 960]);
    let size = (batch.width, batch.height);
    let mut widget = |ui: &mut Ui, s: &Settings, label: &str| {
        ui.draw_test_frame(
            s,
            &mut batch,
            &atlas,
            (0.0, 0.0),
            true,
            None,
            &mut |_, _| {},
        );
        crate::widgets::end_frame(crate::widgets::generation() + 1);
        let labelled = crate::widgets::last_labelled();
        let found = labelled.iter().find(|w| w.label == label);
        found.map(|w| (w.x + w.w / 2.0, w.y + w.h / 2.0))
    };
    let ultra = widget(&mut ui, &s, "Preset: Ultra").expect("every preset shows");
    let pressed = ui.click(&mut s, ultra, size, false, false, false);
    assert_eq!(pressed, [CLICK, CHANGED]);
    assert_eq!((s.horizon.preset, s.render_distance), (Preset::Ultra, 24));
    // 2560x960 has room for GUI scales up to 4 (240 GUI pixels high each).
    let scales = segments(Item::Vanilla(Opt::GuiScale), &s, [2560, 960], &NONE).unwrap();
    assert_eq!((scales.choices.len(), scales.picked), (5, Some(0)));
    ui.screen.pick(&mut s, Item::Vanilla(Opt::GuiScale), 3);
    assert_eq!((s.gui_scale, s.horizon.preset), (3, Preset::Ultra));
    ui.screen.pick(&mut s, Item::Horizon(H::Window), 1);
    assert!(s.fullscreen && !s.file.bool("exclusiveFullscreen"));
}

#[test]
fn the_wheel_scrolls_and_stops_at_both_ends_without_changing_values() {
    let mut s = Settings::default();
    let mut ui = ui();
    s.gamma = 0.25;
    let gamma = row(&mut ui, &s, Item::Vanilla(Opt::Gamma));
    // A slider being changed doesn't take the wheel either: a controller scrolls with it.
    press(&mut ui, &mut s, (gamma[0] + 4.0, gamma[1] + 4.0));
    assert!(ui.changes_value());
    let before = ui.scroll_amount();
    ui.scroll(&s, SIZE, -1.0);
    assert_eq!(ui.scroll_amount(), before + 18.0);
    assert_eq!(s.gamma, 0.25);
    let cols = Columns::of(SIZE.0, SIZE.1);
    let (_, content) = ui.lines_at(&s, SIZE);
    ui.scroll(&s, SIZE, -1000.0);
    assert_eq!(ui.scroll_amount(), content - (cols.bottom - cols.top));
    ui.scroll(&s, SIZE, 1000.0);
    assert_eq!(ui.scroll_amount(), 0.0);
}

#[test]
fn a_hovered_value_takes_the_wheel_only_with_the_extra_on() {
    let mut s = Settings::default();
    let mut ui = ui();
    let item = Item::Vanilla(Opt::AttackIndicator);
    let r = row(&mut ui, &s, item);
    let before = format!("{s:?}");
    let outputs = ui.wheel(&mut s, SIZE, (r[0] + 4.0, r[1] + 4.0), -1.0);
    assert_eq!(format!("{s:?}"), before, "the hovered value stays put");
    assert!(outputs.is_empty());

    s.extras.wheel_cycles_settings = true;
    let r = row(&mut ui, &s, item);
    let before = format!("{s:?}");
    let outputs = ui.wheel(&mut s, SIZE, (r[0] + 4.0, r[1] + 4.0), -1.0);
    assert_ne!(format!("{s:?}"), before, "the hovered value steps");
    assert_eq!(outputs, [CLICK, CHANGED]);
    // A tick box leaves it to scroll the list.
    let vsync = row(&mut ui, &s, Item::Vanilla(Opt::Vsync));
    let before = s.vsync;
    assert!(
        ui.wheel(&mut s, SIZE, (vsync[0] + 4.0, vsync[1] + 4.0), -1.0)
            .is_empty()
    );
    assert_eq!(s.vsync, before);
}

#[test]
fn the_arrows_move_between_rows_in_view_and_over_to_the_page_list() {
    let mut s = Settings::default();
    let mut ui = ui();
    // General's last row, against the bottom of the view, then Up: the row over it.
    let last = Item::Vanilla(Opt::Vsync);
    row(&mut ui, &s, last);
    focus_on(&mut ui, last);
    key(&mut ui, &mut s, K::ArrowUp);
    let over = Item::Vanilla(Opt::MaxFps);
    assert_eq!(ui.focused_row(), Some(over));
    assert!(ui.in_view(&s, SIZE, over));
    // Left leaves the plate.
    key(&mut ui, &mut s, K::ArrowLeft);
    assert_eq!(ui.focused_row(), None, "{:?}", ui.focused());
    // Up from Done: the page list's last page.
    ui.set_focus(Some(Target::Done));
    key(&mut ui, &mut s, K::ArrowUp);
    assert_eq!(ui.focused(), Some(Target::Page(Page::Hdr)));
    // Its row wheeled far out of view: Down takes the first row in view, as it is.
    focus_on(&mut ui, Item::Horizon(H::Preset));
    ui.scroll(&s, SIZE, -1000.0);
    let before = ui.scroll_amount();
    assert!(before > 0.0);
    key(&mut ui, &mut s, K::ArrowDown);
    let item = ui.focused_row().unwrap();
    assert!(ui.in_view(&s, SIZE, item), "{item:?}");
    assert_eq!(ui.scroll_amount(), before);
}

#[test]
fn the_keyboard_tabs_through_settings_and_steps_sliders() {
    let mut s = Settings::default();
    let mut ui = ui();
    s.horizon.chunk_updates = 10;
    let tab_to = |ui: &mut Ui, s: &mut Settings, target| {
        (0..40).any(|_| {
            key(ui, s, K::Tab);
            ui.focused() == Some(target)
        })
    };
    // Tab reaches the page list; Enter opens Performance and Tab goes on into it.
    assert!(tab_to(&mut ui, &mut s, Target::Page(Page::Performance)));
    assert_eq!(key(&mut ui, &mut s, K::Enter), [CLICK]);
    let chunk_updates = Item::Horizon(H::ChunkUpdates);
    assert!(tab_to(&mut ui, &mut s, Target::Row(chunk_updates)) && ui.changes_value());
    // Tab scrolled its row into view.
    assert!(ui.in_view(&s, SIZE, chunk_updates));
    assert_eq!(key(&mut ui, &mut s, K::ArrowRight), [DRAGGED]);
    assert_eq!(s.horizon.chunk_updates, 11);
    key(&mut ui, &mut s, K::ArrowLeft);
    assert_eq!(s.horizon.chunk_updates, 10);
    // Space lets go of the value: the arrows move the focus again.
    key(&mut ui, &mut s, K::Space);
    assert!(!ui.changes_value());
    key(&mut ui, &mut s, K::ArrowDown);
    assert_eq!(ui.focused_row(), Some(Item::Horizon(H::UploadBudget)));
    // Enter presses a switch; Escape leaves.
    row(&mut ui, &s, Item::Horizon(H::Fog));
    focus_on(&mut ui, Item::Horizon(H::Fog));
    assert_eq!(key(&mut ui, &mut s, K::Enter), [CLICK, CHANGED]);
    assert!(!s.horizon.fog);
    assert_eq!(key(&mut ui, &mut s, K::Escape), [Output::Done]);
}

/// On another's server Fullbright's row is gone and the screen draws again; its choice is
/// kept for the next world that allows it (#3823).
#[test]
fn fullbright_row_is_hidden_while_held_and_keeps_its_choice() {
    let mut s = Settings::default();
    s.extras.fullbright = true;
    let screen = GraphicsScreen::default();
    let listed = |s: &Settings, item| {
        let sheets = screen.sheets(s);
        let groups = sheets.into_iter().flat_map(|sheet| sheet.groups);
        groups.flat_map(|group| group.rows).any(|r| r.id == item)
    };
    let fullbright = Item::Extra(crate::extras::Item::Fullbright);
    let lights = Item::Extra(crate::extras::Item::DynamicLights);
    assert!(listed(&s, fullbright));
    let free = screen.stamp(&s);
    s.fullbright_held = true;
    assert!(!listed(&s, fullbright));
    assert!(listed(&s, lights));
    assert_ne!(screen.stamp(&s), free);
    assert!(s.extras.fullbright);
    s.fullbright_held = false;
    assert!(listed(&s, fullbright));
}

/// The strip says what a row does, what its chosen value does where that differs, and why a
/// greyed row can't be used; the search finds a row by what it does.
#[test]
fn rows_describe_their_value_their_cost_and_why_they_are_greyed() {
    let mut s = Settings::default();
    let rows_of = |s: &Settings| -> Vec<Row<Item>> {
        let sheets = GraphicsScreen::default().sheets(s);
        let groups = sheets.into_iter().flat_map(|sheet| sheet.groups);
        groups.flat_map(|group| group.rows).collect()
    };
    let find = |s: &Settings, item| rows_of(s).into_iter().find(|r| r.id == item).unwrap();
    let culling = find(&s, Item::Horizon(H::EntityCulling));
    assert_eq!(
        culling.chosen.as_deref(),
        Some("No entity occlusion culling.")
    );
    assert!(culling.cost.is_some() && culling.live);
    s.horizon.entity_culling = EntityCullingMode::Off;
    let precheck = find(&s, Item::Horizon(H::EntityCullingPrecheck));
    assert!(!precheck.live);
    assert_eq!(
        precheck.why.as_deref(),
        Some("Only applies to asynchronous entity culling.")
    );
    let calibrate = find(&s, Item::Horizon(H::HdrCalibrate));
    assert_eq!(calibrate.value, Value::Press);
}

/// Every change a press or a slide makes, the stamp reads (`read`: the rows are built again).
#[test]
fn every_change_a_row_makes_is_stamped() {
    let mut screen = GraphicsScreen {
        framebuffer: FB,
        output: NONE,
        benchmark: None,
    };
    let default = Settings::default();
    for (_, item) in items() {
        let mut s = default.clone();
        if item.blocked(&s, &NONE).is_some() {
            continue;
        }
        match item.slider(&s) {
            Some(position) => {
                item.set_slider(&mut s, if position < 0.5 { 1.0 } else { 0.0 }, &NONE)
            }
            None => {
                screen.press(&mut s, item, false);
            }
        }
        if format!("{s:?}") == format!("{default:?}") {
            continue;
        }
        // `read` and not the stamp, which also reads what other tests offer meanwhile.
        let reads = |s: &Settings| format!("{:?}", read(s));
        assert_ne!(reads(&s), reads(&default), "{item:?}");
    }
}

#[test]
fn rows_split_vanilla_labels_into_name_and_value() {
    let s = Settings::default();
    let (name, value) = parts(Item::Horizon(H::LodDistance), &s, &NONE);
    assert_eq!(
        (name.as_str(), value.as_deref()),
        ("LOD Distance", Some("Off"))
    );
    let (name, value) = parts(Item::Horizon(H::HdrCalibrate), &s, &NONE);
    assert!(!name.is_empty() && value.is_none());
}

#[test]
fn lod_distance_slides_after_render_distance_without_changing_it() {
    let mut s = Settings::default();
    let item = Item::Horizon(H::LodDistance);
    let near = s.render_distance;
    assert_eq!(item.label(&s, &NONE).plain(), "LOD Distance: Off");
    assert_eq!(item.slider(&s), Some(0.0));
    let items: Vec<_> = items().into_iter().map(|(_, i)| i).collect();
    let render = items
        .iter()
        .position(|i| *i == Item::Vanilla(Opt::RenderDistance))
        .unwrap();
    assert_eq!(items[render + 1], item);
    // Every stop is reachable and reads back as the same position.
    for (i, &distance) in LOD_STEPS.iter().enumerate() {
        let at = i as f32 / (LOD_STEPS.len() - 1) as f32;
        item.set_slider(&mut s, at, &NONE);
        assert_eq!(s.horizon.lod_distance, distance);
        assert_eq!(item.slider(&s), Some(at));
        assert_eq!(s.render_distance, near);
    }
    // The ends are off and the whole world, which the far terrain plans.
    item.set_slider(&mut s, 0.0, &NONE);
    assert_eq!(s.horizon.lod_distance, 0);
    item.set_slider(&mut s, 1.0, &NONE);
    assert_eq!(s.horizon.lod_distance, crate::lod::MAX_CHUNKS);
    assert_eq!(
        item.label(&s, &NONE).plain(),
        format!("LOD Distance: {} chunks", crate::lod::MAX_CHUNKS)
    );
    item.set_slider(&mut s, 11.0 / 23.0, &NONE);
    assert_eq!(s.horizon.lod_distance, 1024);
    assert_eq!(item.label(&s, &NONE).plain(), "LOD Distance: 1024 chunks");
    // The fine stops: a ring of far terrain just past a small render
    // distance, which the doubling steps skipped (#9694).
    item.set_slider(&mut s, 1.0 / 23.0, &NONE);
    assert_eq!(s.horizon.lod_distance, 16);
    assert_eq!(item.label(&s, &NONE).plain(), "LOD Distance: 16 chunks");
    item.set_slider(&mut s, 2.0 / 23.0, &NONE);
    assert_eq!(s.horizon.lod_distance, 24);
    // A distance between stops (from the file) sits on the next one.
    s.horizon.lod_distance = 3000;
    assert_eq!(item.slider(&s), Some(13.0 / 23.0));
    s.horizon.lod_distance = 12;
    assert_eq!(item.slider(&s), Some(1.0 / 23.0));
}

/// With far terrain on, Render Distance reads "Full Detail Distance" but keeps vanilla's
/// `options.chunks` value: it was Horizon's "%s chunks", so "12 Chunks" became "12 chunks"
/// (#14880).
#[test]
fn full_detail_distance_keeps_the_vanilla_chunk_count() {
    struct Vanilla;
    impl lang::ResourceSource for Vanilla {
        fn read(&self, path: &str) -> Option<Vec<u8>> {
            (path == "assets/minecraft/lang/en_us.json").then(|| {
                serde_json::to_vec(&serde_json::json!({
                    "options.renderDistance": "Render Distance",
                    "options.chunks": "%s Chunks",
                    "options.generic_value": "%s: %s"
                }))
                .unwrap()
            })
        }
    }
    let mut s = Settings::default();
    let near = s.render_distance;
    let render = Item::Vanilla(Opt::RenderDistance);
    let ((off, on), _) = lang::scoped(lang::Language::load(&[&Vanilla], "en_us"), || {
        let off = render.label(&s, &NONE).plain();
        s.horizon.lod_distance = 256;
        (off, render.label(&s, &NONE).plain())
    });
    assert_eq!(off, format!("Render Distance: {near} Chunks"));
    assert_eq!(on, format!("Full Detail Distance: {near} Chunks"));
}

#[test]
fn presets_set_vanilla_and_horizon_options() {
    let mut s = Settings::default();
    // The anti-aliasing and the resolution are the player's: no preset sets them, and
    // changing them keeps the preset.
    (s.horizon.taa, s.horizon.upscaling) = (true, Upscaling::Quality);
    (s.horizon.resolution_scale, s.horizon.dynamic_resolution) = (85, true);
    Item::Horizon(H::Preset).cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.preset, Preset::FullPerformance);
    assert_eq!(s.render_distance, 6);
    assert_eq!(s.clouds, "false");
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Asynchronous);
    assert!(s.horizon.opaque_ice && s.horizon.cache_chests);
    // The next one puts back what only Full Performance lowers.
    Item::Horizon(H::Preset).cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.preset, Preset::Performance);
    assert_eq!(s.render_distance, 8);
    assert!(!s.horizon.opaque_ice && s.horizon.cache_chests);
    // Any quality change leaves the preset.
    Item::Vanilla(Opt::Clouds).cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.preset, Preset::Custom);
    // Display preferences keep it.
    Item::Horizon(H::Preset).cycle(&mut s, true, [854, 480], &NONE);
    Item::Vanilla(Opt::Vsync).cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.preset, Preset::Ultra);
    // Ultra keeps the optimizations that leave the picture as it is, and no others.
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Asynchronous);
    assert_eq!(s.horizon.gpu_culling, GpuCullingMode::Auto);
    assert_eq!((s.horizon.lod_distance, s.horizon.opaque_ice), (128, false));
    let g = &s.horizon;
    assert_eq!((g.resolution_scale, g.dynamic_resolution), (85, true));
    assert_eq!(
        (g.fxaa, g.taa, g.upscaling),
        (false, true, Upscaling::Quality)
    );
    Item::Horizon(H::Antialiasing).cycle(&mut s, false, [854, 480], &NONE);
    Item::Horizon(H::ResolutionScale).set_slider(&mut s, 1.0, &NONE);
    assert_eq!(s.horizon.preset, Preset::Ultra);
}

#[test]
fn screenshot_quality_cycles_1_2_4_8_and_keeps_the_preset() {
    let mut s = Settings::default();
    Item::Horizon(H::Preset).cycle(&mut s, false, [854, 480], &NONE);
    let mut seen = Vec::new();
    for _ in 0..4 {
        Item::Horizon(H::ScreenshotQuality).cycle(&mut s, false, [854, 480], &NONE);
        seen.push(s.horizon.screenshot_quality);
    }
    assert_eq!(seen, [2, 4, 8, 1]);
    Item::Horizon(H::ScreenshotQuality).cycle(&mut s, true, [854, 480], &NONE);
    assert_eq!(s.horizon.screenshot_quality, 8);
    assert_eq!(s.horizon.preset, Preset::FullPerformance);
}

#[test]
fn upload_budget_slider_steps() {
    let mut s = Settings::default();
    H::UploadBudget.set_slider(&mut s, 1.0);
    assert_eq!(s.horizon.upload_budget_kib, 16384);
    assert_eq!(H::UploadBudget.slider(&s), Some(1.0));
    H::UploadBudget.set_slider(&mut s, 0.0);
    assert_eq!(s.horizon.upload_budget_kib, 0);
}

#[test]
fn antialiasing_cycles_spatial_temporal_and_multisampled_modes() {
    let mut s = Settings::default();
    let item = Item::Horizon(H::Antialiasing);
    let msaa = EffectiveOutput { msaa: true, ..NONE };
    for label in ["FXAA", "TAA", "4x MSAA", "Off"] {
        item.cycle(&mut s, false, [854, 480], &msaa);
        assert_eq!(
            item.label(&s, &msaa).plain(),
            format!("Anti-aliasing: {label}")
        );
    }
    item.cycle(&mut s, true, [854, 480], &msaa);
    assert_eq!(
        (s.horizon.fxaa, s.horizon.taa, s.horizon.msaa4x),
        (false, false, true)
    );

    // Upscaling needs TAA: a ratio turns it on, leaving TAA goes back to Native.
    s.horizon.taa = false;
    s.horizon.msaa4x = false;
    let upscaling = Item::Horizon(H::Upscaling);
    upscaling.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(upscaling.label(&s, &NONE).plain(), "Upscaling: Quality");
    assert!(s.horizon.taa);
    // A renderer that can't draw 4x MSAA goes from TAA to Off.
    item.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.upscaling, Upscaling::Native);
    assert_eq!(item.label(&s, &NONE).plain(), "Anti-aliasing: Off");

    // The Upscaling row is only on the screen while TAA is on.
    assert!(!shown(upscaling, &s));
    s.horizon.taa = true;
    assert!(shown(upscaling, &s));
}

#[test]
fn entity_culling_modes_are_opt_in_and_cycle_from_its_row() {
    let mut s = Settings::default();
    let item = Item::Horizon(H::EntityCulling);
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Off);
    assert_eq!(item.label(&s, &NONE).plain(), "Entity Culling: Off");
    let mut ui = ui();
    let r = row(&mut ui, &s, item);
    for mode in [
        EntityCullingMode::Synchronous,
        EntityCullingMode::Asynchronous,
    ] {
        s.horizon.preset = Preset::Balanced;
        assert_eq!(
            press(&mut ui, &mut s, (r[0] + 4.0, r[1] + 4.0)),
            [CLICK, CHANGED]
        );
        assert_eq!(s.horizon.entity_culling, mode);
        assert_eq!(s.horizon.preset, Preset::Custom);
    }
    assert_eq!(
        item.label(&s, &NONE).plain(),
        "Entity Culling: Asynchronous"
    );
}

#[test]
fn particle_culling_modes_are_opt_in_and_cycle_from_its_row() {
    let mut s = Settings::default();
    let item = Item::Horizon(H::ParticleCulling);
    assert_eq!(s.horizon.particle_culling, ParticleCullingMode::Off);
    assert_eq!(item.label(&s, &NONE).plain(), "Particle Culling: Off");
    for mode in ParticleCullingMode::ALL {
        s.horizon.particle_culling = mode;
        assert_eq!(
            crate::graphics::Graphics::parse(&s.horizon.serialize()).particle_culling,
            mode
        );
    }
    s.horizon.particle_culling = ParticleCullingMode::Off;
    let mut ui = ui();
    let r = row(&mut ui, &s, item);
    for (mode, label) in [
        (ParticleCullingMode::Synchronous, "Synchronous"),
        (ParticleCullingMode::Asynchronous, "Asynchronous"),
        (ParticleCullingMode::Off, "Off"),
    ] {
        s.horizon.preset = Preset::Balanced;
        assert_eq!(
            press(&mut ui, &mut s, (r[0] + 4.0, r[1] + 4.0)),
            [CLICK, CHANGED]
        );
        assert_eq!(s.horizon.particle_culling, mode);
        assert_eq!(s.horizon.preset, Preset::Custom);
        assert_eq!(
            item.label(&s, &NONE).plain(),
            format!("Particle Culling: {label}")
        );
    }
}

#[test]
fn graphics_cycle_button_cycles_forward_and_shift_click_cycles_backward_with_wrapping() {
    let mut s = Settings::default();
    let item = Item::Horizon(H::EntityCulling);
    let mut ui = ui();
    let r = row(&mut ui, &s, item);
    let at = (r[0] + 4.0, r[1] + 4.0);

    // 1. Feature without shift (normal click): cycles forward (+1)
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Off);
    assert_eq!(press_shift(&mut ui, &mut s, at, false), [CLICK, CHANGED]);
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Synchronous);

    assert_eq!(press_shift(&mut ui, &mut s, at, false), [CLICK, CHANGED]);
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Asynchronous);

    // 3. Wrap-around forward (at max value, normal click wraps to min / 0)
    assert_eq!(press_shift(&mut ui, &mut s, at, false), [CLICK, CHANGED]);
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Off);

    // 4. Wrap-around backward (at min / 0, shift-click wraps to max)
    assert_eq!(press_shift(&mut ui, &mut s, at, true), [CLICK, CHANGED]);
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Asynchronous);

    // 2. Feature with shift: cycles backward (-1)
    assert_eq!(press_shift(&mut ui, &mut s, at, true), [CLICK, CHANGED]);
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Synchronous);

    assert_eq!(press_shift(&mut ui, &mut s, at, true), [CLICK, CHANGED]);
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Off);
}

#[test]
fn left_and_right_step_a_focused_choice_back_and_on() {
    let mut s = Settings::default();
    let mut ui = ui();
    row(&mut ui, &s, Item::Horizon(H::EntityCulling));
    focus_on(&mut ui, Item::Horizon(H::EntityCulling));
    assert_eq!(key(&mut ui, &mut s, K::ArrowLeft), [CLICK, CHANGED]);
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Asynchronous);
    assert_eq!(key(&mut ui, &mut s, K::ArrowRight), [CLICK, CHANGED]);
    assert_eq!(s.horizon.entity_culling, EntityCullingMode::Off);
    assert_eq!(ui.focused_row(), Some(Item::Horizon(H::EntityCulling)));
}

#[test]
fn entity_culling_precheck_slider_is_only_live_for_async() {
    let item = Item::Horizon(H::EntityCullingPrecheck);
    let mut s = Settings::default();
    let initial = s.horizon.entity_culling_precheck;

    for mode in [EntityCullingMode::Off, EntityCullingMode::Synchronous] {
        s.horizon.entity_culling = mode;
        assert_eq!(
            item.blocked(&s, &NONE),
            Some("Only applies to asynchronous entity culling.")
        );

        let mut ui = ui();
        let row_rect = row(&mut ui, &s, item);
        assert!(press(&mut ui, &mut s, (row_rect[0] + 4.0, row_rect[1] + 4.0)).is_empty());
        item.set_slider(&mut s, 1.0, &NONE);
        assert_eq!(s.horizon.entity_culling_precheck, initial);

        assert!(!ui.tab_reaches(&s, SIZE, item));
        focus_on(&mut ui, item);
        key(&mut ui, &mut s, K::Enter);
        assert!(!ui.changes_value());
        key(&mut ui, &mut s, K::ArrowRight);
        assert_eq!(s.horizon.entity_culling_precheck, initial);
    }

    let reason = "Only applies to asynchronous entity culling.";
    for code in [
        "en_us", "de_de", "es_es", "fr_fr", "pl_pl", "ru_ru", "tr_tr", "uk_ua", "zh_cn",
    ] {
        let (shown, missed) = lang::scoped(lang::Language::load(&[], code), || {
            lang::get(item.blocked(&s, &NONE).unwrap())
        });
        assert_eq!(shown, bundled(code, reason), "{code}");
        assert!(missed.is_empty(), "{code}: {missed:?}");
    }

    s.horizon.entity_culling = EntityCullingMode::Asynchronous;
    assert_eq!(item.blocked(&s, &NONE), None);
    let mut ui = ui();
    let row_rect = row(&mut ui, &s, item);
    let (track_x, track_w) = Columns::of(SIZE.0, SIZE.1).track();
    assert_eq!(
        press(
            &mut ui,
            &mut s,
            (track_x + track_w - 4.0, row_rect[1] + 4.0)
        ),
        [DRAGGED]
    );
    assert_eq!(s.horizon.entity_culling_precheck, 512);
}

/// Translucent Batching: a switch on the Advanced page, on by default, no part of a
/// preset, and greyed out, reading Off, where the device can't batch.
#[test]
fn translucent_batching_is_an_advanced_switch_where_the_device_can() {
    let item = Item::Horizon(H::TranslucentBatching);
    let page = items()
        .into_iter()
        .find(|(_, i)| *i == item)
        .map(|(p, _)| p);
    if cfg!(target_os = "macos") {
        // Metal draws flat: never offered, so not shown.
        assert_eq!(page, None);
        return;
    }
    assert_eq!(page, Some(Page::Advanced));
    let mut s = Settings::default();
    s.horizon.preset = Preset::Balanced;
    let mut ui = ui();
    // Where the device can't, the saved On reads Off, and neither a click nor Enter
    // after it does anything: no sound, no change, no save.
    crate::graphics::offer_translucent_batching(false);
    assert!(item.blocked(&s, &NONE).is_some());
    assert_eq!(item.label(&s, &NONE).plain(), "Translucent Batching: Off");
    assert_eq!(item.switch(&s), Some(false));
    let r = row(&mut ui, &s, item);
    let point = (r[0] + 4.0, r[1] + 4.0);
    assert!(press(&mut ui, &mut s, point).is_empty());
    focus_on(&mut ui, item);
    assert!(key(&mut ui, &mut s, K::Enter).is_empty());
    assert!(s.horizon.translucent_batching);
    // Where it can, a click switches it and keeps the preset.
    crate::graphics::offer_translucent_batching(true);
    assert_eq!(item.label(&s, &NONE).plain(), "Translucent Batching: On");
    assert_eq!(item.switch(&s), Some(true));
    assert_eq!(press(&mut ui, &mut s, point), [CLICK, CHANGED]);
    assert!(!s.horizon.translucent_batching);
    assert_eq!(item.label(&s, &NONE).plain(), "Translucent Batching: Off");
    assert_eq!(s.horizon.preset, Preset::Balanced);
    // No preset sets it.
    for on in [false, true] {
        s.horizon.translucent_batching = on;
        for preset in Preset::ALL {
            crate::graphics::apply_preset(preset, &mut s);
            assert_eq!(s.horizon.translucent_batching, on, "{preset:?}");
        }
    }
}

/// GPU Culling: Off, On or Auto right after Cave Culling, off by default, and greyed out
/// with its reason, reading Off, wherever it isn't offered.
#[test]
fn gpu_culling_steps_off_on_auto_where_it_is_offered() {
    use crate::graphics::GpuCullingOffer;
    let item = Item::Horizon(H::GpuCulling);
    let at = |item| items().into_iter().position(|(_, i)| i == item);
    if cfg!(target_os = "macos") {
        // Metal draws no count the GPU wrote: never offered, so not shown.
        assert_eq!(at(item), None);
        return;
    }
    let i = at(item).unwrap();
    assert_eq!(items()[i].0, Page::Performance);
    assert_eq!(at(Item::Horizon(H::CaveCulling)), Some(i - 1));
    let mut s = Settings::default();
    assert_eq!(item.switch(&s), None);
    assert_eq!(s.horizon.gpu_culling, GpuCullingMode::Off);
    s.horizon.preset = Preset::Balanced;
    s.horizon.gpu_culling = GpuCullingMode::On;
    // Where it isn't offered, the saved On reads Off, and neither a click nor Enter after
    // it does anything.
    for offer in [
        GpuCullingOffer::Unsupported,
        GpuCullingOffer::Software,
        GpuCullingOffer::OutOfMemory,
        GpuCullingOffer::Dx12,
        GpuCullingOffer::DeviceLost,
    ] {
        crate::graphics::offer_gpu_culling(offer);
        assert!(offer.reason().is_some());
        assert_eq!(item.blocked(&s, &NONE), offer.reason());
        assert_eq!(item.label(&s, &NONE).plain(), "GPU Culling: Off");
        let mut ui = ui();
        let r = row(&mut ui, &s, item);
        assert!(press(&mut ui, &mut s, (r[0] + 4.0, r[1] + 4.0)).is_empty());
        focus_on(&mut ui, item);
        assert!(key(&mut ui, &mut s, K::Enter).is_empty());
        assert_eq!(s.horizon.gpu_culling, GpuCullingMode::On, "{offer:?}");
    }
    // Where it is, it steps through its three values and leaves the preset.
    crate::graphics::offer_gpu_culling(GpuCullingOffer::Offered);
    assert_eq!(item.blocked(&s, &NONE), None);
    for label in ["Auto", "Off", "On"] {
        item.cycle(&mut s, false, FB, &NONE);
        assert_eq!(
            item.label(&s, &NONE).plain(),
            format!("GPU Culling: {label}")
        );
        assert_eq!(
            crate::graphics::Graphics::parse(&s.horizon.serialize()).gpu_culling,
            s.horizon.gpu_culling
        );
    }
    item.cycle(&mut s, true, FB, &NONE);
    assert_eq!(s.horizon.gpu_culling, GpuCullingMode::Off);
    assert_eq!(s.horizon.preset, Preset::Custom);
    // Auto says what it does.
    s.horizon.gpu_culling = GpuCullingMode::Auto;
    assert!(description(item, &s, &NONE, "").starts_with("Auto: "));
}

#[test]
fn opaque_ice_toggles_and_round_trips() {
    let mut s = Settings::default();
    let item = Item::Horizon(H::OpaqueIce);
    assert_eq!(item.switch(&s), Some(false));
    assert_eq!(item.label(&s, &NONE).plain(), "Opaque Ice: Off");
    item.cycle(&mut s, false, FB, &NONE);
    assert_eq!(item.label(&s, &NONE).plain(), "Opaque Ice: On");
    assert!(
        crate::graphics::Graphics::parse(&s.horizon.serialize()).opaque_ice,
        "the choice is saved"
    );
    item.cycle(&mut s, false, FB, &NONE);
    assert_eq!(item.switch(&s), Some(false));
    assert!(!crate::graphics::Graphics::parse(&s.horizon.serialize()).opaque_ice);

    // It sits with the other culling switches on the Performance page.
    let group = rows()
        .into_iter()
        .flat_map(|(page, groups)| groups.into_iter().map(move |(_, b)| (page, b)))
        .find(|(_, b)| b.iter().any(|r| r.item == item))
        .unwrap();
    assert_eq!(group.0, Page::Performance);
    assert!(group.1.iter().any(|r| r.item == item));
}

#[test]
fn leaf_culling_cycles_modes_beside_the_other_culling() {
    let mut s = Settings::default();
    let item = Item::Horizon(H::LeafCulling);
    assert_eq!(item.switch(&s), None);
    assert_eq!(item.label(&s, &NONE).plain(), "Leaf Culling: Off");
    for label in ["Hidden Faces", "Solid", "Solid Aggressive", "Hollow", "Off"] {
        item.cycle(&mut s, false, FB, &NONE);
        assert_eq!(
            item.label(&s, &NONE).plain(),
            format!("Leaf Culling: {label}")
        );
        assert_eq!(
            crate::graphics::Graphics::parse(&s.horizon.serialize()).leaf_culling,
            s.horizon.leaf_culling
        );
    }
    item.cycle(&mut s, true, FB, &NONE);
    assert_eq!(s.horizon.leaf_culling, LeafCullingMode::Hollow);

    // The three culling settings share one group of the Performance page.
    let culling = rows()
        .into_iter()
        .flat_map(|(page, groups)| groups.into_iter().map(move |(_, b)| (page, b)))
        .find(|(_, b)| b.iter().any(|r| r.item == item))
        .unwrap();
    assert_eq!(culling.0, Page::Performance);
    let block: Vec<Item> = culling.1.iter().map(|r| r.item).collect();
    for h in [
        H::CaveCulling,
        H::EntityCulling,
        H::ParticleCulling,
        H::LeafCulling,
    ] {
        assert!(block.contains(&Item::Horizon(h)), "{h:?}");
    }
    // The block-entity caches are a group of the Advanced page, in this order.
    let groups: Vec<(&str, Vec<Item>)> = rows()
        .into_iter()
        .find(|(page, _)| *page == Page::Advanced)
        .unwrap()
        .1
        .into_iter()
        .map(|(name, rows)| (name, rows.iter().map(|r| r.item).collect()))
        .collect();
    let at = groups
        .iter()
        .position(|(name, _)| *name == "Block Entities")
        .unwrap();
    assert_eq!(
        groups[at],
        (
            "Block Entities",
            [
                H::CacheShulkerBoxes,
                H::CacheSigns,
                H::CacheDecoratedPots,
                H::CacheBells,
                H::CacheChests,
                H::CacheBanners,
                H::CacheCopperGolemStatues,
            ]
            .map(Item::Horizon)
            .to_vec()
        )
    );

    // The description names what the picked mode does.
    for mode in LeafCullingMode::ALL {
        s.horizon.leaf_culling = mode;
        let text = description(item, &s, &NONE, "fallback");
        assert_ne!(text, "fallback", "{mode:?}");
        assert!(text.len() < 80, "{mode:?}: {text}");
    }

    // A click cycles it and leaves the preset, as the other quality settings do.
    let mut ui = ui();
    s.horizon.preset = Preset::Balanced;
    s.horizon.leaf_culling = LeafCullingMode::Off;
    let r = row(&mut ui, &s, item);
    assert_eq!(
        press(&mut ui, &mut s, (r[0] + 4.0, r[1] + 4.0)),
        [CLICK, CHANGED]
    );
    assert_eq!(s.horizon.leaf_culling, LeafCullingMode::Hidden);
    assert_eq!(s.horizon.preset, Preset::Custom);

    // A custom resource pack blocks leaf culling and explains why.
    s.resource_packs = vec!["vanilla".into(), "faithful.zip".into()];
    assert_eq!(
        item.blocked(&s, &NONE),
        Some("Only with the default resource pack.")
    );
    let before_mode = s.horizon.leaf_culling;
    item.cycle(&mut s, false, FB, &NONE);
    assert_eq!(s.horizon.leaf_culling, before_mode);
    let screen_row = GraphicsScreen::default()
        .sheets(&s)
        .into_iter()
        .flat_map(|sh| sh.groups)
        .flat_map(|g| g.rows)
        .find(|row| row.id == item)
        .unwrap();
    assert!(!screen_row.live);
    assert_eq!(
        screen_row.why.as_deref(),
        Some("Only with the default resource pack.")
    );

    // A non-leaf custom pack unblocks leaf culling once inspected.
    s.packs_override_leaves = Some(false);
    assert_eq!(item.blocked(&s, &NONE), None);

    // A leaf-overriding pack blocks leaf culling even if local ids look vanilla.
    s.resource_packs = vec!["vanilla".into()];
    s.packs_override_leaves = Some(true);
    assert_eq!(
        item.blocked(&s, &NONE),
        Some("Only with the default resource pack.")
    );

    s.packs_override_leaves = None;
    assert_eq!(item.blocked(&s, &NONE), None);
}

#[test]
fn graphics_step_slider_matches_set_slider_for_all_options() {
    // HDR's sliders step only where the display offers HDR.
    let out = offering(true, None);
    let options = [
        H::ChunkUpdates,
        H::UploadBudget,
        H::Workers,
        H::ResolutionScale,
        H::TargetFps,
        H::UpscalingSharpness,
        H::HdrPaperWhite,
        H::HdrPeak,
        H::HdrBlackLevel,
        H::HdrUiBrightness,
        H::HdrColorBoost,
    ];
    for h in options {
        let item = Item::Horizon(h);
        let steps = h.slider_steps().expect("steps defined");
        for i in 0..steps {
            let pos = i as f32 / steps as f32;
            let mut s1 = Settings::default();
            let mut s2 = Settings::default();
            s1.horizon.hdr = HdrMode::On;
            s2.horizon.hdr = HdrMode::On;
            h.set_slider(&mut s1, pos);

            item.step_slider(&mut s1, true, 200.0, &out);
            let next_pos = (i + 1) as f32 / steps as f32;
            h.set_slider(&mut s2, next_pos);
            assert_eq!(
                item.slider(&s1),
                item.slider(&s2),
                "{h:?} step forward from {i}"
            );
        }
        for i in 1..=steps {
            let pos = i as f32 / steps as f32;
            let mut s1 = Settings::default();
            let mut s2 = Settings::default();
            s1.horizon.hdr = HdrMode::On;
            s2.horizon.hdr = HdrMode::On;
            h.set_slider(&mut s1, pos);

            item.step_slider(&mut s1, false, 200.0, &out);
            let prev_pos = (i - 1) as f32 / steps as f32;
            h.set_slider(&mut s2, prev_pos);
            assert_eq!(
                item.slider(&s1),
                item.slider(&s2),
                "{h:?} step backward from {i}"
            );
        }
    }
}
#[test]
#[ignore = "daily"]
fn hdr_sliders_step_through_every_value_they_can_be_set_to() {
    let out = offering(true, None);
    let value = |h: H, s: &Settings| match h {
        H::HdrPaperWhite => s.horizon.hdr_paper_white,
        H::HdrPeak => s.horizon.hdr_peak,
        H::HdrBlackLevel => s.horizon.hdr_black_level,
        H::HdrUiBrightness => s.horizon.hdr_ui_nits,
        _ => unreachable!(),
    };
    let fresh = || {
        let mut s = Settings::default();
        s.horizon.hdr = HdrMode::On;
        s
    };
    for h in [
        H::HdrPaperWhite,
        H::HdrPeak,
        H::HdrBlackLevel,
        H::HdrUiBrightness,
    ] {
        // Everything a drag can land on, each read back where the slider puts it.
        // `set_slider` overwrites only this slider's field, so both settings are reused.
        let mut set = std::collections::BTreeSet::new();
        let (mut s, mut again) = (fresh(), fresh());
        for i in 0..=10_000 {
            h.set_slider(&mut s, i as f32 / 10_000.0);
            let v = value(h, &s);
            set.insert(v);
            h.set_slider(&mut again, h.slider(&s).unwrap());
            assert_eq!(value(h, &again), v, "{h:?} round trip");
        }
        // Everything a key or the controller reaches, from the bottom to the top.
        let mut s = fresh();
        h.set_slider(&mut s, 0.0);
        let mut stepped = std::collections::BTreeSet::from([value(h, &s)]);
        for _ in 0..h.slider_steps().unwrap() {
            Item::Horizon(h).step_slider(&mut s, true, 200.0, &out);
            stepped.insert(value(h, &s));
        }
        assert_eq!(stepped, set, "{h:?}");
    }
    // Auto, then 10..480 by 10; Auto, then 200..2000 by 50 and 2500..10 000 by 500;
    // 0..1 nit by 0.01 with 0 no lift.
    let mut s = fresh();
    let reach = |h: H, s: &mut Settings| {
        h.set_slider(s, 0.0);
        let mut all = vec![value(h, s)];
        for _ in 0..h.slider_steps().unwrap() {
            Item::Horizon(h).step_slider(s, true, 200.0, &out);
            all.push(value(h, s));
        }
        all
    };
    let paper: Vec<u32> = std::iter::once(0).chain((10..=480).step_by(10)).collect();
    assert_eq!(reach(H::HdrPaperWhite, &mut s), paper);
    let peak: Vec<u32> = std::iter::once(0)
        .chain((200..=2000).step_by(50))
        .chain((2500..=10_000).step_by(500))
        .collect();
    assert_eq!(reach(H::HdrPeak, &mut s), peak);
    assert_eq!(
        reach(H::HdrBlackLevel, &mut s),
        (0..=100).collect::<Vec<u32>>()
    );
}
/// Horizon's graphics captions are English sentences that the language table keys by
/// themselves, so a caption, description or value that is not in `en_us.json` shows in
/// English in every language. Every text the screen shows, with each setting cycled
/// through its values (#1927).
#[test]
fn every_graphics_text_is_in_the_language_table() {
    let (_, missed) = lang::scoped(lang::Language::load(&[], "de_de"), || {
        for hdr in HdrMode::ALL {
            let mut s = Settings::default();
            s.horizon.hdr = hdr;
            s.horizon.taa = true;
            for _ in 0..8 {
                for (page, groups) in rows() {
                    lang::get(page.name());
                    lang::get(page.about());
                    for (group, rows) in groups {
                        lang::get(group);
                        for row in rows {
                            // Vanilla's captions are vanilla's keys, not loaded here.
                            if let Item::Horizon(_) = row.item {
                                row.item.label(&s, &NONE);
                            }
                            let text = description(row.item, &s, &NONE, row.text);
                            lang::get(text);
                            lang::get(row.cost.label());
                            if let Some(why) = row.item.blocked(&s, &NONE) {
                                lang::get(why);
                            }
                            if let Item::Horizon(h) = row.item {
                                h.cycle(&mut s, false, &NONE);
                            }
                        }
                    }
                }
            }
        }
        for text in [
            "Search options",
            "Results for \"%s\"",
            "No settings match.",
            "Undo",
            "Done",
            "Only with the default resource pack.",
            MESH_MEMORY,
        ] {
            lang::get(text);
        }
        // Every reason GPU Culling's switch can give, whatever this device offers.
        use crate::graphics::GpuCullingOffer as O;
        for offer in [
            O::Unsupported,
            O::Software,
            O::OutOfMemory,
            O::Dx12,
            O::DeviceLost,
        ] {
            lang::get(offer.reason().unwrap());
        }
    });
    // `labelled` also looks up values that are already words in the language ("An") or
    // numbers with a unit ("12 chunks", "Auto (8)"); those are not keys, and "FSR 3.1" is
    // a name.
    let missed: Vec<_> = missed
        .into_iter()
        .filter(|m| !m.starts_with(|c: char| c.is_ascii_digit()) && !m.starts_with("Auto ("))
        .filter(|m| !["An", "Aus", "FSR 3.1", "key.keyboard.unknown"].contains(&m.as_str()))
        .collect();
    assert_eq!(missed, Vec::<String>::new());
}
/// Horizon's captions join label and value with the language's `options.generic_value` and
/// `options.percent_value`, as vanilla's beside them on the same page do (#6072). The
/// templates are 26.3's.
#[test]
fn horizon_captions_use_the_languages_separator() {
    struct Vanilla;
    impl lang::ResourceSource for Vanilla {
        fn read(&self, path: &str) -> Option<Vec<u8>> {
            let (generic, percent) = match path {
                "assets/minecraft/lang/en_us.json" => ("%s: %s", "%s: %s%%"),
                "assets/minecraft/lang/fr_fr.json" => ("%s : %s", "%s : %s %%"),
                "assets/minecraft/lang/zh_cn.json" => ("%s：%s", "%s：%s%%"),
                "assets/minecraft/lang/en_ud.json" => ("%2$s :%1$s", "%s: %s%%"),
                _ => return None,
            };
            serde_json::to_vec(&serde_json::json!({
                "options.generic_value": generic,
                "options.percent_value": percent,
            }))
            .ok()
        }
    }
    let mut s = Settings::default();
    s.horizon.leaf_culling = LeafCullingMode::Hollow;
    s.horizon.resolution_scale = 75;
    for (code, leaf, scale) in [
        ("en_us", "Leaf Culling: Hollow", "Resolution Scale: 75%"),
        // Value first.
        ("en_ud", "Hollow :Leaf Culling", "Resolution Scale: 75%"),
    ]
    .map(|(code, leaf, scale)| (code, leaf.to_owned(), scale.to_owned()))
    .into_iter()
    .chain(
        [("fr_fr", " : ", " %"), ("zh_cn", "：", "%")].map(|(code, colon, percent)| {
            let text = |key| bundled(code, key);
            (
                code,
                format!("{}{colon}{}", text("Leaf Culling"), text("Hollow")),
                format!("{}{colon}75{percent}", text("Resolution Scale")),
            )
        }),
    ) {
        let (shown, _) = lang::scoped(lang::Language::load(&[&Vanilla], code), || {
            (
                Item::Horizon(H::LeafCulling).label(&s, &NONE).plain(),
                Item::Horizon(H::ResolutionScale).label(&s, &NONE).plain(),
            )
        });
        assert_eq!(shown, (leaf, scale), "{code}");
    }
}
/// Leaf Culling, Frame Generation and Shadow Cache came with English captions only (#1927).
#[test]
fn newer_graphics_settings_are_translated() {
    let mut s = Settings::default();
    s.horizon.leaf_culling = LeafCullingMode::Hollow;
    s.horizon.entity_culling = EntityCullingMode::Asynchronous;
    s.horizon.particle_culling = ParticleCullingMode::Asynchronous;
    for code in ["de_de", "pl_pl", "uk_ua", "zh_cn", "fr_fr"] {
        let (shown, _) = lang::scoped(lang::Language::load(&[], code), || {
            let item = |h| Item::Horizon(h);
            (
                item(H::LeafCulling).label(&s, &NONE).plain(),
                item(H::EntityCulling).label(&s, &NONE).plain(),
                lang::get(description(item(H::LeafCulling), &s, &NONE, "")),
                item(H::ParticleCulling).label(&s, &NONE).plain(),
                lang::get(description(item(H::ParticleCulling), &s, &NONE, "")),
            )
        });
        let text = |key| bundled(code, key);
        let label = |name, value| format!("{}: {}", text(name), text(value));
        assert_eq!(
            shown,
            (
                label("Leaf Culling", "Hollow"),
                label("Entity Culling", "Asynchronous"),
                text("Drops faces between leaves: faster, but gaps look through."),
                label("Particle Culling", "Asynchronous"),
                text(
                    "Skips offscreen, subpixel and terrain-hidden particles with less render-thread work."
                ),
            ),
            "{code}"
        );
    }
}

#[test]
fn terrain_pipeline_setting_reflects_offer_and_autotune_pick() {
    use crate::graphics::{
        MeshPipelineAutoPick, MeshPipelineOffer, offer_flat_pipeline, offer_mesh_pipeline,
        set_mesh_pipeline_auto_pick,
    };

    let mut s = Settings::default();
    s.horizon.preset = Preset::Balanced;
    let item = Item::Horizon(H::TerrainPipeline);

    // Even without mesh shaders, Auto/MDI/Flat remain available (Mesh falls back to MDI label).
    offer_mesh_pipeline(MeshPipelineOffer::Unsupported);
    offer_flat_pipeline(true);
    set_mesh_pipeline_auto_pick(MeshPipelineAutoPick::Unknown);
    assert!(item.blocked(&s, &NONE).is_none());
    s.horizon.terrain_pipeline = TerrainPipelineMode::Mesh;
    assert_eq!(item.label(&s, &NONE).plain(), "Terrain Pipeline: MDI");
    // Cycling from an unavailable saved Mesh choice starts from the displayed MDI value.
    item.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Flat);
    assert_eq!(s.horizon.preset, Preset::Balanced);
    s.horizon.terrain_pipeline = TerrainPipelineMode::Mesh;
    item.cycle(&mut s, true, [854, 480], &NONE);
    assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Auto);
    assert_eq!(s.horizon.preset, Preset::Balanced);
    // When Flat is also unavailable, saved Flat displays MDI and cycles only Auto <-> MDI.
    offer_flat_pipeline(false);
    s.horizon.terrain_pipeline = TerrainPipelineMode::Flat;
    assert_eq!(item.label(&s, &NONE).plain(), "Terrain Pipeline: MDI");
    item.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Auto);
    offer_flat_pipeline(true);

    s.horizon.terrain_pipeline = TerrainPipelineMode::Auto;
    set_mesh_pipeline_auto_pick(MeshPipelineAutoPick::Flat);
    assert_eq!(
        item.label(&s, &NONE).plain(),
        "Terrain Pipeline: Auto (Flat)"
    );
    // Cycling without mesh shaders visits Auto -> MDI -> Flat -> Auto.
    item.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Mdi);
    item.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Flat);
    item.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Auto);

    // When mesh shaders are offered, Auto displays any measured pick and cycles all 4 modes.
    offer_mesh_pipeline(MeshPipelineOffer::Offered);
    set_mesh_pipeline_auto_pick(MeshPipelineAutoPick::Unknown);
    assert_eq!(item.label(&s, &NONE).plain(), "Terrain Pipeline: Auto");
    set_mesh_pipeline_auto_pick(MeshPipelineAutoPick::Mdi);
    assert_eq!(
        item.label(&s, &NONE).plain(),
        "Terrain Pipeline: Auto (MDI)"
    );
    set_mesh_pipeline_auto_pick(MeshPipelineAutoPick::Mesh);
    assert_eq!(
        item.label(&s, &NONE).plain(),
        "Terrain Pipeline: Auto (Mesh)"
    );

    item.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Mdi);
    assert_eq!(item.label(&s, &NONE).plain(), "Terrain Pipeline: MDI");

    item.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Flat);
    assert_eq!(item.label(&s, &NONE).plain(), "Terrain Pipeline: Flat");

    item.cycle(&mut s, false, [854, 480], &NONE);
    assert_eq!(s.horizon.terrain_pipeline, TerrainPipelineMode::Mesh);
    assert_eq!(
        item.label(&s, &NONE).plain(),
        "Terrain Pipeline: Mesh Shaders"
    );

    // Restore clean global state.
    offer_mesh_pipeline(MeshPipelineOffer::Unsupported);
    offer_flat_pipeline(true);
    set_mesh_pipeline_auto_pick(MeshPipelineAutoPick::Unknown);
}

#[test]
fn set_key_runs_the_graphics_screen_side_effects() {
    let mut s = Settings::default();
    // Preset applies its table (vanilla and Horizon settings) just like cycling Preset.
    set_key(&mut s, "preset", "performance").unwrap();
    assert_eq!(s.horizon.preset, Preset::Performance);
    let mut expected = Settings::default();
    crate::graphics::apply_preset(Preset::Performance, &mut expected);
    assert_eq!(s.render_distance, expected.render_distance);
    assert_eq!(s.horizon.lod_distance, expected.horizon.lod_distance);

    // Changing a presetless setting keeps the preset; a preset-controlled one marks Custom.
    set_key(&mut s, "shadowCache", "false").unwrap();
    assert!(!s.horizon.shadow_cache);
    set_key(&mut s, "simpleDistantDecorations", "16").unwrap();
    assert_eq!(s.horizon.simple_distant_decorations, 16);
    assert_eq!(s.horizon.preset, Preset::Performance);
    set_key(&mut s, "fog", "false").unwrap();
    assert!(!s.horizon.fog);
    assert_eq!(s.horizon.preset, Preset::Custom);

    // Upscaling turns TAA on and clears FXAA/MSAA; turning TAA off resets upscaling.
    set_key(&mut s, "msaa4x", "true").unwrap();
    assert!(s.horizon.msaa4x && !s.horizon.fxaa && !s.horizon.taa);
    set_key(&mut s, "upscaling", "quality").unwrap();
    assert_eq!(s.horizon.upscaling, Upscaling::Quality);
    assert!(s.horizon.taa && !s.horizon.fxaa && !s.horizon.msaa4x);
    set_key(&mut s, "fxaa", "true").unwrap();
    assert!(s.horizon.fxaa && !s.horizon.taa && !s.horizon.msaa4x);
    assert_eq!(s.horizon.upscaling, Upscaling::Native);

    // HDR and GraphicsApi clear their startup/watchdog holds, and GraphicsApi syncs options.txt.
    s.horizon.hdr_failed_start = Some("driver".into());
    s.horizon.safe_start = Some("driver".into());
    set_key(&mut s, "hdr", "auto").unwrap();
    assert_eq!(s.horizon.hdr, HdrMode::Auto);
    assert!(s.horizon.hdr_failed_start.is_none());
    assert!(s.horizon.safe_start.is_none());

    s.horizon.watchdog_api = Some(GraphicsApi::OpenGl);
    s.horizon.watchdog_driver = Some("driver".into());
    set_key(&mut s, "graphicsApi", "vulkan").unwrap();
    assert_eq!(s.horizon.api, GraphicsApi::Vulkan);
    assert!(s.horizon.watchdog_api.is_none());
    assert!(s.horizon.watchdog_driver.is_none());
    assert_eq!(s.file.name("preferredGraphicsBackend"), "vulkan");

    // Unknown keys, invalid values, and internal hold keys are rejected.
    assert!(set_key(&mut s, "notAKey", "true").is_err());
    assert!(set_key(&mut s, "fog", "maybe").is_err());
    assert!(set_key(&mut s, "watchdogApi", "vulkan").is_err());
    assert!(set_key(&mut s, "pickedShaderPack", "pack.zip").is_err());
    // Nor through a `:` in the key, which would make the line another key's.
    assert!(set_key(&mut s, "safeStart:x", "y").is_err());
    assert!(set_key(&mut s, "pickedShaderPack:horizon", "x").is_err());
    assert!(s.horizon.safe_start.is_none());

    // One option set leaves the others as they are, a Workers value past the file's 64
    // (the screen's slider goes to the machine's threads) too.
    s.horizon.workers = 128;
    set_key(&mut s, "fog", "true").unwrap();
    assert!(s.horizon.fog);
    assert_eq!(s.horizon.workers, 128);
}

#[test]
fn render_distance_warns_about_mesh_memory_past_48_chunks() {
    use crate::hud::{HudAtlas, HudBatch};
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        "/nonexistent".into(),
    ))
    .unwrap();
    let mut ui = ui();
    let mut s = Settings::default();
    let mut strip = |distance, lod| {
        s.render_distance = distance;
        s.horizon.lod_distance = lod;
        let mut batch = HudBatch::scratch([1708, 960]);
        let size = (batch.width, batch.height);
        let at = ui.point_at(&s, size, Item::Vanilla(Opt::RenderDistance));
        ui.draw_test_frame(&s, &mut batch, &atlas, at, false, None, &mut |_, _| {});
        crate::widgets::end_frame(crate::widgets::generation() + 1);
        let dock = Columns::of(size.0, size.1).dock;
        let note = crate::widgets::last_labelled()
            .into_iter()
            .find(|w| [w.x, w.y, w.w, w.h] == dock)
            .unwrap()
            .label;
        let lines = atlas.font.split(&Text::literal(&note), dock[2] - 24.0);
        assert!(lines.len() <= 2, "truncated description: {note}");
        note
    };
    lang::scoped(lang::Language::load(&[], "en_us"), || {
        let normal = strip(48, 0);
        assert!(normal.starts_with("Full-detail terrain range."));
        let warning = strip(49, 0);
        assert!(warning.contains("~2 GB"), "{warning}");
        assert!(warning.contains("LOD Distance"), "{warning}");
        let far = strip(128, 256);
        assert!(far.contains("~16 GB"), "{far}");
        assert_eq!(strip(32, 256), normal);
    });
    lang::scoped(lang::Language::load(&[], "de_de"), || {
        let warning = strip(64, 0);
        assert!(warning.contains("~4 GB"), "{warning}");
        assert!(warning.contains("LOD-Weite"), "{warning}");
    });
}

#[test]
fn lod_zoom_detail_is_in_distant_terrain_settings_not_extras_page() {
    let distant = rows()
        .into_iter()
        .find(|(page, _)| *page == Page::Performance)
        .and_then(|(_, groups)| {
            groups
                .into_iter()
                .find(|(name, _)| *name == "Distant terrain")
                .map(|(_, items)| items)
        })
        .expect("Distant terrain group on Performance page");
    assert!(
        distant
            .iter()
            .any(|s| s.item == Item::Extra(crate::extras::Item::LodZoomDetail))
    );
    assert!(
        !crate::extras::rows()
            .into_iter()
            .any(|r| r == Ok(crate::extras::Item::LodZoomDetail))
    );
}

#[test]
fn lod_disk_cache_is_in_distant_terrain_settings() {
    let distant = rows()
        .into_iter()
        .find(|(page, _)| *page == Page::Performance)
        .and_then(|(_, groups)| {
            groups
                .into_iter()
                .find(|(name, _)| *name == "Distant terrain")
                .map(|(_, items)| items)
        })
        .expect("Distant terrain group on Performance page");
    assert!(
        distant
            .iter()
            .any(|s| s.item == Item::Horizon(H::LodDiskCache))
    );
    assert_eq!(graphics_key_item("lodDiskCacheMiB"), Some(H::LodDiskCache));
    // `options-set` takes every choice, the default too.
    let mut s = Settings::default();
    for (value, mib) in [
        ("2048", 2048),
        ("512", 512),
        ("0", 0),
        ("unlimited", u32::MAX),
    ] {
        set_key(&mut s, "lodDiskCacheMiB", value).expect(value);
        assert_eq!(s.horizon.lod_disk_cache_mib, mib);
    }
}
