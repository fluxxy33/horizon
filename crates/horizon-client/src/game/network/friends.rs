// game-module-cfg: feature = "friends"
//! Play with friends, host side: "Start Sharing" on the Play with Friends
//! screen (`screen`, the pause menu's Friends button) opens the world to LAN if
//! it isn't (with Open to LAN's defaults) and shares that port behind an
//! invite code (horizon-friends). The code holds this computer's addresses
//! and the key, so friends join with no server of ours; a relay the player
//! configured adds a short code and a fallback. The integrated server is the
//! LAN one, unchanged: tunnelled guests are LAN guests that connect from the
//! loopback address. The joining side is horizon-friends' (`game`), registered by
//! horizon-official.
use super::{Game, lan::LanSettings};
use horizon_client::{Result, hud::HudBatch, lang, text::Text};
use horizon_friends::{
    Host, HostConfig, HostEvent, HostState, PathMode, host::DEFAULT_PORT, reach, stun,
};
use horizon_protocol::{GAME_VERSION, PROTOCOL_VERSION};
use std::time::{Duration, Instant};

#[path = "friends/screen.rs"]
mod screen;

use screen::{self as friends_screen, Action, FriendsView, Guest, Reachable};
pub use screen::{Setup, TITLE, title};

pub(super) struct Sharing {
    host: Host,
    /// Sharing opened the world to LAN, so stopping closes it again.
    opened_lan: bool,
    code: Option<String>,
    /// Wrong codes tried so far.
    wrong: u32,
    notice: Option<String>,
    copied: Option<(Action, Instant)>,
    /// The next code goes to the clipboard: it was asked for on the screen.
    copy_next: bool,
    /// Sessions carried directly and through the relay so far.
    paths: (u32, u32),
}

pub const HELP: &[&str] = &[
    "friends host                   share the open world behind an invite code",
    "friends stop                   stop sharing",
    "friends status                 the code, how friends reach this host, the guests",
];

/// `HORIZON_STUN_SERVERS`, else `friendsStun` in horizon.txt, else the defaults.
fn stun_servers() -> Vec<String> {
    if std::env::var_os("HORIZON_STUN_SERVERS").is_some() {
        return stun::servers_from_env();
    }
    let dir = std::env::current_dir().unwrap_or_default();
    match horizon_client::ui_theme::preference(&dir, "friendsStun") {
        Some(list) => stun::parse_servers(&list),
        None => stun::servers_from_env(),
    }
}

fn env_flag(name: &str, default: bool) -> bool {
    std::env::var(name).map_or(default, |v| v != "0")
}

/// The `_id` of the address in the handshake packet the official game opens a connection with.
fn java_id(packet: &[u8]) -> Option<String> {
    use horizon_protocol::packets::handshake;
    let (&id, payload) = packet.split_first()?;
    let intention = handshake::decode_intention(i32::from(id), payload, 1024).ok()?;
    handshake::connection_id(&intention.host)
}

/// What the screen says under who can join: what to do when friends on the
/// internet can't, and how the relay is doing.
fn friends_detail(state: &HostState, reachable: Reachable) -> String {
    let mut parts = Vec::new();
    match (&state.verdict, reachable) {
        (_, Reachable::Finding | Reachable::Anywhere) => {}
        (Some(reach::Verdict::LocalOnly { cgnat: true }), _) => parts.push(lang::get_or(
            "horizon.friends.shared_address",
            "Your provider or a second router shares your address, so opening a port isn't enough. Use Tailscale, ZeroTier or a relay.",
        )),
        _ => {
            parts.push(
                lang::get_or(
                    "horizon.friends.open_port",
                    "For friends on the internet: turn on UPnP on your router, or forward TCP port %s to this computer.",
                )
                .replacen("%s", &state.port.to_string(), 1),
            );
            if let Some(ip) = state.lan_ip {
                parts.push(
                    lang::get_or(
                        "horizon.friends.computer_address",
                        "This computer's address: %s.",
                    )
                    .replacen("%s", &ip.to_string(), 1),
                );
            }
        }
    }
    if let Some(short) = &state.short {
        parts.push(
            lang::get_or("horizon.friends.short_code", "Short code for the relay: %s").replacen(
                "%s",
                &short.to_string(),
                1,
            ),
        );
    }
    parts.extend(state.relay_problem.clone());
    parts.join(" ")
}

