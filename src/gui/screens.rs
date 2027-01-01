//! What each screen looks like.

use super::theme::*;
use super::*;
use eframe::egui::{
    Align, Align2, Color32, CursorIcon, FontId, Frame, Id, Layout, Margin, Order, Pos2, Rect, RichText, Role,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo,
};
use th_linux_lcd::shared::{Stat, OVERLAY_SIZE_RANGE, OVERLAY_VERTICAL_RANGE};

const RAIL_W: f32 = 112.0;
const LCD_MAX: f32 = 400.0;

impl App {
    pub(super) fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if self.add.is_none() {
            self.shortcuts(&ctx);
        }
        if self.page == Page::Main {
            self.tick_preview(&ctx);
        }
        self.top_bar(ui);
        match self.page {
            Page::Main => {
                self.rail(ui);
                // Same proportions as the library beside it, which wraps.
                let w = ui.available_width();
                let stage = (280.0 + (w - 580.0) * 3.0 / 7.0).clamp(260.0, LCD_MAX + 80.0);
                egui::Panel::left("stage")
                    .exact_size(stage)
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(Frame::new().fill(BG).inner_margin(Margin::same(20)))
                    .show(ui, |ui| {
                        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.stage(ui));
                    });
                egui::CentralPanel::default()
                    .frame(Frame::new().fill(PANEL).inner_margin(Margin::same(20)))
                    .show(ui, |ui| self.side(ui));
            }
            Page::Settings => {
                egui::CentralPanel::default().frame(Frame::new().fill(BG)).show(ui, |ui| self.settings_page(ui));
            }
        }
        self.add_dialog(&ctx);
        self.messages(&ctx);
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let keys = [egui::Key::Num1, egui::Key::Num2, egui::Key::Num3];
        let pressed = ctx.input(|i| keys.iter().position(|&k| i.modifiers.command && i.key_pressed(k)));
        if let Some(i) = pressed {
            self.switch_slot(Slot::ALL[i]);
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.confirm_write = false;
        }
        let dropped = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).find(|p| p.is_file()));
        if let Some(path) = dropped {
            self.start_add(Some(path));
        }
    }

    // ── Top bar ───────────────────────────────────────────────────────────

    fn top_bar(&mut self, ui: &mut Ui) {
        let frame = Frame::new().fill(BG).inner_margin(Margin::symmetric(20, 9));
        egui::Panel::top("top").exact_size(57.0).resizable(false).frame(frame).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(heading("TH Linux LCD", 15.0));
                ui.add_space(8.0);
                let (text, color) = if !self.daemon_connected {
                    ("Background service stopped", RED)
                } else if !self.daemon_status.device_found {
                    ("Cooler not found", RED)
                } else {
                    ("TH420V2 Ultra connected", GREEN)
                };
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 4.0, color);
                ui.label(RichText::new(text).size(13.0).color(MUTED));

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let settings = self.page == Page::Settings;
                    if button(ui, Kind::Normal, true, if settings { "Back" } else { "Settings" }) {
                        self.page = if settings { Page::Main } else { Page::Settings };
                    }
                    let off = self.daemon_status.screen_off;
                    let label = if off { "Turn screen on" } else { "Turn screen off" };
                    if button(ui, Kind::Normal, self.ready() && !self.writing(), label) {
                        self.set_screen(off);
                    }
                    if !settings {
                        let s = &self.updates.state;
                        let news = if s.installing().is_some() {
                            Some("Updating…".to_string())
                        } else if s.restart_needed().is_some() && s.available().is_none() {
                            Some("Restart to finish updating".to_string())
                        } else {
                            s.available().map(|v| format!("Version {} is out", plain(v)))
                        };
                        if news.is_some_and(|text| link(ui, &text)) {
                            self.page = Page::Settings;
                        }
                    }
                });
            });
        });
    }

    // ── What the cooler shows ─────────────────────────────────────────────

    fn rail(&mut self, ui: &mut Ui) {
        let frame = Frame::new().fill(BG).inner_margin(Margin::symmetric(8, 16));
        egui::Panel::left("rail").exact_size(RAIL_W).resizable(false).frame(frame).show(ui, |ui| {
            for (i, slot) in Slot::ALL.into_iter().enumerate() {
                let item = self.current(slot).map(|it| (it.id.clone(), it.name.clone()));
                let unknown = match slot {
                    Slot::Live if self.daemon_status.streaming => "Not in library",
                    Slot::Live => "Nothing",
                    Slot::Idle if self.on_device.standby.is_some() => "Not in library",
                    Slot::Startup if self.on_device.boot.is_some() => "Not in library",
                    _ => "Not set yet",
                };
                let name = item.as_ref().map_or(unknown, |(_, name)| name);
                let size = Vec2::new(ui.available_width(), 126.0);
                let active = self.slot == slot;
                let resp = tile(ui, size, true, active, &format!("{}: {name}", slot.name()));
                let center = Pos2::new(resp.rect.center().x, resp.rect.top() + 42.0);
                let tex = item.as_ref().and_then(|(id, _)| self.thumb(ui.ctx(), id));
                let p = ui.painter();
                let lit = slot == Slot::Live && self.daemon_status.streaming && self.ready();
                p.circle(center, 30.0, DARK, Stroke::new(2.0, if lit { GREEN } else { EDGE }));
                if let Some(tex) = tex {
                    disc(p, center, 26.0, tex, 0, Color32::WHITE);
                }
                let top = Pos2::new(center.x, center.y + 36.0);
                p.text(top, Align2::CENTER_TOP, slot.name(), semibold(14.0), TEXT);
                let below = Pos2::new(top.x, top.y + 20.0);
                caption(p, below, size.x - 8.0, 1, name, FontId::proportional(12.0), MUTED);
                let hint = match slot {
                    Slot::Live => "Plays while the PC is on",
                    Slot::Idle => "Shown when nothing is playing",
                    Slot::Startup => "Plays when the cooler powers on",
                };
                if resp.on_hover_text(format!("{hint} (Ctrl+{})", i + 1)).clicked() {
                    self.switch_slot(slot);
                }
            }
        });
    }

    // ── Preview and its actions ───────────────────────────────────────────

    fn stage(&mut self, ui: &mut Ui) {
        // Leave room for the name and the buttons in a low window.
        let size = ui.available_width().min(LCD_MAX).min((ui.available_height() - 150.0).max(200.0));
        ui.vertical_centered(|ui| self.lcd(ui, size));
        ui.add_space(8.0);
        if !self.daemon_connected {
            ui.label(heading("The background service isn't running", 20.0));
            ui.label(body("It sends pictures to the cooler, also while this window is closed.", MUTED));
            ui.add_space(4.0);
            if button(
                ui,
                Kind::Primary,
                !self.starting_daemon,
                if self.starting_daemon { "Starting…" } else { "Start it" },
            ) {
                self.ensure_daemon();
            }
        } else if !self.daemon_status.device_found {
            self.no_cooler(ui);
        } else {
            self.actions(ui);
        }
    }

    fn lcd(&mut self, ui: &mut Ui, size: f32) {
        let item = self.selected_item().map(|it| (it.id.clone(), it.name.clone()));
        let movable = self.slot == Slot::Live && self.ready() && item.is_some() && self.overlay_settings().enabled;
        let sense = if movable { Sense::drag() } else { Sense::hover() };
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), sense);
        let name = item.as_ref().map_or("Nothing picked", |(_, n)| n);
        resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, format!("Preview: {name}")));
        let (center, r) = (rect.center(), size / 2.0);
        let writing = self.writing();
        let on = item.as_ref().is_some_and(|(id, _)| self.current(self.slot).is_some_and(|c| &c.id == id));
        let shade = if !self.ready() {
            40
        } else if self.daemon_status.screen_off {
            24
        } else {
            255
        };
        let p = ui.painter();
        p.circle_filled(center, r - 8.0, Color32::from_rgb(5, 6, 7));
        if let Some(tex) = &self.preview_texture {
            disc(p, center, r - 9.0, tex.id(), 0, Color32::from_gray(shade));
        }
        if writing {
            let t = ui.input(|i| i.time) as f32 * 3.6;
            p.circle_stroke(center, r - 3.0, Stroke::new(4.0, AMBER_DIM));
            let arc = (0..=24).map(|i| center + Vec2::angled(t + i as f32 * 0.07) * (r - 3.0)).collect();
            p.line(arc, Stroke::new(4.0, AMBER));
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        } else {
            let edge = if on && shade == 255 { GREEN } else { EDGE };
            p.circle_stroke(center, r - 7.0, Stroke::new(2.0, edge));
        }
        if !self.ready() || self.daemon_status.screen_off {
            let text = match (self.daemon_connected, self.ready()) {
                (false, _) => "Not running",
                (_, false) => "No cooler",
                _ => "Screen off",
            };
            p.text(center, Align2::CENTER_CENTER, text, semibold(15.0), TEXT);
        } else if item.is_none() {
            p.text(center, Align2::CENTER_CENTER, "Nothing picked", semibold(15.0), MUTED);
        }

        if movable {
            let resp = resp.on_hover_cursor(CursorIcon::ResizeVertical);
            if resp.dragged() || resp.drag_stopped() {
                let mut next = self.overlay_settings();
                let range = OVERLAY_VERTICAL_RANGE;
                next.vertical =
                    (next.vertical + resp.drag_delta().y / (size - 18.0)).clamp(*range.start(), *range.end());
                self.edit_overlay(next, resp.drag_stopped());
            }
        }
    }

    fn no_cooler(&mut self, ui: &mut Ui) {
        ui.label(heading("Your cooler isn't connected", 20.0));
        ui.label(body("Unplug its USB cable and plug it back in. The app picks it up by itself.", MUTED));
        ui.label(body(
            "Still nothing? The USB permission rule may be missing. To put it back, run this in the folder you installed from:",
            MUTED,
        ));
        ui.horizontal(|ui| {
            Frame::new().fill(DARK).corner_radius(RADIUS).inner_margin(Margin::symmetric(12, 9)).show(ui, |ui| {
                ui.label(RichText::new("bash install.sh").monospace().size(13.0));
            });
            if button(ui, Kind::Normal, true, "Copy") {
                ui.ctx().copy_text("bash install.sh".into());
                self.say("Copied");
            }
        });
    }

    fn actions(&mut self, ui: &mut Ui) {
        let Some(item) = self.selected_item().cloned() else {
            ui.label(heading("Nothing picked", 20.0));
            ui.label(body("Add a GIF or a picture, then pick it in the library.", MUTED));
            return;
        };
        let busy = self.bg_task.is_some() || self.writing();
        let writing = self.writing();
        let current = self.current(self.slot).map(|it| (it.id.clone(), it.name.clone()));
        let on = current.as_ref().is_some_and(|(id, _)| id == &item.id);

        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if !busy && !self.confirm_write && link(ui, "Remove") {
                    self.remove_selected();
                }
                ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                    ui.add(egui::Label::new(heading(&item.name, 20.0)).truncate());
                });
            });
        });

        let other = current.as_ref().map(|(_, name)| name.as_str());
        let (text, color) = match self.slot {
            _ if writing => (
                "Saving to the cooler. Keep the PC on and the USB cable plugged in. This takes up to a minute.".into(),
                AMBER,
            ),
            Slot::Live if on && self.daemon_status.screen_off => ("Playing, but the screen is off.".into(), MUTED),
            Slot::Live if on => (format!("Playing on the LCD at {:.0} fps", self.daemon_status.fps), GREEN),
            Slot::Live => match other {
                Some(name) => (format!("Preview only. {name} is still playing."), MUTED),
                None => ("Preview only. Nothing is playing now.".into(), MUTED),
            },
            Slot::Idle if on => ("Saved in the cooler. Shows when nothing is playing.".into(), GREEN),
            Slot::Startup if on => ("Saved in the cooler. Plays when it powers on.".into(), GREEN),
            _ => match other {
                Some(name) => (format!("Preview only. {name} is saved in the cooler."), MUTED),
                None => ("Preview only. Nothing was saved from this app yet.".into(), MUTED),
            },
        };
        ui.label(body(text, color));

        if self.confirm_write {
            ui.label(body(
                "This replaces what's saved in the cooler's memory and takes up to a minute. Keep the PC on and the USB \
                 cable plugged in.",
                MUTED,
            ));
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| match self.slot {
            _ if writing => {}
            Slot::Live if on => {
                if button(ui, Kind::Normal, true, "Stop") {
                    self.send(Cmd::Stop);
                }
            }
            Slot::Live => {
                if button(ui, Kind::Primary, !busy, "Play on LCD") {
                    self.play_selected();
                }
            }
            _ if self.confirm_write => {
                if button(ui, Kind::Write, !busy, "Save now") {
                    self.start_write();
                }
                if button(ui, Kind::Normal, true, "Cancel") {
                    self.confirm_write = false;
                }
            }
            _ => {
                let kind = if on { Kind::Normal } else { Kind::Primary };
                if button(ui, kind, !busy, if on { "Save again" } else { "Save to cooler" }) {
                    self.confirm_write = true;
                }
            }
        });
    }

    // ── Library and stats ─────────────────────────────────────────────────

    fn side(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if choice(ui, "Library", self.panel == Panel::Library) {
                self.panel = Panel::Library;
            }
            if self.slot == Slot::Live && choice(ui, "Stats", self.panel == Panel::Stats) {
                self.panel = Panel::Stats;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.panel == Panel::Library && button(ui, Kind::Normal, self.bg_task.is_none(), "Add") {
                    self.start_add(None);
                }
            });
        });
        ui.add_space(12.0);
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.panel {
            Panel::Library => self.library(ui),
            Panel::Stats => self.stats(ui),
        });
    }

    fn library(&mut self, ui: &mut Ui) {
        if self.lib.items.is_empty() && self.bg_task.is_none() {
            ui.label(heading("Your library is empty", 16.0));
            ui.label(body("Add a GIF or a picture to show it on the cooler.", MUTED));
            return;
        }
        let gap = 12.0;
        let width = ui.available_width() - 4.0;
        let cols = ((width + gap) / (104.0 + gap)).floor().max(1.0);
        let size = Vec2::new(((width + gap) / cols - gap).min(120.0), 0.0);
        let disc_r = (size.x / 2.0 - 8.0).min(52.0);
        let size = Vec2::new(size.x, disc_r * 2.0 + 68.0);

        let used: Vec<(String, &str)> =
            Slot::ALL.into_iter().filter_map(|s| Some((self.current(s)?.id.clone(), s.name()))).collect();
        let items: Vec<(String, String)> = self.lib.items.iter().map(|it| (it.id.clone(), it.name.clone())).collect();
        let selected = self.selected[self.slot as usize].clone();
        let busy = self.writing();
        let mut clicked = None;
        egui::Grid::new("library").spacing(Vec2::splat(gap)).show(ui, |ui| {
            for (i, (id, name)) in items.iter().enumerate() {
                if i > 0 && i % cols as usize == 0 {
                    ui.end_row();
                }
                let resp = tile(ui, size, !busy, selected.as_ref() == Some(id), name);
                if self.reveal && selected.as_ref() == Some(id) {
                    self.reveal = false;
                    resp.scroll_to_me(None);
                }
                if !ui.is_rect_visible(resp.rect) {
                    continue;
                }
                let center = Pos2::new(resp.rect.center().x, resp.rect.top() + 8.0 + disc_r);
                let tex = self.thumb(ui.ctx(), id);
                let p = ui.painter();
                match tex {
                    Some(tex) => disc(p, center, disc_r, tex, 0, Color32::WHITE),
                    None => {
                        p.circle_filled(center, disc_r, DARK);
                    }
                }
                let top = Pos2::new(center.x, center.y + disc_r + 6.0);
                let h = caption(p, top, size.x - 6.0, 2, name, medium(14.0), TEXT);
                let places: Vec<&str> = used.iter().filter(|(u, _)| u == id).map(|(_, s)| *s).collect();
                let below = Pos2::new(top.x, top.y + h + 1.0);
                caption(p, below, size.x - 6.0, 1, &places.join(", "), FontId::proportional(12.0), MUTED);
                if resp.on_hover_text(name).clicked() {
                    clicked = Some(id.clone());
                }
            }
        });
        if let Some(id) = clicked {
            self.select(id);
        }
        // Files cannot be dropped on a Wayland window yet (winit).
        if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            ui.add_space(12.0);
            ui.label(RichText::new("Drop a GIF or picture anywhere in this window to add it.").size(13.0).color(MUTED));
        }
    }

    fn stats(&mut self, ui: &mut Ui) {
        let current = self.overlay_settings();
        let mut next = current;
        let mut commit = false; // send to the LCD now (vs. preview only while dragging)
        let usable = self.daemon_connected;
        if checkbox(ui, usable, next.enabled, "Show stats over the GIF", None) {
            next.enabled = !next.enabled;
            commit = true;
        }
        let on = usable && next.enabled;
        ui.add_space(10.0);

        ui.label(heading("Style", 14.0));
        let samples = self.style_samples(ui.ctx());
        let (gap, w) = (8.0, ui.available_width() - 4.0);
        let cols = ((w + gap) / (92.0 + gap)).floor().clamp(2.0, 5.0);
        let size = Vec2::new((w + gap) / cols - gap, 76.0);
        egui::Grid::new("styles").spacing(Vec2::splat(gap)).show(ui, |ui| {
            for (i, style) in OverlayStyle::ALL.into_iter().enumerate() {
                if i > 0 && i % cols as usize == 0 {
                    ui.end_row();
                }
                let active = next.style == style;
                let resp = tile(ui, size, on, active, style.name());
                let p = ui.painter();
                let edge = if active || resp.has_focus() { TEXT } else { LINE };
                p.rect(resp.rect, RADIUS, RAISED, Stroke::new(1.0, edge), StrokeKind::Inside);
                let (tex, full) = samples[i];
                let scale = ((size.x - 8.0) / full.x).min(44.0 / full.y);
                let at = Rect::from_center_size(resp.rect.center_top() + Vec2::new(0.0, 28.0), full * scale);
                let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
                p.image(tex, at, uv, if on { Color32::WHITE } else { Color32::from_gray(110) });
                let ink = if on { TEXT } else { EDGE };
                let pos = resp.rect.center_bottom() - Vec2::new(0.0, 8.0);
                p.text(pos, Align2::CENTER_BOTTOM, style.name(), FontId::proportional(13.0), ink);
                if resp.clicked() {
                    next.style = style;
                    commit = true;
                }
            }
        });
        ui.add_space(14.0);

        ui.label(heading("What to show", 14.0));
        let metrics = self.daemon_status.metrics;
        let all: Vec<Stat> = Stat::ROWS.into_iter().flatten().collect();
        let mut stat_row = |ui: &mut Ui, stat: Stat| {
            let value = stat.value(&metrics).unwrap_or_else(|| "No reading".into());
            if checkbox(ui, on, next.shows(stat), stat.name(), Some(&value)) {
                next.toggle(stat);
                commit = true;
            }
        };
        if ui.available_width() > 440.0 {
            ui.spacing_mut().item_spacing.x = 28.0;
            ui.columns(2, |cols| {
                for (i, stat) in all.into_iter().enumerate() {
                    stat_row(&mut cols[i / 3], stat);
                }
            });
        } else {
            for stat in all {
                stat_row(ui, stat);
            }
        }
        ui.add_space(14.0);

        let mut slider = |ui: &mut Ui, label: &str, note: String, value: &mut f32, range| {
            ui.horizontal(|ui| {
                ui.label(heading(label, 14.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(note).size(13.0).color(MUTED));
                });
            });
            ui.spacing_mut().slider_width = ui.available_width();
            let r = ui.add_enabled(on, egui::Slider::new(value, range).show_value(false));
            r.widget_info(|| WidgetInfo::slider(on, f64::from(*value), label));
            // Preview while dragging, send when released.
            commit |= r.drag_stopped() || (r.changed() && !r.dragged());
        };
        let percent = format!("{:.0}%", next.size * 100.0);
        slider(ui, "Size", percent, &mut next.size, OVERLAY_SIZE_RANGE);
        ui.add_space(6.0);
        slider(ui, "Height", "or drag them on the picture".into(), &mut next.vertical, OVERLAY_VERTICAL_RANGE);

        if next != current || commit {
            self.edit_overlay(next, commit);
        }
    }

    // ── Settings ──────────────────────────────────────────────────────────

    fn settings_page(&mut self, ui: &mut Ui) {
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let side = ((ui.available_width() - 840.0) / 2.0).max(24.0);
            Frame::new().inner_margin(Margin { left: side as i8, right: side as i8, top: 24, bottom: 40 }).show(
                ui,
                |ui| {
                    ui.label(heading("Settings", 24.0));
                    ui.add_space(12.0);
                    let about = "Pick the one that looks upright on your cooler. It applies to everything.";
                    self.section(ui, "Screen rotation", about, Self::rotation_settings);
                    let about = "One file with your library, stats layout and settings.";
                    self.section(ui, "Backup", about, Self::backup_settings);
                    let about = format!("You have version {}.", plain(update::Version::current()));
                    self.section(ui, "Updates", &about, Self::update_settings);
                },
            );
        });
    }

    fn section(&mut self, ui: &mut Ui, title: &str, about: &str, content: fn(&mut Self, &mut Ui)) {
        ui.add_space(8.0);
        ui.separator();
        ui.add_space(14.0);
        let describe = |ui: &mut Ui| {
            ui.label(heading(title, 16.0));
            ui.label(body(about, MUTED));
        };
        if ui.available_width() < 620.0 {
            describe(ui);
            ui.add_space(6.0);
            content(self, ui);
        } else {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(210.0);
                    describe(ui);
                });
                ui.add_space(28.0);
                ui.vertical(|ui| content(self, ui));
            });
        }
        ui.add_space(8.0);
    }

    fn rotation_settings(&mut self, ui: &mut Ui) {
        let sample = self.current(Slot::Live).or(self.lib.items.first()).map(|it| it.id.clone());
        let tex = sample.and_then(|id| self.thumb(ui.ctx(), &id));
        ui.horizontal(|ui| {
            for r in [0, 90, 180, 270] {
                let label = format!("{r}°");
                let free = self.bg_task.is_none() && !self.writing();
                let resp = tile(ui, Vec2::new(88.0, 108.0), free, self.settings.rotation == r, &label);
                let center = resp.rect.center_top() + Vec2::new(0.0, 44.0);
                let p = ui.painter();
                match tex {
                    Some(tex) => disc(p, center, 32.0, tex, r, Color32::WHITE),
                    None => {
                        p.circle(center, 32.0, DARK, Stroke::new(1.0, EDGE));
                        let up = Vec2::angled((r as f32 - 90.0).to_radians()) * 20.0;
                        p.arrow(center - up, up * 2.0, Stroke::new(2.0, TEXT));
                    }
                }
                let pos = resp.rect.center_bottom() - Vec2::new(0.0, 8.0);
                p.text(pos, Align2::CENTER_BOTTOM, &label, semibold(14.0), TEXT);
                if resp.clicked() && self.settings.rotation != r {
                    if self.on_device != OnDevice::default() {
                        self.say("To turn the idle picture and startup animation too, save them to the cooler again.");
                    }
                    self.set_rotation(r);
                }
            }
        });
    }

    fn backup_settings(&mut self, ui: &mut Ui) {
        let free = self.bg_task.is_none();
        ui.horizontal(|ui| {
            if button(ui, Kind::Normal, free, "Export backup") {
                self.export_backup();
            }
            if button(ui, Kind::Normal, free, "Import backup") {
                self.pick_backup();
            }
        });
        if !self.backup_note.is_empty() {
            ui.label(body(&self.backup_note, MUTED));
        }
        let Some(p) = &mut self.picked_backup else { return };
        let (mut go, mut cancel) = (false, false);
        ui.add_space(4.0);
        note_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let file = p.path.file_name().unwrap_or_default().to_string_lossy();
            ui.label(heading(format!("{file}: {} and settings", count(p.items, "item")), 14.0));
            if radio(ui, true, !p.replace, "Add to what I have") {
                p.replace = false;
            }
            if radio(ui, true, p.replace, "Replace my library and settings") {
                p.replace = true;
            }
            let about = if p.replace {
                "Anything in your library that isn't in the backup is deleted. You can't undo this."
            } else {
                "Nothing is removed, and your settings stay as they are."
            };
            ui.label(body(about, if p.replace { AMBER } else { MUTED }));
            ui.label(body("What's saved in the cooler itself doesn't change until you save to it again.", MUTED));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let label = if p.replace { "Replace" } else { "Import" };
                go = button(ui, if p.replace { Kind::Write } else { Kind::Primary }, free, label);
                cancel = button(ui, Kind::Normal, true, "Cancel");
            });
        });
        if go {
            self.import_backup();
        } else if cancel {
            self.picked_backup = None;
        }
    }

    fn update_settings(&mut self, ui: &mut Ui) {
        let can_install = update::can_self_update();
        let idle = self.bg_task.is_none() && !self.daemon_status.flash_busy;
        let up = &mut self.updates;
        let (available, installing, restart) = (up.state.available(), up.state.installing(), up.state.restart_needed());
        let mut restart_now = false;
        if available.is_some() || installing.is_some() || restart.is_some() {
            note_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                if let Some(v) = installing {
                    ui.label(heading(format!("Installing version {}", plain(v)), 14.0));
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(14.0).color(AMBER));
                        ui.label(body("This takes a few minutes. You can keep using the app.", MUTED));
                    });
                } else if let Some(v) = available {
                    ui.label(heading(format!("Version {} is out", plain(v)), 14.0));
                    if let Some(f) = up.state.failed() {
                        ui.label(body(format!("The last try failed: {}", f.msg), RED));
                        ui.label(body(format!("Details are in {}", update::log_path().display()), MUTED));
                    } else if can_install {
                        ui.label(body(
                            "It is built on this PC, which takes a few minutes. The LCD pauses briefly at the end.",
                            MUTED,
                        ));
                    } else {
                        ui.label(body("This copy came from a package. Update it the way you installed it.", MUTED));
                    }
                    ui.horizontal(|ui| {
                        if can_install && button(ui, Kind::Primary, idle, "Update now") {
                            up.install();
                        }
                        if button(ui, Kind::Normal, true, "What's new") {
                            update::open_url(&update::changes_url(v));
                        }
                    });
                } else if let Some(v) = restart {
                    ui.label(heading(format!("Version {} is installed", plain(v)), 14.0));
                    ui.label(body("Restart the app to use it.", MUTED));
                    restart_now = button(ui, Kind::Primary, idle, "Restart app");
                }
            });
            ui.add_space(8.0);
        }

        let mut prefs = up.prefs;
        ui.label(heading("When a new version comes out", 14.0));
        if radio(ui, can_install, prefs.check && prefs.auto_install && can_install, "Install it automatically") {
            (prefs.check, prefs.auto_install) = (true, true);
        }
        if !can_install {
            ui.label(body("Not possible here: only a copy installed with install.sh can update itself.", MUTED));
        }
        if radio(ui, true, prefs.check && !(prefs.auto_install && can_install), "Tell me, and I decide") {
            (prefs.check, prefs.auto_install) = (true, false);
        }
        if radio(ui, true, !prefs.check, "Don't check") {
            (prefs.check, prefs.auto_install) = (false, false);
        }
        if prefs != up.prefs {
            up.prefs = prefs;
            if let Err(e) = update::save_prefs(&self.data_dir, &prefs) {
                up.message = format!("Error: {e}");
            }
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let checking = up.checking.is_some();
            let label = if checking { "Checking…" } else { "Check now" };
            if button(ui, Kind::Normal, !checking && installing.is_none(), label) {
                up.check_now();
            }
            let color = if up.message.starts_with("Error") { RED } else { MUTED };
            ui.label(body(&up.message, color));
        });
        if restart_now {
            // Replaces this process; only returns on failure.
            self.forget_removed();
            let e = Command::new(shared::app_exe()).exec();
            self.error(format!("The app could not restart: {e}"));
        }
    }

    // ── Dialog and messages ───────────────────────────────────────────────

    fn add_dialog(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.add else { return };
        let fit = d.fit();
        if d.preview.as_ref().is_none_or(|(_, made)| *made != fit) {
            let img = fitted(&d.image, fit, 400);
            let image = egui::ColorImage::from_rgb([400, 400], &img);
            d.preview = Some((ctx.load_texture("crop", image, TextureOptions::LINEAR), fit));
        }
        let (mut add, mut cancel) = (false, false);
        let frame =
            Frame::new().fill(PANEL).stroke(Stroke::new(1.0, EDGE)).corner_radius(12).inner_margin(Margin::same(24));
        let shown = egui::Modal::new(Id::unique("add"))
            .backdrop_color(Color32::from_black_alpha(184))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(548.0);
                ui.horizontal_top(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(230.0), Sense::hover());
                    if let Some((tex, _)) = &d.preview {
                        disc(ui.painter(), rect.center(), 115.0, tex.id(), 0, Color32::WHITE);
                    }
                    ui.add_space(16.0);
                    ui.vertical(|ui| {
                        ui.label(heading("Add to library", 20.0));
                        ui.add_space(4.0);
                        let label = ui.label(heading("Name", 14.0));
                        let edit = egui::TextEdit::singleline(&mut d.name)
                            .desired_width(f32::INFINITY)
                            .char_limit(80)
                            .margin(Margin::symmetric(12, 10));
                        ui.add(edit).labelled_by(label.id);
                        let (w, h) = d.image.dimensions();
                        if w != h {
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                if choice(ui, "Fill the circle", !d.whole) {
                                    d.whole = false;
                                }
                                if choice(ui, "Show all of it", d.whole) {
                                    d.whole = true;
                                }
                            });
                            ui.add_space(4.0);
                            let text = if w > h { "Move left or right" } else { "Move up or down" };
                            ui.label(heading(text, 14.0));
                            ui.spacing_mut().slider_width = ui.available_width();
                            let slider = egui::Slider::new(&mut d.at, 0.0..=1.0).show_value(false);
                            ui.add_enabled(!d.whole, slider)
                                .widget_info(|| WidgetInfo::slider(!d.whole, f64::from(d.at), text));
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            add = button(ui, Kind::Primary, true, "Add to library");
                            cancel = button(ui, Kind::Normal, true, "Cancel");
                        });
                    });
                });
            });
        if add {
            self.finish_add();
        } else if cancel || shown.should_close() {
            self.add = None;
        }
    }

    /// One message at the bottom: work in progress, or what just happened.
    fn messages(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let p = ctx.layer_painter(egui::LayerId::new(Order::Foreground, Id::unique("drop")));
            let area = ctx.content_rect();
            p.rect_filled(area, 0, Color32::from_black_alpha(184));
            p.text(area.center(), Align2::CENTER_CENTER, "Drop to add it to your library", semibold(20.0), TEXT);
        }
        let task = self.bg_task.as_ref().filter(|t| t.writing.is_none());
        let import = task.and_then(|t| t.import.clone());
        let working = task.map(|t| match t.import.as_ref().map_or(0, |ctl| ctl.percent()) {
            0 => t.label.clone(),
            percent => format!("{} {percent}%", t.label),
        });
        let toast = self.toast.as_ref().map(|t| (t.text.clone(), t.error));
        let (text, error) = match (toast, &working) {
            (Some(t), _) => t,
            (None, Some(label)) => (label.clone(), false),
            (None, None) => return,
        };
        let only_working = self.toast.is_none();
        let can_undo = !error && !only_working && self.removed.is_some();
        let (mut undo, mut close) = (false, false);
        egui::Area::new(Id::unique("message"))
            .order(Order::Tooltip)
            .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -20.0))
            .show(ctx, |ui| {
                Frame::new().fill(TEXT).corner_radius(RADIUS).inner_margin(Margin::symmetric(16, 10)).show(ui, |ui| {
                    ui.set_max_width(560.0);
                    ui.horizontal(|ui| {
                        if only_working {
                            ui.add(egui::Spinner::new().size(14.0).color(BG));
                        }
                        let ink = if error { Color32::from_rgb(140, 28, 18) } else { BG };
                        let text = RichText::new(text).font(medium(14.0)).color(ink);
                        let extra = if error || can_undo || only_working { 70.0 } else { 0.0 };
                        ui.scope(|ui| {
                            ui.set_max_width(530.0 - extra);
                            ui.add(egui::Label::new(text).wrap());
                        });
                        let action = |ui: &mut Ui, label: &str| {
                            let text = RichText::new(label).font(semibold(14.0)).color(BG).underline();
                            ui.add(egui::Button::new(text).frame(false)).clicked()
                        };
                        if can_undo {
                            undo = action(ui, "Undo");
                        } else if error {
                            close = action(ui, "Close");
                        } else if let Some(ctl) = import.filter(|_| only_working) {
                            if action(ui, "Cancel") {
                                ctl.cancel();
                            }
                        }
                    });
                });
            });
        if undo {
            self.undo_remove();
        } else if close {
            self.toast = None;
        }
    }
}

/// "0.2.0", without the tag's "v".
fn plain(v: update::Version) -> String {
    v.to_string().trim_start_matches('v').to_string()
}
