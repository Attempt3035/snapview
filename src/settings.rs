use super::*;
use config::Size;
use music::Notation;

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Library,
    Appearance,
    Compatibility,
    Serato,
    Remote,
    About,
}
#[derive(Default)]
pub struct Table {
    query: String,
    modified: bool,
    sort: usize,
    reverse: bool,
}
impl App {
    pub fn show_settings(&mut self, ctx: &Context) {
        let mut open = true;
        let mut tab = self.settings.unwrap();
        if tab == Tab::Serato && !serato::SUPPORTED {
            tab = Tab::Library;
        }
        let settings_width = if cfg!(target_os = "android") {
            (ctx.content_rect().width() - 16.).clamp(280., 660.)
        } else {
            660.
        };
        let window = Window::new("Settings")
            .open(&mut open)
            .default_width(settings_width)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .resizable(false)
            .collapsible(false);
        window.show(ctx, |ui| self.settings_content(ui, &mut tab));
        self.settings = open.then_some(tab);
    }
    fn settings_content(&mut self, ui: &mut Ui, tab: &mut Tab) {
        let ctx = ui.ctx().clone();
        let content_width = if cfg!(target_os = "android") {
            (ctx.content_rect().width() - 20.).clamp(276., 656.)
        } else {
            656.
        };
        ui.set_width(content_width);
        ui.horizontal(|ui| {
            let mut tabs = vec![
                (Tab::Library, "Library"),
                (Tab::Appearance, "Appearance"),
                (Tab::Compatibility, "Compatibility"),
            ];
            if serato::SUPPORTED {
                tabs.push((Tab::Serato, "Serato"));
            }
            tabs.push((Tab::Remote, "Remote"));
            tabs.push((Tab::About, "About"));
            for (id, title) in tabs {
                ui.selectable_value(tab, id, title);
            }
        });
        ui.separator();
        let height = (ctx.content_rect().height() - 330.).clamp(100., 430.);
        match tab {
            Tab::Library => {
                ui.strong("Music folder");
                if cfg!(target_os = "android") {
                    // Remote-only: no local folder to show.
                } else if self.remote.is_serving() {
                    ui.label(format!(
                        "{} (client library)",
                        self.remote_folder_label
                            .clone()
                            .unwrap_or_else(|| "Remote library".into())
                    ));
                    ui.colored_label(MUTED, "Read-only while serving as a remote.");
                } else {
                    ui.label(
                        self.cfg
                            .folder
                            .as_ref()
                            .map_or("No folder selected".into(), |f| f.display().to_string()),
                    );
                }
                if self.remote.is_following() || self.remote.is_connecting() {
                    ui.colored_label(MUTED, "Read-only while following a remote.");
                }
                if cfg!(target_os = "android") {
                    ui.colored_label(
                        MUTED,
                        "Android runs as a remote screen only: the library lives on the follower computer.",
                    );
                }
                if !cfg!(target_os = "android") {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(self.remote.is_local(), Button::new("Choose folder…"))
                            .clicked()
                        {
                            self.pick(&ctx);
                        }
                        if ui
                            .add_enabled(
                                self.remote.is_local()
                                    && self.scan.is_none()
                                    && self.cfg.folder.is_some(),
                                Button::new(format!("Rescan    {}R", mod_key())),
                            )
                            .clicked()
                        {
                            self.open(self.cfg.folder.clone().unwrap(), &ctx);
                        }
                        if self.scan.is_some() {
                            ui.spinner();
                        }
                    });
                }
                let total = self.lib.tracks.len();
                let excluded = self.lib.excluded.len();
                let missing = self
                    .lib
                    .tracks
                    .iter()
                    .filter(|t| t.genres.is_empty())
                    .count();
                let discovered = total + excluded;
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("{discovered} discovered   ·   {total} eligible"));
                    ui.label(format!(
                        "·   {excluded} excluded   ·   {missing} without genres"
                    ));
                });
                ui.separator();
                ui.strong("Excluded files");
                if excluded == 0 {
                    ui.colored_label(MUTED, "No exclusions");
                }
                ScrollArea::vertical().max_height(height).show(ui, |ui| {
                    for (path, reason) in &self.lib.excluded {
                        ui.colored_label(WARNING, reason);
                        ui.label(path.display().to_string());
                        ui.separator();
                    }
                });
            }
            Tab::Appearance => {
                if !self.view_editable() {
                    ui.colored_label(MUTED, "Controlled by the remote while following.");
                }
                let editable = self.view_editable();
                ui.add_enabled_ui(editable, |ui| {
                    let old = self.cfg.size;
                    ui.horizontal(|ui| {
                        ui.label("Key notation");
                        for (m, name) in [
                            (Notation::Camelot, "Camelot   8A"),
                            (Notation::OpenKey, "Open Key   1m"),
                            (Notation::Classical, "Classical   Am"),
                        ] {
                            if ui
                                .selectable_value(&mut self.cfg.notation, m, name)
                                .changed()
                            {
                                self.save_config();
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Track size");
                        for size in [Size::Compact, Size::Medium, Size::Large] {
                            ui.selectable_value(&mut self.cfg.size, size, format!("{size:?}"));
                        }
                    });
                    if old != self.cfg.size {
                        self.graph.height = 0.;
                        self.save_config();
                    }
                    if ui
                        .checkbox(&mut self.cfg.art, "Show album artwork")
                        .changed()
                    {
                        self.save_config();
                    }
                    if ui
                        .checkbox(&mut self.cfg.hide_played, "Hide played tracks")
                        .changed()
                    {
                        self.dirty = true;
                        self.save_config();
                    }
                    ui.colored_label(
                        MUTED,
                        "Track size adjusts the artwork, labels and spacing together.",
                    );
                    ui.colored_label(
                    MUTED,
                    "Played tracks are hidden instead of dimmed. The loaded track stays centred.",
                );
                });
                self.sync_serving_view();
            }
            Tab::Compatibility => {
                if !self.view_editable() {
                    ui.colored_label(MUTED, "Controlled by the remote while following.");
                }
                let editable = self.view_editable();
                ui.add_enabled_ui(editable, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Separate key steps");
                    for steps in 0..=3 {
                        let text = if steps == 0 {
                            "Same key only".into()
                        } else {
                            format!("±{steps}")
                        };
                        if ui
                            .selectable_value(&mut self.cfg.separate_steps, steps, text)
                            .changed()
                        {
                            self.dirty = true;
                            self.save_config();
                        }
                    }
                });
                ui.colored_label(MUTED, "More distant keys share the top and bottom bands.");
                if ui
                    .checkbox(&mut self.cfg.fold, "Include tracks in matching half- and double-time columns")
                    .on_hover_text("Keep every native tempo and add ÷2 and ×2 copies only where a native BPM column exists.")
                    .changed()
                {
                    self.dirty = true;
                    self.save_config();
                }
                ui.separator();
                ui.add_enabled_ui(
                    (self.cfg.folder.is_some() || self.remote.is_serving())
                        && self.weight_error.is_none(),
                    |ui| self.genre_settings(ui, height - 54.),
                );
                });
                self.sync_serving_view();
            }
            Tab::Serato => {
                ui.strong("Serato DJ Pro");
                if self.remote.is_serving() {
                    ui.colored_label(
                        MUTED,
                        "Serato is controlled by the connected client while serving as a remote.",
                    );
                }
                if ui
                    .add_enabled_ui(!self.remote.is_serving(), |ui| {
                        ui.checkbox(&mut self.cfg.serato, "Send new track selections to Serato")
                    })
                    .inner
                    .changed()
                {
                    self.serato.clear();
                    self.save_config();
                    self.push_follower_state();
                }
                ui.label("Select a track, then switch to Serato’s All library within two minutes. Snapview searches once and leaves the search in place. Loading stays manual.");
                #[cfg(target_os = "macos")]
                if ui
                    .add_enabled(
                        !self.remote.is_serving(),
                        Checkbox::new(
                            &mut self.cfg.serato_search_only,
                            "Search only (older Serato versions)",
                        ),
                    )
                    .changed()
                {
                    self.serato.clear();
                    self.watcher.set_search_only(self.cfg.serato_search_only);
                    self.save_config();
                    self.push_follower_state();
                }
                ui.label("Verified mode uses Serato DJ Pro 4’s catalog for deck loads, played tracks and exact selection.");
                #[cfg(target_os = "macos")]
                if self.cfg.serato_search_only {
                    ui.colored_label(WARNING, "Search only uses local tags. Choose the result yourself. Deck and played tracking are off.");
                }
                ui.label("Keep the library visible and close dialogs before switching. Always check the highlighted file before pressing Load.");
                ui.separator();
                #[cfg(target_os = "macos")]
                if objc2::available!(macos = 27.3) {
                    ui.label("Allow Snapview Serato Bridge to access only Serato DJ Pro under Privacy & Security → System & App Protection Override → Choose Apps.");
                } else {
                    ui.label("This macOS version grants general Accessibility access. Enable Snapview Serato Bridge in Privacy & Security → Accessibility (Big Sur: System Preferences → Security & Privacy → Privacy → Accessibility). The bridge sends keys only to Serato.");
                }
                #[cfg(windows)]
                ui.label("Run both applications without administrator privileges. Release modifier keys and keep Serato in focus until the search is verified.");
                ui.add_enabled_ui(self.cfg.serato && !self.remote.is_serving(), |ui| {
                    ui.horizontal(|ui| {
                        if ui
                            .button(if cfg!(windows) {
                                "Check connection"
                            } else {
                                "Request access"
                            })
                            .clicked()
                        {
                            self.serato.request(None, &self.cfg, &ctx);
                        }
                        if ui
                            .add_enabled(self.selected.is_some(), Button::new("Resend selection"))
                            .clicked()
                            && let Some(i) = self.selected
                        {
                            self.serato.request(
                                Some(self.lib.tracks[i].path.clone()),
                                &self.cfg,
                                &ctx,
                            );
                        }
                        if ui.button("Cancel queue").clicked() {
                            self.serato.clear();
                        }
                    });
                    match &self.serato.status {
                        Some(Err(msg)) => ui.colored_label(WARNING, msg),
                        Some(Ok(msg)) => ui.colored_label(ACCENT, *msg),
                        None => ui.colored_label(MUTED, "Waiting for a selection"),
                    };
                });
            }
            Tab::Remote => {
                self.remote_tab(ui, &ctx);
            }
            Tab::About => {
                ui.heading(concat!("snapview  ", env!("CARGO_PKG_VERSION")));
                if serato::SUPPORTED {
                    ui.label(
                        "Click a track to select it. Loading it onto a Serato deck activates it.",
                    );
                } else {
                    ui.label("Click a track to select it.");
                }
                ui.label(
                    "Scroll or drag the background to navigate. Space recenters the active track.",
                );
                ui.label(format!(
                    "{}F  Search      {}R  Rescan      {},  Settings      Esc  Dismiss",
                    mod_key(),
                    mod_key(),
                    mod_key()
                ));
                ui.label("Clockwise steps go up. Dotted rings indicate no weighted genres.");
                ui.separator();
                ui.label(config::global().display().to_string());
                ui.label("Genre preferences are stored in .snapview.toml in the music folder.");
            }
        }
    }
    fn remote_tab(&mut self, ui: &mut Ui, ctx: &Context) {
        use remote::protocol::{AuthMethod, DISCOVERY_PORT};
        if self.remote.is_serving() {
            let serving = self.remote.serving.clone().unwrap_or(remote::ServingUi {
                code: String::new(),
                addr: String::new(),
                clients: Vec::new(),
                active_client_id: None,
                active_name: String::new(),
                connected: false,
                generation: 0,
            });
            ui.strong("Remote is on");
            if self.remote.serving_online() {
                ui.strong("LAN Party");
                ui.label(self.party.status());
                ui.separator();
            }
            if serving.connected {
                ui.label(format!(
                    "{} is connected and following this screen.",
                    serving.active_name
                ));
            } else if !self.lib.tracks.is_empty() {
                ui.label(
                    "No client connected. Showing the last client's cached library (read-only).",
                );
            } else {
                ui.label("Waiting for a client to connect.");
            }
            ui.add_space(6.);
            if !serving.code.is_empty() {
                ui.label("Pairing code");
                ui.label(
                    RichText::new(code_display(&serving.code))
                        .size(28.)
                        .monospace()
                        .strong(),
                );
                if ui.button("New code").clicked() {
                    self.remote.new_code();
                }
            }
            ui.add_space(6.);
            let lan = remote::discovery::lan_addresses(&serving.addr);
            if lan.is_empty() {
                ui.label(format!("Control port: {}", serving.addr));
            } else {
                ui.label(format!("Connect manually at {}", lan.join(" or ")));
            }
            ui.label(format!(
                "Control port {} stays the same across restarts while available; discovery uses UDP {DISCOVERY_PORT}.",
                serving
                    .addr
                    .rsplit_once(':')
                    .map(|(_, p)| p)
                    .unwrap_or(&serving.addr)
            ));
            ui.separator();
            ui.strong("Paired clients");
            if serving.clients.is_empty() {
                ui.colored_label(MUTED, "No clients paired yet.");
            }
            for client in serving.clients.clone() {
                ui.horizontal(|ui| {
                    let seen = if client.last_seen == 0 {
                        "never seen".to_owned()
                    } else {
                        let ago = crate::remote::store::now_secs().saturating_sub(client.last_seen);
                        if ago < 60 {
                            "just now".into()
                        } else if ago < 3600 {
                            format!("{}m ago", ago / 60)
                        } else {
                            format!("{}h ago", ago / 3600)
                        }
                    };
                    ui.label(format!(
                        "{}  ·  {}  ·  {} tracks  ·  last seen {}",
                        client.name,
                        if client.connected {
                            "Connected"
                        } else {
                            "Offline"
                        },
                        client.track_count,
                        seen
                    ));
                    if client.connected && ui.small_button("Disconnect").clicked() {
                        self.remote.disconnect_client(&client.id);
                    }
                    if ui.small_button("Forget").clicked() {
                        self.remote.forget_client(&client.id);
                    }
                });
            }
            if let Some(notice) = &self.remote.notice {
                ui.colored_label(WARNING, notice.clone());
            }
            ui.separator();
            if ui.button("Stop remote").clicked() {
                self.stop_serving();
            }
            return;
        }
        if self.remote.is_following() || self.remote.is_connecting() {
            let following = self.remote.following.clone();
            ui.strong("Following remote");
            if let Some(f) = following {
                let status = match f.status {
                    remote::FollowStatus::Connecting => "Connecting…",
                    remote::FollowStatus::Connected => "Connected",
                    remote::FollowStatus::Reconnecting => "Reconnecting…",
                };
                ui.label(format!("{} ({})", f.remote_name, f.addr));
                ui.label(status);
            }
            if let Some(err) = &self.remote.connect_error {
                ui.colored_label(WARNING, err.clone());
            }
            if let Some(notice) = &self.remote.notice {
                ui.colored_label(MUTED, notice.clone());
            }
            ui.label("Selection and view settings are controlled by the remote. Serato stays on this machine.");
            if ui.button("Disconnect").clicked() {
                self.disconnect_following();
            }
            return;
        }
        // Local.
        if !cfg!(target_os = "android") {
            ui.strong("LAN Party");
            ui.label(self.party.status());
            ui.colored_label(MUTED,"On this LAN, Snapview shares the open deck or, if none is available, your selection.");
            ui.separator();
        }
        ui.strong("Remote connection");
        ui.label(if cfg!(target_os = "android") {
            "Use this device as the selection screen (remote). Pair the follower computer with the code shown here."
        } else {
            "Use this machine as the selection screen (remote), or connect it to a remote to follow one (follower)."
        });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.scan.is_none(), Button::new("Use as remote"))
                .clicked()
            {
                self.start_serving(ctx);
            }
            if self.scan.is_some() {
                ui.spinner();
                ui.label("Waiting for library scan…");
            }
            // Android is remote-only: it never follows another remote with a
            // local library, so the follower connect flow is hidden there.
            if !cfg!(target_os = "android")
                && ui
                    .add_enabled(self.scan.is_none(), Button::new("Connect to remote"))
                    .clicked()
            {
                self.remote.show_connect = true;
                self.remote.start_scan(ctx);
            }
        });
        if !cfg!(target_os = "android") && self.remote.show_connect {
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Scan again").clicked() {
                    self.remote.start_scan(ctx);
                }
                if self.remote.scanning {
                    ui.spinner();
                    ui.label("Scanning the LAN…");
                }
            });
            if let Some(err) = self.remote.connect_error.clone() {
                ui.colored_label(WARNING, err);
            }
            let discovered = self.remote.discovered.clone();
            if discovered.is_empty() && !self.remote.scanning {
                ui.colored_label(
                    MUTED,
                    "No remotes found yet. Make sure both machines are on the same network.",
                );
            }
            for remote_info in &discovered {
                ui.horizontal(|ui| {
                    ui.label(format!("{}  {}", remote_info.remote_name, remote_info.addr));
                    if remote_info.paired {
                        ui.colored_label(ACCENT, "paired");
                    }
                    if remote_info.busy {
                        ui.colored_label(WARNING, "in use");
                    }
                    let selected =
                        self.remote.selected_remote.as_deref() == Some(&remote_info.remote_id);
                    if remote_info.paired {
                        if ui
                            .add_enabled(!remote_info.busy, Button::new("Connect"))
                            .clicked()
                            && let Some(paired) = self
                                .remote
                                .paired_remotes
                                .get(&remote_info.remote_id)
                                .cloned()
                        {
                            let (addr, token) = (remote_info.addr.clone(), paired.token.clone());
                            self.connect_to_remote(ctx, addr, AuthMethod::Token(token));
                        }
                    } else if ui.selectable_label(selected, "Select").clicked() {
                        self.remote.selected_remote = Some(remote_info.remote_id.clone());
                    }
                });
                if !remote_info.paired
                    && self.remote.selected_remote.as_deref() == Some(&remote_info.remote_id)
                {
                    ui.horizontal(|ui| {
                        ui.label("Pairing code");
                        ui.add(
                            TextEdit::singleline(&mut self.remote.pair_code)
                                .hint_text("1234 5678")
                                .desired_width(120.),
                        );
                        let digits: String = self
                            .remote
                            .pair_code
                            .chars()
                            .filter(|c| c.is_ascii_digit())
                            .collect();
                        if ui
                            .add_enabled(digits.len() == 8, Button::new("Pair & connect"))
                            .clicked()
                        {
                            let addr = remote_info.addr.clone();
                            self.connect_to_remote(ctx, addr, AuthMethod::Code(digits));
                        }
                    });
                }
            }
            let pairings: Vec<_> = self
                .remote
                .paired_remotes
                .iter()
                .map(|(id, p)| (id.clone(), p.clone()))
                .collect();
            if !pairings.is_empty() {
                ui.separator();
                ui.strong("Saved pairings");
                for (remote_id, paired) in pairings {
                    // Prefer the address discovery currently advertises for
                    // this remote: its control port can change after the
                    // remote restarts, while the saved last_addr may be the
                    // old port (connecting there gives "connection refused").
                    let addr = self
                        .remote
                        .discovered
                        .iter()
                        .find(|d| d.remote_id == remote_id)
                        .map(|d| d.addr.clone())
                        .unwrap_or_else(|| paired.last_addr.clone());
                    ui.horizontal(|ui| {
                        ui.label(format!("{}  {}", paired.name, addr));
                        if ui
                            .add_enabled(!addr.is_empty(), Button::new("Connect"))
                            .clicked()
                        {
                            let (addr, token) = (addr.clone(), paired.token.clone());
                            self.connect_to_remote(ctx, addr, AuthMethod::Token(token));
                        }
                        if ui.small_button("Forget").clicked() {
                            self.remote.forget_paired_remote(&remote_id);
                        }
                    });
                }
            }
            ui.separator();
            ui.strong("Connect manually");
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.remote.manual_addr)
                        .hint_text("IP:port")
                        .desired_width(170.),
                );
                ui.add(
                    TextEdit::singleline(&mut self.remote.pair_code)
                        .hint_text("Pairing code if unpaired")
                        .desired_width(150.),
                );
                if ui.button("Connect").clicked() {
                    let digits: String = self
                        .remote
                        .pair_code
                        .chars()
                        .filter(|c| c.is_ascii_digit())
                        .collect();
                    match remote::parse_manual_addr(&self.remote.manual_addr) {
                        Err(e) => self.remote.connect_error = Some(e),
                        Ok(addr) => {
                            let token = self
                                .remote
                                .paired_remotes
                                .values()
                                .find(|p| {
                                    p.last_addr == addr
                                        || p.last_addr == self.remote.manual_addr.trim()
                                })
                                .map(|p| p.token.clone());
                            if let Some(token) = token {
                                self.connect_to_remote(ctx, addr, AuthMethod::Token(token));
                            } else if digits.len() == 8 {
                                self.connect_to_remote(ctx, addr, AuthMethod::Code(digits));
                            } else {
                                self.remote.connect_error = Some(
                                    "Enter an 8-digit pairing code for an unpaired remote.".into(),
                                );
                            }
                        }
                    }
                }
            });
            if ui.button("Cancel").clicked() {
                self.remote.show_connect = false;
            }
        }
        ui.colored_label(
            MUTED,
            "Traffic is plaintext on your LAN: only pair on networks you trust. No audio files are transferred.",
        );
    }
    fn genre_settings(&mut self, ui: &mut Ui, height: f32) {
        let w = &mut self.weights;
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.strong("Genre influence");
            changed |= percent(ui, &mut w.influence, 1.);
            ui.colored_label(MUTED, "Saved in this music folder");
        });
        let table = &mut self.genres;
        ui.horizontal(|ui| {
            ui.add(
                TextEdit::singleline(&mut table.query)
                    .hint_text("Filter genres")
                    .desired_width(215.),
            );
            ui.checkbox(&mut table.modified, "Modified only");
            if ui.button("Reset all weights").clicked() {
                w.weights.clear();
                changed = true;
            }
        });
        let filter = table.query.to_lowercase();
        let mut rows: Vec<_> = self
            .lib
            .counts
            .iter()
            .filter(|(g, _)| g.contains(&filter) && (!table.modified || w.weight(g) != 1.))
            .collect();
        ui.horizontal(|ui| {
            for (i, (title, width)) in [("Genre", 226.), ("Tracks", 86.), ("Weight", 200.)]
                .into_iter()
                .enumerate()
            {
                let arrow = if table.sort != i {
                    ""
                } else if table.reverse {
                    "  ↓"
                } else {
                    "  ↑"
                };
                if ui
                    .add_sized([width, 26.], Button::new(format!("{title}{arrow}")))
                    .clicked()
                {
                    table.reverse = if table.sort == i {
                        !table.reverse
                    } else {
                        i != 0
                    };
                    table.sort = i;
                }
            }
        });
        match table.sort {
            1 => rows.sort_by_key(|r| *r.1),
            2 => rows.sort_by(|a, b| w.weight(a.0).total_cmp(&w.weight(b.0))),
            _ => {}
        }
        if table.reverse {
            rows.reverse();
        }
        ScrollArea::vertical()
            .id_salt("genres")
            .min_scrolled_height(height)
            .max_height(height)
            .show_rows(ui, 30., rows.len(), |ui, range| {
                for &(name, count) in &rows[range] {
                    ui.push_id(name, |ui| {
                        ui.horizontal(|ui| {
                            ui.add_sized([226., 30.], Label::new(name).truncate())
                                .on_hover_text(name);
                            ui.add_sized([86., 30.], Label::new(count.to_string()));
                            let mut weight = w.weight(name);
                            let edit = percent(ui, &mut weight, 2.);
                            let reset =
                                ui.add_enabled(weight != 1., Button::new("Reset")).clicked();
                            if edit || reset {
                                changed = true;
                                if reset || weight == 1. {
                                    w.weights.remove(name);
                                } else {
                                    w.weights.insert(name.clone(), weight);
                                }
                            }
                        })
                    });
                }
            });
        if changed {
            self.dirty = true;
            self.save_at = Some(Instant::now() + Duration::from_millis(400));
        }
    }
}
fn percent(ui: &mut Ui, value: &mut f32, max: f32) -> bool {
    ui.spacing_mut().slider_width = 136.;
    let mut pct = *value * 100.;
    if ui
        .add(
            Slider::new(&mut pct, 0.0..=max * 100.)
                .integer()
                .suffix("%"),
        )
        .changed()
    {
        *value = pct / 100.;
        true
    } else {
        false
    }
}
