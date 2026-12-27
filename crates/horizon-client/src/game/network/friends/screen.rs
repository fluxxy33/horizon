//! Play with Friends: Horizon's own sharing of the open world behind an
//! invite code (`game/network/friends.rs`). The pause menu's Friends button, the icon
//! vanilla's PauseScreen already has, opens it. It is drawn the way a mod adds
//! a screen to vanilla: the menu background, a centred title and text, the code
//! in a text field's frame, the players' heads as the tab list draws them,
//! vanilla's buttons and Done in the footer.
use horizon_client::{
    hud::{HudAtlas, HudBatch, rgba},
    hud_layout,
    multiplayer::wrap,
    tab_list,
    text::Text,
    ui,
};

/// The English title: the fallback of [`title`], and what the screen's widgets are named by.
pub const TITLE: &str = "Play with Friends";
/// A string of this screen: the language table's, or the English text.
fn tr(key: &str, english: &str) -> String {
    horizon_client::lang::get_or(key, english)
}
/// The title in the current language.
pub fn title() -> String {
    tr("horizon.friends.title", TITLE)
}
/// Who can reach the host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Reachable {
    /// Still finding out: there is no code yet.
    #[default]
    Finding,
    Anywhere,
    /// Only the host's network and VPNs.
    Network,
}
/// A player in the world besides the host.
#[derive(Clone, Debug)]
pub struct Guest {
    pub name: String,
    /// The skin's texture in the atlas.
    pub skin: String,
}
/// What the screen shows (game/network/friends.rs fills it).
#[derive(Clone, Debug, Default)]
pub struct FriendsView {
    /// A singleplayer world (not a server): sharing is offered.
    pub shown: bool,
    pub sharing: bool,
    pub code: Option<String>,
    pub reachable: Reachable,
    /// What to do when friends on the internet can't join, and what the relay says.
    pub detail: String,
    /// Where the troubleshooting is, when they can't.
    pub help: Option<String>,
    pub guests: Vec<Guest>,
    pub notice: Option<String>,
    /// The code was just copied.
    pub copied: bool,
}

/// A button's action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Share,
    Copy,
    Stop,
    /// Open the troubleshooting page.
    Help,
    Done,
}

fn grey() -> u32 {
    rgba(160, 160, 160, 255)
}
const WHITE: u32 = u32::MAX;
/// The state line and its colour: `ChatFormatting.GREEN`, `GOLD` and grey.
fn state(reachable: Reachable) -> (String, u32) {
    match reachable {
        Reachable::Finding => (
            tr(
                "horizon.friends.finding_route",
                "Finding how friends can reach you…",
            ),
            grey(),
        ),
        Reachable::Anywhere => (
            tr("horizon.friends.anywhere", "Friends anywhere can join"),
            rgba(85, 255, 85, 255),
        ),
        Reachable::Network => (
            tr(
                "horizon.friends.network_only",
                "Only friends on your network or VPN can join",
            ),
            rgba(255, 170, 0, 255),
        ),
    }
}
fn hint() -> String {
    tr(
        "horizon.friends.hint",
        "Friends paste the code after the title screen's Friends button, in Direct Connection, or on the launcher's Play page.",
    )
}

struct Button {
    x: f32,
    y: f32,
    w: f32,
    label: String,
    action: Action,
    active: bool,
}

/// A player's head, 8 pixels as in the tab list, and name.
struct Row {
    x: f32,
    y: f32,
    name: String,
    /// None: the count of the players there is no room for.
    skin: Option<String>,
}
const ROW: f32 = 12.0;
/// The state line's square.
const DOT: f32 = 5.0;

#[derive(Default)]
struct Page {
    /// Centred: text, colour, y.
    lines: Vec<(String, u32, f32)>,
    /// The state line's square: x, y, colour.
    dot: Option<(f32, f32, u32)>,
    /// Around the code.
    frame: Option<[f32; 4]>,
    rows: Vec<Row>,
    buttons: Vec<Button>,
}