impl Game<'_> {
    /// The pause menu's Friends button: the settings start as the world has them.
    pub(super) fn open_friends(&mut self) {
        let state = match &self.integrated {
            Some(server) => server.call(|g| g.server_options()),
            None => Some(self.server_options()),
        };
        self.friends_setup = state.map_or_else(Setup::default, |s| Setup {
            mode: s.default_mode,
            hardcore: s.hardcore,
            commands: s.guest_commands,
            cheats: s.cheats,
        });
        self.set_screen(super::Screen::Friends);
    }

    /// The screen's Start Sharing: with its settings, and the code copied once it is ready.
    fn friends_share(&mut self) -> Result<()> {
        let setup = self.friends_setup;
        let commands = setup.guest_commands();
        self.friends_start_with(commands)?;
        if let Some(sharing) = self.friends.as_mut() {
            sharing.copy_next = true;
        }
        self.friends_on_server(move |g| {
            let now = g.server_options();
            // Open to LAN already, with a setting that changed here.
            if now.guest_commands != commands {
                g.lan_apply_settings(commands, !commands);
            }
            if now.default_mode != setup.mode {
                g.set_default_game_mode(setup.mode);
                g.update_game_mode_based_on_permission();
                // Without cheats it is forced on the host too, but it is for friends.
                g.set_owner_mode(now.personal_mode);
            }
        });
        Ok(())
    }

    /// Run `f` where the world is: on its server thread, or here.
    fn friends_on_server(&mut self, f: impl FnOnce(&mut Game<'_>) + Send + 'static) {
        match &self.integrated {
            Some(server) => {
                server.post(f);
            }
            None => f(self),
        }
    }

    /// Send a friend away, as `/kick` does.
    fn friends_kick(&mut self, id: u128) {
        self.friends_on_server(move |g| {
            if let Some(lan) = g.lan.as_mut()
                && let Some(conn) = lan.hub.guests.iter().find(|g| g.uuid == id).map(|g| g.conn)
            {
                let reason =
                    horizon_protocol::text::translatable("multiplayer.disconnect.kicked", &[]);
                lan.hub.kick(conn, reason);
            }
        });
    }

    /// Start sharing the open world, guests without commands.
    pub(super) fn friends_start(&mut self) -> Result<()> {
        self.friends_start_with(false)
    }
    fn friends_start_with(&mut self, guest_commands: bool) -> Result<()> {
        if self.friends.is_some() {
            return Ok(());
        }
        // Single player on its server thread shares that server, as Open to
        // LAN publishes it; another server can't be shared.
        if self.title.is_some() || (self.remote.is_some() && self.integrated.is_none()) {
            return Err("open a singleplayer world first".into());
        }
        let opened_lan = self.lan_port().is_none();
        if opened_lan {
            // As the world options screen has them: guests with commands choose their mode.
            self.lan_open(LanSettings {
                port: horizon_client::lan::available_port(),
                guest_commands,
                force_game_mode: !guest_commands,
            })?;
        }
        let port = self.lan_port().ok_or("the world isn't open to LAN")?;
        let host = match Host::start(HostConfig {
            lan: std::net::SocketAddr::from(([127, 0, 0, 1], port)),
            protocol: PROTOCOL_VERSION,
            game: GAME_VERSION.to_owned(),
            relay: horizon_client::net::friends_relay_setting(),
            path: PathMode::from_env(),
            port: std::env::var("HORIZON_FRIENDS_PORT")
                .ok()
                .and_then(|p| p.parse().ok())
                .unwrap_or(DEFAULT_PORT),
            reach: reach::Options {
                // HORIZON_FRIENDS_UPNP=0 leaves the router alone.
                map_port: env_flag("HORIZON_FRIENDS_UPNP", true),
                stun: stun_servers(),
                // Both ends on one machine (tests).
                loopback: env_flag("HORIZON_FRIENDS_LOOPBACK", false),
            },
            java_id,
        }) {
            Ok(h) => h,
            Err(e) => {
                if opened_lan {
                    self.lan_close(true);
                }
                return Err(e.into());
            }
        };
        self.friends = Some(Sharing {
            host,
            opened_lan,
            code: None,
            wrong: 0,
            notice: None,
            copied: None,
            copy_next: false,
            paths: (0, 0),
        });
        Ok(())
    }

    /// Stop sharing: the code ends (direct port closed, router mapping
    /// deleted); the world closes to LAN again if sharing opened it.
    pub(super) fn friends_stop(&mut self) {
        let Some(mut sharing) = self.friends.take() else {
            return;
        };
        sharing.host.stop();
        if sharing.opened_lan {
            self.lan_close(true);
        } else {
            self.system_message(Text::literal(lang::get_or(
                "horizon.friends.stopped",
                "Stopped sharing the invite code.",
            )));
        }
    }

    /// The LAN server is closing: the code goes with it.
    pub(super) fn friends_lan_closed(&mut self) {
        if let Some(mut sharing) = self.friends.take() {
            sharing.host.stop();
        }
    }

    /// New codes and sessions, once a tick and while the pause menu is drawn.
    pub(super) fn tick_friends(&mut self) {
        let Some(sharing) = self.friends.as_mut() else {
            return;
        };
        let mut announce = false;
        let mut copy = false;
        let mut stopped = None;
        for event in sharing.host.poll() {
            match event {
                HostEvent::Code(code) => {
                    if sharing.code.is_some() && sharing.wrong >= horizon_friends::host::MAX_WRONG {
                        sharing.notice = Some(lang::get_or(
                            "horizon.friends.short_code_changed",
                            "Someone kept trying a wrong short code, so it changed.",
                        ));
                        sharing.wrong = 0;
                    }
                    announce = sharing.code.is_none();
                    copy |= std::mem::take(&mut sharing.copy_next);
                    sharing.code = Some(code);
                }
                HostEvent::WrongCode { count } => {
                    sharing.wrong = count;
                    sharing.notice = Some(lang::get_or(
                        "horizon.friends.wrong_code",
                        "Someone tried a wrong code.",
                    ));
                }
                HostEvent::Connected { direct: true, .. } => sharing.paths.0 += 1,
                HostEvent::Connected { direct: false, .. } => sharing.paths.1 += 1,
                HostEvent::Disconnected { .. } => {}
                HostEvent::RelayStopped => {
                    let text = lang::get_or(
                        "horizon.friends.relay_stopped",
                        "Too many wrong short codes, so the relay is off until you share again. Friends can still join with the full code.",
                    );
                    sharing.notice = Some(text.clone());
                    stopped = Some(text);
                }
            }
        }
        if let Some(text) = stopped {
            self.system_message(Text::literal(text));
        }
        if copy {
            self.friends_copy(Action::Copy);
            self.system_message(Text::literal(lang::get_or(
                "horizon.friends.code_copied",
                "Your invite code is copied: paste it to your friends.",
            )));
        } else if announce {
            self.system_message(Text::literal(lang::get_or(
                "horizon.friends.code_ready",
                "Your invite code is ready: Game Menu, Play with Friends. Copy it and send it to your friends.",
            )));
        }
    }

    /// Copy the code, or the address for the official game ([`Action::CopyJava`]).
    fn friends_copy(&mut self, what: Action) {
        let text = self.friends.as_ref().and_then(|s| match what {
            Action::CopyJava => s.host.java_address(),
            _ => s.code.clone(),
        });
        let Some(text) = text else {
            return;
        };
        use horizon_client::clipboard::Clipboard;
        self.clipboard.set(&text);
        if let Some(s) = self.friends.as_mut() {
            s.copied = Some((what, Instant::now()));
        }
    }

    /// Play with Friends. The world is paused under it in singleplayer, so
    /// new codes and sessions are read while it is drawn.
    pub(super) fn draw_friends_screen(&mut self, batch: &mut HudBatch) {
        self.tick_friends();
        let view = self.friends_view();
        horizon_client::widgets::begin_screen(|| {
            horizon_client::widgets::ScreenInfo::new("friends", friends_screen::TITLE)
        });
        friends_screen::draw(
            batch,
            &self.gui.atlas,
            self.cursor.pixel(),
            &view,
            true,
            &mut |phase, batch| self.draw_screen_phase(batch, phase),
        );
    }
    pub(super) fn friends_screen_click(&mut self) {
        let view = self.friends_view();
        let Some(action) =
            friends_screen::click(&self.gui.atlas, self.gui_size(), self.cursor.input(), &view)
        else {
            return;
        };
        self.audio.play_button_click();
        match action {
            Action::Mode => {
                let mode = &mut self.friends_setup.mode;
                *mode = (*mode + 1).rem_euclid(4);
            }
            Action::Commands => {
                let setup = &mut self.friends_setup;
                setup.commands = !setup.commands;
            }
            Action::Share => {
                if let Err(e) = self.friends_share() {
                    self.system_message(Text::literal(
                        lang::get_or(
                            "horizon.friends.share_failed",
                            "Couldn't share the world: %s",
                        )
                        .replacen("%s", &e.to_string(), 1),
                    ));
                }
            }
            Action::Copy | Action::CopyJava => self.friends_copy(action),
            Action::Renew => {
                if let Some(sharing) = self.friends.as_mut() {
                    sharing.copy_next = true;
                    if let Err(e) = sharing.host.renew() {
                        sharing.copy_next = false;
                        log::warn!("Horizon: no new invite code: {e}");
                    }
                }
            }
            Action::Kick(id) => self.friends_kick(id),
            Action::Stop => self.friends_stop(),
            // The system browser, as the folder buttons open their folders.
            Action::Help => {
                if let Some(url) = &view.help {
                    super::packs::open_uri(url);
                }
            }
            Action::Done => self.set_screen(super::Screen::Paused),
        }
    }

    /// Whether the pause menu offers Play with Friends (a singleplayer world).
    pub(super) fn friends_shown(&self) -> bool {
        self.friends_view().shown
    }

    /// What Play with Friends shows.
    pub(super) fn friends_view(&self) -> FriendsView {
        let Some(s) = &self.friends else {
            return FriendsView {
                shown: self.remote.is_none() || self.integrated.is_some(),
                setup: self.friends_setup,
                ..FriendsView::default()
            };
        };
        let state = s.host.state();
        let anywhere = matches!(
            state.verdict,
            Some(reach::Verdict::Mapped(_) | reach::Verdict::Public)
        ) || state.short.is_some();
        let reachable = match &s.code {
            None => Reachable::Finding,
            Some(_) if anywhere => Reachable::Anywhere,
            Some(_) => Reachable::Network,
        };
        FriendsView {
            shown: true,
            sharing: true,
            code: s.code.clone(),
            reachable,
            detail: friends_detail(&state, reachable),
            help: (reachable == Reachable::Network).then(|| reach::HELP_URL.to_owned()),
            guests: self.friends_guests(),
            notice: s.notice.clone(),
            copied: s
                .copied
                .filter(|(_, at)| at.elapsed() < Duration::from_secs(2))
                .map(|(what, _)| what),
            java: s.host.java_address().is_some(),
            setup: self.friends_setup,
        }
    }

    /// The players in the world besides the host, by name.
    fn friends_guests(&self) -> Vec<Guest> {
        let mut players: Vec<(u128, String)> = match (&self.lan, &self.remote) {
            (Some(h), _) => {
                let guests = h.hub.guests.iter();
                guests.map(|g| (g.uuid, g.name.clone())).collect()
            }
            // On the server thread: the other players the server lists.
            (None, Some(r)) if self.integrated.is_some() => {
                let me = r.profile();
                let others = r.tab_players.values().filter(|p| p.uuid != me);
                others.map(|p| (p.uuid, p.name.clone())).collect()
            }
            _ => Vec::new(),
        };
        players.sort_by(|a, b| a.1.cmp(&b.1));
        let guest = |(id, name)| Guest {
            id,
            name,
            skin: self.player_face_skin(id),
        };
        players.into_iter().map(guest).collect()
    }

    /// `horizon-ctl friends ...`.
    pub(super) fn friends_control(&mut self, words: &[&str]) -> Result<Option<serde_json::Value>> {
        use serde_json::json;
        if words[0] != "friends" {
            return Ok(None);
        }
        match words.get(1).copied() {
            Some("host") => {
                self.friends_start()?;
                Ok(Some(json!({ "ok": true, "lan_port": self.lan_port() })))
            }
            Some("stop") => {
                self.friends_stop();
                Ok(Some(json!({ "ok": true })))
            }
            Some("status") => {
                self.tick_friends();
                let view = self.friends_view();
                let state = self.friends.as_ref().map(|s| s.host.state());
                Ok(Some(json!({
                    "sharing": view.sharing,
                    "code": view.code,
                    "java": self.friends.as_ref().and_then(|s| s.host.java_address()),
                    "short": state.as_ref().and_then(|s| s.short.as_ref().map(ToString::to_string)),
                    "summary": state.as_ref().map_or("", |s| s.summary.as_str()),
                    "reachable": view.reachable == Reachable::Anywhere,
                    "verdict": state.as_ref().and_then(|s| s.verdict.as_ref().map(|v| format!("{v:?}"))),
                    "direct_port": state.as_ref().map(|s| s.port),
                    "sessions": self.friends.as_ref().map_or(0, |s| s.host.sessions()),
                    "direct": self.friends.as_ref().map_or(0, |s| s.paths.0),
                    "relayed": self.friends.as_ref().map_or(0, |s| s.paths.1),
                    "guests": view.guests.iter().map(|g| &g.name).collect::<Vec<_>>(),
                    "lan_port": self.lan_port(),
                })))
            }
            _ => Err("friends host|stop|status".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    /// What 26.4.1 sends after typing `K7@10.0.0.2:25580` (`ServerConnectionDetails`).
    #[test]
    fn the_key_is_read_from_the_official_games_handshake() {
        let host = b"10.0.0.2?_id=K7&_o=10.0.0.2%3A25580";
        let packet = |host: &[u8]| {
            let mut packet = vec![0, 0x89, 0x06, host.len() as u8];
            packet.extend(host);
            packet.extend([0x63, 0xec, 2]);
            packet
        };
        assert_eq!(super::java_id(&packet(host)).as_deref(), Some("K7"));
        assert_eq!(super::java_id(&packet(b"10.0.0.2")), None);
        assert_eq!(super::java_id(&[]), None);
        assert_eq!(super::java_id(&[0xfe, 1, 0xfa]), None);
    }
}
