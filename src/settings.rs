use super::*;
use config::Size;
use music::Notation;

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Library,
    Appearance,
    Compatibility,
    Serato,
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
        let window = Window::new("Settings")
            .open(&mut open)
            .default_width(660.)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .resizable(false)
            .collapsible(false);
        window.show(ctx, |ui| self.settings_content(ui, &mut tab));
        self.settings = open.then_some(tab);
    }
    fn settings_content(&mut self, ui: &mut Ui, tab: &mut Tab) {
        let ctx = ui.ctx().clone();
        ui.set_width(656.);
        ui.horizontal(|ui| {
            for (id, title) in [
                (Tab::Library, "Library"),
                (Tab::Appearance, "Appearance"),
                (Tab::Compatibility, "Compatibility"),
                (Tab::Serato, "Serato"),
                (Tab::About, "About"),
            ] {
                ui.selectable_value(tab, id, title);
            }
        });
        ui.separator();
        let height = (ctx.content_rect().height() - 330.).clamp(100., 430.);
        match tab {
            Tab::Library => {
                ui.strong("Music folder");
                ui.label(
                    self.cfg
                        .folder
                        .as_ref()
                        .map_or("No folder selected".into(), |f| f.display().to_string()),
                );
                ui.horizontal(|ui| {
                    if ui.button("Choose folder…").clicked() {
                        self.pick(&ctx);
                    }
                    if ui
                        .add_enabled(
                            self.scan.is_none() && self.cfg.folder.is_some(),
                            Button::new("Rescan    ⌘R"),
                        )
                        .clicked()
                    {
                        self.open(self.cfg.folder.clone().unwrap(), &ctx);
                    }
                    if self.scan.is_some() {
                        ui.spinner();
                    }
                });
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
            }
            Tab::Compatibility => {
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
                    self.cfg.folder.is_some() && self.weight_error.is_none(),
                    |ui| self.genre_settings(ui, height - 54.),
                );
            }
            Tab::Serato => {
                ui.strong("Serato DJ Pro");
                if ui
                    .checkbox(&mut self.cfg.serato, "Send new track selections to Serato")
                    .changed()
                {
                    self.serato.clear();
                    self.save_config();
                }
                ui.label("Select a track, then switch to Serato’s All library within two minutes. Snapview searches once and leaves the search in place. Loading stays manual.");
                ui.label("Snapview follows the latest track loaded onto a deck and marks tracks played in the current Serato session, sourced read-only from its library.");
                ui.label("Keep the library visible and close dialogs before switching. Always check the highlighted file before pressing Load.");
                ui.separator();
                ui.label("On macOS 27.3 or later, allow Snapview Serato Bridge to access only Serato DJ Pro under Privacy & Security → System & App Protection Override → Choose Apps.");
                ui.add_enabled_ui(self.cfg.serato, |ui| {
                    ui.horizontal(|ui| {
                        if ui.button("Request access").clicked() {
                            self.serato.request(None, &ctx);
                        }
                        if ui
                            .add_enabled(self.selected.is_some(), Button::new("Resend selection"))
                            .clicked()
                            && let Some(i) = self.selected
                        {
                            self.serato
                                .request(Some(self.lib.tracks[i].path.clone()), &ctx);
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
            Tab::About => {
                ui.heading(concat!("snapview  ", env!("CARGO_PKG_VERSION")));
                ui.label("Click a track to select it. Loading it onto a Serato deck activates it.");
                ui.label(
                    "Scroll or drag the background to navigate. Space recenters the active track.",
                );
                ui.label("⌘F  Search      ⌘R  Rescan      ⌘,  Settings      Esc  Dismiss");
                ui.label("Clockwise steps go up. Dotted rings indicate no weighted genres.");
                ui.separator();
                ui.label(config::global().display().to_string());
                ui.label("Genre preferences are stored in .snapview.toml in the music folder.");
            }
        }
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
