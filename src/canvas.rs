use super::*;
use egui_wgpu::RenderState;

fn key_color(key: music::Key) -> Color32 {
    ecolor::Hsva::new(
        key.0 as f32 / 12.,
        if key.1 { 0.65 } else { 0.86 },
        if key.1 { 1. } else { 0.66 },
        1.,
    )
    .into()
}
fn label(p: &Painter, at: Pos2, text: &str, size: f32, color: Color32, width: f32, played: bool) {
    let mut job = text::LayoutJob::simple_singleline(
        text.replace(['\r', '\n'], " "),
        FontId::proportional(size),
        color,
    );
    if played {
        for section in &mut job.sections {
            section.format.italics = true;
            section.format.color = Color32::from_gray(color.g());
        }
    }
    job.wrap = text::TextWrapping::truncate_at_width(width);
    let galley = p.layout_job(job);
    p.galley(at - vec2(galley.size().x / 2., 0.), galley, color);
}

/// Hit-test a point against graph nodes (same criteria as hover in
/// `canvas`). Used for tap-to-select on touch, where the release frame
/// has no hover position.
fn node_at_point(g: &crate::graph::Graph, origin: Pos2, field: Rect, mouse: Pos2) -> Option<usize> {
    g.nodes.iter().position(|n| {
        if n.opacity <= 0.5 {
            return false;
        }
        let band = &g.bands[n.band];
        let (w, r) = (band.width, n.radius);
        let labels = band.lines as f32 * (band.font + 1.);
        let at = origin + n.pos - vec2(0., n.label_offset);
        if at.x + w / 2. < field.left() || at.x - w / 2. > field.right() {
            return false;
        }
        field.contains(mouse)
            && (mouse.distance(at) < r + 5.
                || band.lines > 0
                    && Rect::from_center_size(
                        at + vec2(0., r + labels / 2. + 5.),
                        vec2(w - 6., labels + 5.),
                    )
                    .contains(mouse))
    })
}

fn party_column(
    ui: &mut Ui,
    rect: Rect,
    bands: &[graph::Band],
    active: music::Key,
    peers: &[party::Peer],
    cfg: &Config,
) {
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 0., PANEL);
    p.text(
        pos2(rect.center().x, rect.top() + 20.),
        Align2::CENTER_CENTER,
        format!("LAN PARTY  ·  {}", peers.len()),
        FontId::monospace(12.),
        ACCENT,
    );
    let center = rect.center().y + 19.;
    for (i, band) in bands.iter().enumerate() {
        let row = Rect::from_center_size(
            pos2(rect.center().x, center + band.y),
            vec2(rect.width(), band.height),
        );
        p.hline(
            row.x_range(),
            row.top(),
            Stroke::new(1., Color32::from_rgb(42, 46, 53)),
        );
        let members: Vec<_> = peers
            .iter()
            .filter(|peer| graph::band_index(peer.song.key, active, bands) == i)
            .collect();
        if members.is_empty() || row.height() < 1. {
            continue;
        }
        let mut child = ui.new_child(UiBuilder::new().max_rect(row));
        child.set_clip_rect(row.intersect(ui.clip_rect()));
        let width = (row.width() / members.len() as f32).max(170.);
        ScrollArea::horizontal()
            .id_salt(("party row", band.step))
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                ui.spacing_mut().item_spacing.x = 0.;
                ui.horizontal(|ui| {
                    for peer in members {
                        party_card(
                            ui,
                            peer,
                            cfg,
                            vec2(width, row.height()),
                            band.radius + 3.,
                            Some(active),
                        );
                    }
                });
            });
    }
    p.vline(
        rect.right(),
        rect.y_range(),
        Stroke::new(1., Color32::from_rgb(48, 68, 89)),
    );
}