fn layout(atlas: &HudAtlas, (w, h): (f32, f32), view: &FriendsView) -> Page {
    let width = (w - 12.0).min(310.0);
    let cx = (w / 2.0).floor();
    let left = (cx - width / 2.0).floor();
    // HeaderAndFooterLayout's footer.
    let bottom = h - 33.0;
    let mut page = Page::default();
    let mut y = 32.0;
    let add = |lines: &mut Vec<(String, u32, f32)>, text: &str, color: u32, y: &mut f32| {
        for line in wrap(text, width, atlas) {
            lines.push((line, color, *y));
            *y += 10.0;
        }
    };
    if view.sharing {
        let (text, color) = state(view.reachable);
        let half = HudBatch::text_width(atlas, &text) / 2.0;
        page.dot = Some(((cx - half).floor() - DOT - 4.0, y + 1.0, color));
        page.lines.push((text, color, y));
        y += 12.0;
        if !view.detail.is_empty() {
            add(&mut page.lines, &view.detail, grey(), &mut y);
        }
        if let Some(notice) = &view.notice {
            add(&mut page.lines, notice, WHITE, &mut y);
        }
        y += 2.0;
        if let Some(code) = &view.code {
            let top = y;
            y += 5.0;
            for line in code_lines(atlas, code, width - 10.0) {
                page.lines.push((line, WHITE, y));
                y += 10.0;
            }
            y += 4.0;
            page.frame = Some([left, top, width, y - top]);
            y += 4.0;
        }
        let half = ((width - 8.0) / 2.0).floor();
        page.buttons.push(Button {
            x: left,
            y,
            w: half,
            label: if view.copied {
                tr("horizon.friends.copied", "Copied")
            } else {
                tr("horizon.friends.copy_code", "Copy Code")
            },
            action: Action::Copy,
            active: view.code.is_some(),
        });
        page.buttons.push(Button {
            x: left + width - half,
            y,
            w: half,
            label: tr("horizon.friends.stop_sharing", "Stop Sharing"),
            action: Action::Stop,
            active: true,
        });
        y += 26.0;
        if view.guests.is_empty() {
            let none = tr("horizon.friends.none_yet", "No friends here yet.");
            add(&mut page.lines, &none, grey(), &mut y);
            // Where friends paste the code, while it fits above the footer.
            let hint = hint();
            if y + 10.0 * wrap(&hint, width, atlas).len() as f32 <= bottom {
                add(&mut page.lines, &hint, grey(), &mut y);
            }
        } else {
            let here = tr("horizon.friends.here_now", "Here now: %s").replacen(
                "%s",
                &view.guests.len().to_string(),
                1,
            );
            add(&mut page.lines, &here, WHITE, &mut y);
            y += 2.0;
            // Two columns; the last cell counts who has no room above the footer.
            let cells = 2 * ((bottom - y) / ROW).max(0.0) as usize;
            // A small window shows the players rather than the advice above them.
            if cells == 0 && !view.detail.is_empty() {
                let short = FriendsView {
                    detail: String::new(),
                    ..view.clone()
                };
                return layout(atlas, (w, h), &short);
            }
            let all = view.guests.len();
            let shown = if all > cells {
                cells.saturating_sub(1)
            } else {
                all
            };
            let cell = |i: usize| {
                let x = left + 4.0 + (i % 2) as f32 * (width / 2.0).floor();
                (x, y + (i / 2) as f32 * ROW)
            };
            for (i, guest) in view.guests.iter().take(shown).enumerate() {
                let (x, y) = cell(i);
                page.rows.push(Row {
                    x,
                    y,
                    name: guest.name.clone(),
                    skin: Some(guest.skin.clone()),
                });
            }
            if shown < all && cells > 0 {
                let (x, y) = cell(shown);
                page.rows.push(Row {
                    x,
                    y,
                    name: format!("+{}", all - shown),
                    skin: None,
                });
            }
        }
    } else {
        y += 8.0;
        add(
            &mut page.lines,
            &tr(
                "horizon.friends.share_intro",
                "Share this world behind an invite code: it opens to LAN, and friends on the internet join with the code. No server of ours is involved.",
            ),
            WHITE,
            &mut y,
        );
        y += 4.0;
        add(&mut page.lines, &hint(), grey(), &mut y);
        page.buttons.push(Button {
            x: cx - 100.0,
            y: y + 8.0,
            w: 200.0,
            label: tr("horizon.friends.start_sharing", "Start Sharing"),
            action: Action::Share,
            active: view.shown,
        });
    }
    // Done, beside Troubleshooting when friends on the internet can't reach the host.
    let help = view.sharing && view.help.is_some();
    if help {
        page.buttons.push(Button {
            x: cx - 154.0,
            y: h - 27.0,
            w: 150.0,
            label: tr("horizon.friends.troubleshooting", "Troubleshooting..."),
            action: Action::Help,
            active: true,
        });
    }
    page.buttons.push(Button {
        x: if help { cx + 4.0 } else { cx - 100.0 },
        y: h - 27.0,
        w: if help { 150.0 } else { 200.0 },
        label: "gui.done".to_owned(),
        action: Action::Done,
        active: true,
    });
    page
}
/// The code's groups packed into lines of at most `width`.
fn code_lines(atlas: &HudAtlas, code: &str, width: f32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for group in code.split('-') {
        match lines.last_mut() {
            Some(l) if HudBatch::text_width(atlas, &format!("{l}-{group}")) <= width => {
                l.push('-');
                l.push_str(group);
            }
            _ => lines.push(group.to_owned()),
        }
    }
    lines
}
fn label(key: &str) -> Text {
    if key.starts_with("gui.") {
        Text::translate(key, &[])
    } else {
        Text::literal(key)
    }
}
pub fn draw(
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    cursor: (f32, f32),
    view: &FriendsView,
    in_world: bool,
    phases: &mut dyn FnMut(horizon_client::screen_draw::RenderPhase, &mut HudBatch),
) {
    let (w, h) = (batch.width, batch.height);
    ui::menu_background(batch, atlas, 0.0, 0.0, w, h, in_world);
    phases(horizon_client::screen_draw::RenderPhase::Background, batch);
    let title = Text::literal(title());
    let tw = atlas.font.width_text(&title);
    batch.text_styled(atlas, &title, ((w - tw) / 2.0).floor(), 15.0, WHITE, true);
    let page = layout(atlas, (w, h), view);
    if let Some([x, y, w, h]) = page.frame {
        ui::nine_slice(
            batch,
            atlas,
            "gui/sprites/widget/text_field",
            x,
            y,
            w,
            h,
            WHITE,
        );
    }
    if let Some((x, y, color)) = page.dot {
        batch.fill(atlas, x, y, DOT, DOT, color);
    }
    for (line, color, y) in page.lines {
        let lw = HudBatch::text_width(atlas, &line);
        batch.text(atlas, &line, ((w - lw) / 2.0).floor(), y, color, true);
    }
    let mut faces = Vec::new();
    for row in page.rows {
        if let Some(skin) = &row.skin {
            let (x, y) = (row.x as i32, row.y as i32);
            tab_list::face(&mut faces, skin, x, y, 8, true, false, WHITE);
        }
        batch.text(atlas, &row.name, row.x + 11.0, row.y, WHITE, true);
    }
    hud_layout::paint(batch, atlas, &faces);
    for b in page.buttons {
        let hover = b.active && ui::hovered(cursor, b.x, b.y, b.w, 20.0);
        if matches!(b.action, Action::Done) {
            horizon_client::widgets::declare_action(
                horizon_client::widgets::Action::Done,
                [b.x, b.y, b.w, 20.0],
                b.active,
            );
        }
        ui::button(
            batch,
            atlas,
            b.x,
            b.y,
            b.w,
            20.0,
            &label(&b.label),
            b.active,
            hover,
        );
    }
    phases(horizon_client::screen_draw::RenderPhase::Foreground, batch);
}
/// The button under a click, if it is active.
pub fn click(
    atlas: &HudAtlas,
    size: (f32, f32),
    cursor: (f32, f32),
    view: &FriendsView,
) -> Option<Action> {
    layout(atlas, size, view)
        .buttons
        .into_iter()
        .find(|b| b.active && ui::hovered(cursor, b.x, b.y, b.w, 20.0))
        .map(|b| b.action)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atlas() -> HudAtlas {
        HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
            (std::path::Path::new("/nonexistent/horizon-test-assets")).to_owned(),
        ))
        .unwrap()
    }

    #[test]
    fn share_then_copy_and_stop() {
        let atlas = atlas();
        let size = (427.0, 240.0);
        let idle = FriendsView {
            shown: true,
            ..FriendsView::default()
        };
        let buttons = layout(&atlas, size, &idle).buttons;
        let share = buttons.iter().find(|b| b.action == Action::Share).unwrap();
        assert_eq!(
            click(&atlas, size, (share.x + 1.0, share.y + 1.0), &idle),
            Some(Action::Share)
        );
        let sharing = FriendsView {
            shown: true,
            sharing: true,
            ..FriendsView::default()
        };
        let buttons = layout(&atlas, size, &sharing).buttons;
        let copy = buttons.iter().find(|b| b.action == Action::Copy).unwrap();
        assert!(!copy.active, "nothing to copy before the code");
        let with_code = FriendsView {
            code: Some("0B33K-Q405Q-1Z5CV-X6NHY-R12N0-VK8T1-60N00-RA134-952PE-1HA08-910P0-K5M01-ST1NB-JDTB6-K4W1P-0".into()),
            reachable: Reachable::Network,
            detail: "For friends on the internet: turn on UPnP on your router, or forward TCP port 25580 to this computer. This computer's address: 10.0.0.2.".into(),
            help: Some("https://example.invalid/help".into()),
            ..sharing
        };
        let buttons = layout(&atlas, size, &with_code).buttons;
        for action in [Action::Copy, Action::Stop, Action::Help, Action::Done] {
            let b = buttons.iter().find(|b| b.action == action).unwrap();
            assert_eq!(
                click(&atlas, size, (b.x + 1.0, b.y + 1.0), &with_code),
                Some(action)
            );
        }
    }

    #[test]
    fn a_server_offers_no_sharing() {
        let atlas = atlas();
        let view = FriendsView::default();
        let buttons = layout(&atlas, (427.0, 240.0), &view).buttons;
        let share = buttons.iter().find(|b| b.action == Action::Share).unwrap();
        assert!(!share.active);
    }

    /// From the smallest window up, whatever there is to say: nothing under the footer, and
    /// each player listed or counted.
    #[test]
    fn everybody_is_listed_or_counted_above_the_footer() {
        let atlas = atlas();
        for size in [(320.0, 240.0), (427.0, 240.0), (640.0, 360.0)] {
            for guests in [0, 1, 2, 7, 40] {
                for detail in ["", &"what to do about it ".repeat(12)] {
                    let view = FriendsView {
                        shown: true,
                        sharing: true,
                        code: Some(["0B33K"; 16].join("-")),
                        reachable: Reachable::Network,
                        detail: detail.to_owned(),
                        guests: (0..guests)
                            .map(|i| Guest {
                                name: format!("Player{i}"),
                                skin: String::new(),
                            })
                            .collect(),
                        ..FriendsView::default()
                    };
                    let page = layout(&atlas, size, &view);
                    let bottom = size.1 - 33.0;
                    assert!(page.lines.iter().all(|(_, _, y)| y + 8.0 <= bottom));
                    assert!(page.rows.iter().all(|r| r.y + 8.0 <= bottom));
                    let listed = page.rows.iter().filter(|r| r.skin.is_some()).count();
                    let counted: usize = page
                        .rows
                        .iter()
                        .filter(|r| r.skin.is_none())
                        .map(|r| r.name[1..].parse::<usize>().unwrap())
                        .sum();
                    assert_eq!(listed + counted, guests, "{size:?} {detail:?}");
                    if guests <= 7 && detail.is_empty() {
                        assert_eq!(counted, 0, "a full world fits: {size:?}");
                    }
                }
            }
        }
    }
}