fn party_card(
    ui: &mut Ui,
    peer: &party::Peer,
    cfg: &Config,
    size: Vec2,
    radius: f32,
    active: Option<music::Key>,
) {
    let song = &peer.song;
    let (cell, response) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(cell);
    let r = radius.min(cell.height() * 0.4).min(33.);
    let at = pos2(cell.left() + r + 6., cell.center().y);
    p.circle_filled(at, r, key_color(song.key));
    if cfg.art
        && r > 4.
        && let Some(art) = &peer.art
    {
        let size = Vec2::splat(2. * (r - 2.5));
        Image::new((art.id(), size))
            .corner_radius(255)
            .paint_at(ui, Rect::from_center_size(at, size));
    }
    let left = at.x + r + 5.;
    let x = (left + cell.right() - 4.) / 2.;
    let w = (cell.right() - left - 4.).max(1.);
    let line = (cell.height() / 3.4).clamp(8., 16.);
    let y = cell.center().y;
    let device = if song.selected {
        format!("Selected · {}", song.device)
    } else {
        song.device.clone()
    };
    label(
        &p,
        pos2(x, y - line * 1.5),
        &device,
        line * 0.8,
        MUTED,
        w,
        false,
    );
    label(
        &p,
        pos2(x, y - line * 0.5),
        &song.title,
        line * 0.91,
        TEXT,
        w,
        false,
    );
    let bpm = format!("{} BPM · {}", song.bpm, song.key.label(cfg.notation));
    label(
        &p,
        pos2(x, y + line * 0.5),
        &bpm,
        line * 0.8,
        ACCENT,
        w,
        false,
    );
    response.on_hover_ui_at_pointer(|ui| {
        ui.strong(&device);
        ui.label(&song.title);
        ui.label(&song.artist);
        if let Some(active) = active {
            ui.colored_label(
                ACCENT,
                format!("{bpm} · {:+} steps", graph::steps(song.key, active)),
            );
        } else {
            ui.colored_label(ACCENT, bpm);
        }
    });
}

impl App {
    /// Without a local reference key there are no compatibility rows.
    pub fn party_sidebar(&self, root: &mut Ui) {
        let peers = self.party.peers();
        if peers.is_empty() {
            return;
        }
        Panel::left("party")
            .exact_size(245.)
            .resizable(false)
            .show(root, |ui| {
                ui.add_space(10.);
                ui.colored_label(ACCENT, format!("LAN PARTY  ·  {}", peers.len()));
                ui.separator();
                ScrollArea::vertical().show(ui, |ui| {
                    for peer in &peers {
                        party_card(
                            ui,
                            peer,
                            &self.cfg,
                            vec2(ui.available_width(), 80.),
                            30.,
                            None,
                        );
                    }
                });
            });
    }

    pub fn canvas(&mut self, ui: &mut Ui, state: Option<&RenderState>) {
        let editable = self.selection_editable();
        let full = ui.max_rect();
        let peers = self.party.peers();
        let mut rect = full;
        if !peers.is_empty() {
            let outer = self.cfg.separate_steps.min(3) as i8 + 1;
            let key = self.lib.tracks[self.active].key;
            let mut occupied = HashSet::new();
            let shared_row = peers.iter().any(|peer| {
                !occupied.insert(graph::steps(peer.song.key, key).clamp(-outer, outer))
            });
            rect.min.x += if shared_row {
                (full.width() * 0.36).clamp(245., 380.)
            } else {
                (full.width() * 0.26).clamp(180., 245.)
            };
        }
        let response = ui.allocate_rect(rect, Sense::click_and_drag());
        let field = Rect::from_min_max(rect.min + vec2(48., 38.), rect.max);
        let p = ui.painter_at(Rect::from_min_max(pos2(field.left(), rect.top()), rect.max));
        let height = field.height();
        let center = pos2(rect.center().x, field.center().y);
        let g = &mut self.graph;
        if self.dirty || g.height != height {
            // Played tracks vanish entirely when configured, except the
            // loaded track, which must stay visible to anchor the view.
            let hidden: HashSet<usize> = if self.cfg.hide_played {
                self.lib
                    .tracks
                    .iter()
                    .enumerate()
                    .filter(|(i, t)| *i != self.active && self.played.contains(&t.id))
                    .map(|(i, _)| i)
                    .collect()
            } else {
                Default::default()
            };
            g.rebuild(
                &self.lib.tracks,
                self.active,
                &hidden,
                &self.cfg,
                &self.weights,
                height,
            );
            self.dirty = false;
        }
        if response.hovered() || response.dragged() {
            let scroll = ui.input(|i| i.smooth_scroll_delta);
            let shift = if response.dragged() {
                response.drag_delta().x
            } else if scroll.x.abs() > scroll.y.abs() {
                scroll.x
            } else {
                scroll.y
            };
            if shift != 0. {
                g.focus = (g.focus - shift).clamp(0., g.columns.last().unwrap().right);
                if response.dragged() {
                    g.camera = g.focus;
                }
            }
        }
        if g.advance(ui.input(|i| i.stable_dt)) {
            ui.ctx().request_repaint();
        }
        let origin = center - vec2(g.camera, 0.);
        let ruler = rect.top() + 20.;
        let line = Color32::from_rgb(42, 46, 53);
        let active_node = &g.nodes[g.active_node];
        let active_track = &self.lib.tracks[active_node.track];
        let active_key = active_track.key;
        if !peers.is_empty() {
            party_column(
                ui,
                Rect::from_min_max(full.min, pos2(rect.left(), full.bottom())),
                &g.bands,
                active_key,
                &peers,
                &self.cfg,
            );
        }
        let active_bin = (active_track.bpm * active_node.factor).round() as i32;
        for col in &g.columns {
            let left = origin.x + col.left;
            let right = origin.x + col.right;
            if right < rect.left() || left > rect.right() + 48. {
                continue;
            }
            let current = col.bpm == active_bin;
            if current {
                p.rect_filled(
                    Rect::from_min_max(pos2(left, rect.top()), pos2(right, rect.bottom())),
                    0.,
                    Color32::from_rgb(19, 24, 31),
                );
            }
            for x in [left, right] {
                p.line_segment(
                    [pos2(x, ruler - 6.), pos2(x, rect.bottom() - 10.)],
                    Stroke::new(1_f32, line),
                );
            }
            if col.gap > 0 {
                p.text(
                    pos2(left - 24., ruler),
                    Align2::CENTER_CENTER,
                    format!("+{}", col.gap),
                    FontId::monospace(11.),
                    MUTED,
                );
            }
            let mid = ((left + right) / 2.)
                .clamp(rect.left() + 42., rect.right() - 42.)
                .clamp(left + 40., right - 40.);
            p.text(
                pos2(mid, ruler),
                Align2::CENTER_CENTER,
                format!("{} BPM", col.bpm),
                FontId::monospace(13.),
                if current { ACCENT } else { MUTED },
            );
        }
        p.hline(rect.x_range(), ruler + 17., Stroke::new(1_f32, line));
        let rail = ui.painter_at(rect);
        rail.rect_filled(
            Rect::from_min_max(rect.min, pos2(field.left(), rect.bottom())),
            0.,
            PANEL,
        );
        rail.text(
            pos2(rect.left() + 24., ruler),
            Align2::CENTER_CENTER,
            "STEP",
            FontId::monospace(11.),
            MUTED,
        );
        for (j, b) in g.bands.iter().enumerate() {
            let y = center.y + b.y;
            let text = if b.step == 0 {
                "0".to_owned()
            } else if j == 0 || j + 1 == g.bands.len() {
                format!("{:+}…", b.step)
            } else {
                format!("{:+}", b.step)
            };
            rail.text(
                pos2(rect.left() + 24., y),
                Align2::CENTER_CENTER,
                text,
                FontId::monospace(13.),
                if b.step == 0 { ACCENT } else { MUTED },
            );
            rail.hline(
                rect.x_range(),
                y - b.height / 2.,
                Stroke::new(
                    1_f32,
                    if matches!(b.step, 0 | -1) {
                        Color32::from_rgb(48, 68, 89)
                    } else {
                        line
                    },
                ),
            );
        }
        let p = ui.painter_at(field);
        let mut covers = Vec::new();
        let mut hovered = None;
        let time = ui.input(|i| i.time) as f32;
        for (i, n) in g.nodes.iter().enumerate() {
            let band = &g.bands[n.band];
            let (w, r, font) = (band.width, n.radius, band.font);
            let labels = band.lines as f32 * (font + 1.);
            let at = origin + n.pos - vec2(0., n.label_offset);
            if at.x + w / 2. < field.left() || at.x - w / 2. > field.right() || n.opacity < 0.01 {
                continue;
            }
            let mut p = p.clone();
            p.set_opacity(n.opacity);
            let t = &self.lib.tracks[n.track];
            let played = self.played.contains(&t.id) && n.track != self.active;
            let hover = n.opacity > 0.5
                && response.hover_pos().is_some_and(|mouse| {
                    field.contains(mouse)
                        && (mouse.distance(at) < r + 5.
                            || band.lines > 0
                                && Rect::from_center_size(
                                    at + vec2(0., r + labels / 2. + 5.),
                                    vec2(w - 6., labels + 5.),
                                )
                                .contains(mouse))
                });
            if hover {
                hovered = Some(i);
            }
            let color = if played {
                Color32::from_gray(145)
            } else {
                key_color(t.key)
            };
            p.circle_filled(at, r, color);
            if self.cfg.art {
                covers.push((
                    t.id,
                    if t.path.as_os_str().is_empty() {
                        None
                    } else {
                        Some(t.path.clone())
                    },
                    at,
                    r - (r * 0.13).clamp(1.5, 3.),
                    if played {
                        0.
                    } else if n.track == active_node.track {
                        1.
                    } else {
                        0.15 + 0.85 * n.sim
                    },
                    n.opacity,
                ));
            }
            if n.missing {
                let dots = (r as usize).max(12);
                for j in 0..dots {
                    let a = j as f32 * std::f32::consts::TAU / dots as f32;
                    p.circle_filled(
                        at + Vec2::angled(a) * (r + 3.),
                        1.,
                        if played { Color32::GRAY } else { MUTED },
                    );
                }
            }
            if n.track == self.active {
                let pulse = 0.5 + 0.5 * (time * 3.).sin();
                p.circle_stroke(
                    at,
                    r + 4. + pulse * 2.,
                    Stroke::new(3_f32, ACCENT.gamma_multiply(0.75 + 0.25 * pulse)),
                );
                ui.ctx().request_repaint_after(Duration::from_millis(32));
            }
            if self.selected == Some(n.track) || hover {
                p.circle_stroke(
                    at,
                    r + if n.track == self.active { 3. } else { 6. },
                    Stroke::new(
                        if self.selected == Some(n.track) {
                            2.5_f32
                        } else {
                            1.
                        },
                        if played { Color32::WHITE } else { TEXT },
                    ),
                );
            }
            let y = r + 7.;
            if band.lines >= 1 {
                label(&p, at + vec2(0., y), &t.title, font, TEXT, w - 8., played);
            }
            if band.lines >= 2 {
                label(
                    &p,
                    at + vec2(0., y + font + 2.),
                    &t.artist,
                    font - 2.,
                    MUTED,
                    w - 8.,
                    played,
                );
            }
            if n.factor != 1. {
                label(
                    &p,
                    at + vec2(r + 2., -r - 4.),
                    if n.factor > 1. { "×2" } else { "÷2" },
                    11.,
                    if played { Color32::LIGHT_GRAY } else { ACCENT },
                    22.,
                    played,
                );
            }
        }
        let mut cover_requests: Vec<crate::remote::protocol::TrackId> = Vec::new();
        if self.cfg.art {
            cover_requests = covers
                .iter()
                .filter(|c| c.1.is_none())
                .map(|c| c.0)
                .collect();
            self.art.draw(state, &p, field, covers);
        }
        // Selection only; activation follows deck loads in Serato. The
        // remote is the selection authority while serving/following.
        if response.clicked() && editable {
            let new_selected = hovered.map(|i| g.nodes[i].track);
            if new_selected != self.selected {
                self.selected = new_selected;
                self.after_selection_changed();
            }
        }
        // Tap-to-select for touch: a press+release that barely moved is a
        // tap on whatever is under the release point. (Touch releases have
        // no hover position, so the clicked() path above misses them; the
        // distance check keeps pan/scroll drags from selecting.)
        if editable {
            let pointer_events: Vec<(Pos2, bool)> = ui.input(|i| {
                i.events
                    .iter()
                    .filter_map(|event| match event {
                        Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed,
                            ..
                        } => Some((*pos, *pressed)),
                        _ => None,
                    })
                    .collect()
            });
            for (pos, pressed) in pointer_events {
                if pressed {
                    self.tap_press = Some(pos);
                } else if let Some(start) = self.tap_press.take()
                    && field.contains(pos)
                    && start.distance(pos) <= 16.
                {
                    let new_selected = node_at_point(&self.graph, origin, field, pos)
                        .map(|i| self.graph.nodes[i].track);
                    if new_selected != self.selected {
                        self.selected = new_selected;
                        self.after_selection_changed();
                    }
                }
            }
        }
        if let Some(i) = hovered {
            let n = &self.graph.nodes[i];
            let t = &self.lib.tracks[n.track];
            response
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_ui_at_pointer(|ui| {
                    ui.set_max_width(400.);
                    if self.played.contains(&t.id) {
                        ui.label(RichText::new(&t.title).italics().strong());
                        ui.label(RichText::new(&t.artist).italics());
                        ui.label("Played");
                    } else {
                        ui.strong(&t.title);
                        ui.label(&t.artist);
                    }
                    ui.colored_label(
                        ACCENT,
                        format!("{} BPM   ·   {}", t.bpm, t.key.label(self.cfg.notation)),
                    );
                    ui.label(format!("Key steps: {:+}", graph::steps(t.key, active_key)));
                    if n.factor != 1. {
                        ui.label(format!("Displayed at {} BPM", t.bpm * n.factor));
                    }
                    if !t.genres.is_empty() {
                        ui.label(t.genres.iter().cloned().collect::<Vec<_>>().join(" · "));
                    }
                    if n.missing {
                        ui.colored_label(WARNING, "No weighted genres");
                    } else if self.graph.nodes[self.graph.active_node].missing {
                        ui.label("Genre comparison unavailable");
                    } else {
                        ui.label(format!("{:.0}% genre match", 100. * n.sim));
                    }
                });
        } else if response.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }
        if self.remote.is_serving() {
            for id in cover_requests {
                self.request_remote_cover(id);
            }
        }
    }
}
