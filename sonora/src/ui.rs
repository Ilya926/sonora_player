//! Интерфейс: тёмная тема, иконки рисуются векторно (без зависимости от шрифтов),
//! список треков виртуализирован (рисуются только видимые строки), обложка — одна текстура 112 px.

use crate::soundcloud::Track;
use crate::wave::Feedback;
use crate::{auth, App, View, MOODS};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CursorIcon, FontId, Frame, Layout, Margin, Painter, Pos2,
    Rect, Response, RichText, Rounding, Sense, Shape, Stroke, Ui,
};
use std::sync::atomic::Ordering::Relaxed;

pub const ACCENT: Color32 = Color32::from_rgb(255, 85, 0);
pub const BG: Color32 = Color32::from_rgb(18, 18, 20);
pub const SIDE: Color32 = Color32::from_rgb(12, 12, 14);
pub const BAR: Color32 = Color32::from_rgb(22, 22, 25);
pub const TEXT: Color32 = Color32::from_rgb(236, 236, 240);
pub const WEAK: Color32 = Color32::from_rgb(138, 138, 150);
pub const HEART: Color32 = Color32::from_rgb(255, 64, 96);

pub fn apply_theme(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = BAR;
    v.extreme_bg_color = Color32::from_rgb(30, 30, 34);
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = Color32::from_rgb(130, 50, 12);
    v.widgets.inactive.weak_bg_fill = Color32::from_rgb(40, 40, 46);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(54, 54, 62);
    v.widgets.active.weak_bg_fill = Color32::from_rgb(70, 70, 80);
    let r = Rounding::same(8.0);
    v.widgets.noninteractive.rounding = r;
    v.widgets.inactive.rounding = r;
    v.widgets.hovered.rounding = r;
    v.widgets.active.rounding = r;
    v.widgets.open.rounding = r;
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(12.0, 6.0);
        s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(14.5));
        s.text_styles.insert(egui::TextStyle::Button, FontId::proportional(14.5));
        s.text_styles.insert(egui::TextStyle::Small, FontId::proportional(12.0));
    });
}

pub fn fmt_time(secs: f32) -> String {
    let s = secs.max(0.0) as u32;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

// ---------------------------------------------------------------- иконки

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Play,
    Pause,
    Next,
    Prev,
    Heart,
    Cross,
}

pub fn draw_icon(p: &Painter, c: Pos2, s: f32, icon: Icon, color: Color32) {
    let poly = |pts: Vec<Pos2>| {
        p.add(Shape::convex_polygon(pts, color, Stroke::NONE));
    };
    match icon {
        Icon::Play => poly(vec![
            c + vec2(-0.55 * s, -0.8 * s),
            c + vec2(-0.55 * s, 0.8 * s),
            c + vec2(0.85 * s, 0.0),
        ]),
        Icon::Pause => {
            for dx in [-0.45f32, 0.45] {
                p.rect_filled(
                    Rect::from_center_size(c + vec2(dx * s, 0.0), vec2(0.4 * s, 1.5 * s)),
                    1.5,
                    color,
                );
            }
        }
        Icon::Next => {
            poly(vec![
                c + vec2(-0.7 * s, -0.7 * s),
                c + vec2(-0.7 * s, 0.7 * s),
                c + vec2(0.45 * s, 0.0),
            ]);
            p.rect_filled(Rect::from_center_size(c + vec2(0.7 * s, 0.0), vec2(0.25 * s, 1.4 * s)), 1.0, color);
        }
        Icon::Prev => {
            poly(vec![
                c + vec2(0.7 * s, -0.7 * s),
                c + vec2(0.7 * s, 0.7 * s),
                c + vec2(-0.45 * s, 0.0),
            ]);
            p.rect_filled(Rect::from_center_size(c + vec2(-0.7 * s, 0.0), vec2(0.25 * s, 1.4 * s)), 1.0, color);
        }
        Icon::Heart => {
            let r = 0.58 * s;
            p.circle_filled(c + vec2(-0.5 * s, -0.28 * s), r, color);
            p.circle_filled(c + vec2(0.5 * s, -0.28 * s), r, color);
            poly(vec![
                c + vec2(-1.07 * s, -0.1 * s),
                c + vec2(1.07 * s, -0.1 * s),
                c + vec2(0.0, 1.1 * s),
            ]);
        }
        Icon::Cross => {
            let k = 0.6 * s;
            let st = Stroke::new((0.28 * s).max(1.5), color);
            p.line_segment([c + vec2(-k, -k), c + vec2(k, k)], st);
            p.line_segment([c + vec2(-k, k), c + vec2(k, -k)], st);
        }
    }
}

pub fn icon_button(ui: &mut Ui, icon: Icon, size: f32, color: Color32, tip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(tip);
    if resp.hovered() {
        ui.painter().circle_filled(rect.center(), size * 0.5, Color32::from_white_alpha(16));
    }
    let col = if resp.hovered() && icon != Icon::Heart { Color32::WHITE } else { color };
    draw_icon(ui.painter(), rect.center(), size * 0.3, icon, col);
    resp
}

pub fn play_button(ui: &mut Ui, playing: bool) -> Response {
    let size = 44.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let fill = if resp.hovered() { Color32::WHITE } else { Color32::from_rgb(230, 230, 235) };
    ui.painter().circle_filled(rect.center(), size * 0.5, fill);
    let icon = if playing { Icon::Pause } else { Icon::Play };
    let shift = if playing { 0.0 } else { 1.5 };
    draw_icon(ui.painter(), rect.center() + vec2(shift, 0.0), size * 0.2, icon, Color32::from_rgb(18, 18, 20));
    resp
}

// ---------------------------------------------------------------- виджеты

/// Полоса прогресса/громкости. `live` — отдавать значение сразу при перетаскивании (громкость),
/// иначе только при отпускании (перемотка). Возвращает долю 0..1.
pub fn bar(ui: &mut Ui, frac: f32, width: f32, live: bool, drag: &mut Option<f32>) -> Option<f32> {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 18.0), Sense::click_and_drag());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let at = |r: &Response| {
        r.interact_pointer_pos()
            .map(|p| ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0))
    };
    let mut out = None;
    if resp.dragged() || resp.is_pointer_button_down_on() {
        if let Some(f) = at(&resp) {
            *drag = Some(f);
            if live {
                out = Some(f);
            }
        }
    }
    if resp.drag_stopped() || resp.clicked() {
        if !live {
            out = at(&resp).or(*drag);
        }
        *drag = None;
    }
    let shown = drag.unwrap_or(frac).clamp(0.0, 1.0);
    let hot = resp.hovered() || drag.is_some();
    let p = ui.painter();
    let cy = rect.center().y;
    let track = Rect::from_min_max(pos2(rect.left(), cy - 2.0), pos2(rect.right(), cy + 2.0));
    p.rect_filled(track, 2.0, Color32::from_rgb(52, 52, 60));
    let filled = Rect::from_min_max(track.min, pos2(rect.left() + rect.width() * shown, track.max.y));
    p.rect_filled(filled, 2.0, if hot { ACCENT } else { Color32::from_rgb(220, 220, 225) });
    if hot {
        p.circle_filled(pos2(filled.right(), cy), 6.0, Color32::WHITE);
    }
    out
}

pub fn nav_item(ui: &mut Ui, label: &str, selected: bool, badge: Option<String>) -> Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 34.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let p = ui.painter_at(rect);
    if selected {
        p.rect_filled(rect, 8.0, Color32::from_rgba_unmultiplied(255, 85, 0, 34));
        p.rect_filled(
            Rect::from_min_size(rect.min + vec2(0.0, 8.0), vec2(3.0, rect.height() - 16.0)),
            2.0,
            ACCENT,
        );
    } else if resp.hovered() {
        p.rect_filled(rect, 8.0, Color32::from_white_alpha(14));
    }
    let col = if selected { Color32::WHITE } else { Color32::from_rgb(200, 200, 208) };
    let clip = Rect::from_min_max(rect.min, pos2(rect.right() - 44.0, rect.bottom()));
    ui.painter_at(clip).text(
        pos2(rect.left() + 14.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(14.5),
        col,
    );
    if let Some(b) = badge {
        p.text(
            pos2(rect.right() - 10.0, rect.center().y),
            Align2::RIGHT_CENTER,
            b,
            FontId::proportional(12.0),
            WEAK,
        );
    }
    resp
}

pub fn accent_button(ui: &mut Ui, label: &str, width: f32) -> Response {
    let w = if width > 0.0 { width } else { label.chars().count() as f32 * 8.6 + 36.0 };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 34.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let fill = if resp.hovered() { Color32::from_rgb(255, 110, 40) } else { ACCENT };
    ui.painter().rect_filled(rect, 17.0, fill);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, FontId::proportional(14.5), Color32::WHITE);
    resp
}

pub fn pill(ui: &mut Ui, label: &str, selected: bool) -> Response {
    let w = label.chars().count() as f32 * 8.0 + 26.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let (fill, col) = if selected {
        (ACCENT, Color32::WHITE)
    } else if resp.hovered() {
        (Color32::from_rgb(52, 52, 60), TEXT)
    } else {
        (Color32::from_rgb(38, 38, 44), Color32::from_rgb(200, 200, 208))
    };
    ui.painter().rect_filled(rect, 14.0, fill);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, FontId::proportional(13.5), col);
    resp
}

#[derive(Clone, Copy, PartialEq)]
pub enum RowAction {
    None,
    Play,
    ToggleLike,
}

pub fn track_row(
    ui: &mut Ui,
    t: &Track,
    idx: usize,
    is_cur: bool,
    playing: bool,
    liked: bool,
    can_like: bool,
) -> RowAction {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 42.0), Sense::click());
    let hov = resp.hovered();
    let cy = rect.center().y;
    if is_cur {
        ui.painter().rect_filled(rect, 8.0, Color32::from_rgba_unmultiplied(255, 85, 0, 28));
    } else if hov {
        ui.painter().rect_filled(rect, 8.0, Color32::from_white_alpha(12));
    }
    let p = ui.painter_at(rect);

    let num_c = pos2(rect.left() + 22.0, cy);
    if is_cur {
        draw_icon(&p, num_c, 5.0, if playing { Icon::Pause } else { Icon::Play }, ACCENT);
    } else if hov {
        draw_icon(&p, num_c, 5.0, Icon::Play, TEXT);
    } else {
        p.text(num_c, Align2::CENTER_CENTER, (idx + 1).to_string(), FontId::proportional(12.5), WEAK);
    }

    let dur = if t.duration_ms > 0 { fmt_time(t.duration_ms as f32 / 1000.0) } else { String::new() };
    p.text(pos2(rect.right() - 14.0, cy), Align2::RIGHT_CENTER, dur, FontId::proportional(12.5), WEAK);

    let heart_rect = Rect::from_center_size(pos2(rect.right() - 70.0, cy), vec2(30.0, 30.0));
    if can_like && (liked || hov) {
        let col = if liked { HEART } else { Color32::from_rgb(110, 110, 120) };
        draw_icon(&p, heart_rect.center(), 7.0, Icon::Heart, col);
    }

    let text_x = rect.left() + 46.0;
    let clip = Rect::from_min_max(pos2(text_x, rect.top()), pos2(heart_rect.left() - 6.0, rect.bottom()));
    let pc = ui.painter_at(clip);
    pc.text(
        pos2(text_x, rect.top() + 14.0),
        Align2::LEFT_CENTER,
        &t.title,
        FontId::proportional(14.5),
        if is_cur { ACCENT } else { TEXT },
    );
    pc.text(
        pos2(text_x, rect.top() + 31.0),
        Align2::LEFT_CENTER,
        &t.artist,
        FontId::proportional(12.0),
        WEAK,
    );

    if resp.clicked() {
        let on_heart = can_like && resp.interact_pointer_pos().map_or(false, |pp| heart_rect.contains(pp));
        return if on_heart { RowAction::ToggleLike } else { RowAction::Play };
    }
    RowAction::None
}

// ---------------------------------------------------------------- панели

impl App {
    fn view_title(&self) -> String {
        match &self.view {
            View::Search => "Поиск".into(),
            View::Wave => "Моя волна".into(),
            View::Likes => "Мои лайки".into(),
            View::Feed => "Лента подписок".into(),
            View::Local => "Файлы".into(),
            View::Playlist(k) => self
                .playlists
                .iter()
                .find(|p| &p.key == k)
                .map(|p| p.title.clone())
                .unwrap_or_else(|| "Плейлист".into()),
        }
    }

    pub fn draw_side(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("nav")
            .exact_width(228.0)
            .resizable(false)
            .frame(Frame::none().fill(SIDE).inner_margin(Margin::same(14.0)))
            .show(ctx, |ui| {
                ui.add_space(2.0);
                ui.label(RichText::new("Sonora").size(26.0).strong().color(ACCENT));
                ui.add_space(12.0);

                let acc_h = if self.login_busy { 214.0 } else { 84.0 };
                let nav_h = (ui.available_height() - acc_h).max(90.0);
                let mut go: Option<View> = None;
                ui.allocate_ui(vec2(ui.available_width(), nav_h), |ui| {
                    ui.push_id("nav_scroll", |ui| {
                        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            if nav_item(ui, "Поиск", self.view == View::Search, None).clicked() {
                                go = Some(View::Search);
                            }
                            if nav_item(ui, "Моя волна", self.view == View::Wave, None).clicked() {
                                go = Some(View::Wave);
                            }
                            if self.user.is_some() {
                                if nav_item(ui, "Мои лайки", self.view == View::Likes, None).clicked() {
                                    go = Some(View::Likes);
                                }
                                if nav_item(ui, "Лента подписок", self.view == View::Feed, None).clicked() {
                                    go = Some(View::Feed);
                                }
                                ui.add_space(14.0);
                                ui.label(RichText::new("ПЛЕЙЛИСТЫ").size(11.0).color(WEAK));
                                ui.add_space(2.0);
                                if self.playlists_loading {
                                    ui.label(RichText::new("Загрузка…").size(12.0).color(WEAK));
                                } else if self.playlists.is_empty() {
                                    ui.label(RichText::new("Плейлистов нет").size(12.0).color(WEAK));
                                }
                                for pl in &self.playlists {
                                    let sel = matches!(&self.view, View::Playlist(k) if *k == pl.key);
                                    let badge = if pl.count > 0 { Some(pl.count.to_string()) } else { None };
                                    if nav_item(ui, &pl.title, sel, badge).clicked() {
                                        go = Some(View::Playlist(pl.key.clone()));
                                    }
                                }
                            }
                        });
                    });
                });
                if let Some(v) = go {
                    self.open_view(v);
                }

                ui.separator();
                ui.add_space(6.0);
                self.draw_account(ui);
            });
    }

    fn draw_account(&mut self, ui: &mut Ui) {
        if let Some(name) = self.user.clone() {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::hover());
                ui.painter().circle_filled(rect.center(), 17.0, Color32::from_rgb(60, 60, 68));
                let initial = name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, initial, FontId::proportional(16.0), TEXT);
                ui.vertical(|ui| {
                    ui.set_max_width(130.0);
                    ui.add(egui::Label::new(RichText::new(&name).strong()).wrap_mode(egui::TextWrapMode::Truncate));
                    let out = ui
                        .add(egui::Label::new(RichText::new("Выйти").size(12.0).color(WEAK)).sense(Sense::click()))
                        .on_hover_cursor(CursorIcon::PointingHand);
                    if out.clicked() {
                        self.logout();
                    }
                });
            });
        } else if self.login_busy {
            ui.label(RichText::new("Ждём подтверждения входа в браузере…").size(12.5).color(WEAK));
            if let Some(url) = self.login_url.clone() {
                ui.add_space(4.0);
                ui.label(RichText::new("Браузер не открылся? Откройте ссылку вручную:").size(12.0).color(WEAK));
                let mut shown = url.clone();
                ui.add(egui::TextEdit::singleline(&mut shown).desired_width(f32::INFINITY));
                ui.horizontal(|ui| {
                    if ui.button("Открыть").clicked() {
                        let _ = auth::open_browser(&url);
                    }
                    if ui.button("Копировать").clicked() {
                        ui.ctx().copy_text(url.clone());
                    }
                });
            }
            if ui.button("Отмена").clicked() {
                self.cancel.store(true, Relaxed);
            }
        } else if self.sc.is_none() {
            ui.label(
                RichText::new("Впишите ключи SoundCloud в config.toml и перезапустите плеер")
                    .size(12.0)
                    .color(WEAK),
            );
        } else {
            let w = ui.available_width();
            if accent_button(ui, "Войти через SoundCloud", w).clicked() {
                self.login();
            }
        }
    }

    pub fn draw_bottom(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("player")
            .exact_height(96.0)
            .frame(Frame::none().fill(BAR).inner_margin(Margin::symmetric(18.0, 12.0)))
            .show(ctx, |ui| {
                let w = ui.available_width();
                let h = ui.available_height();
                let side_w = (w * 0.27).clamp(170.0, 340.0);
                let mid_w = (w - 2.0 * side_w - 2.0 * ui.spacing().item_spacing.x).max(240.0);

                let t = self.cur_track().cloned();
                let playing = self.engine.is_playing();
                let dur_ms = self
                    .engine
                    .sh
                    .dur_ms
                    .load(Relaxed)
                    .max(t.as_ref().map_or(0, |t| t.duration_ms));
                let dur = (dur_ms as f32 / 1000.0).max(1.0);
                let pos = (self.engine.position_ms() as f32 / 1000.0).min(dur);
                let shown_pos = self.seek_drag.map_or(pos, |f| f * dur);

                ui.horizontal(|ui| {
                    // ---- слева: обложка и название
                    ui.allocate_ui_with_layout(vec2(side_w, h), Layout::left_to_right(Align::Center), |ui| {
                        let (rect, _) = ui.allocate_exact_size(vec2(60.0, 60.0), Sense::hover());
                        let tex = match (&self.cover, &t) {
                            (Some((id, tex)), Some(tr)) if *id == tr.id => Some(tex.id()),
                            _ => None,
                        };
                        match tex {
                            Some(id) => {
                                ui.painter().image(
                                    id,
                                    rect,
                                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            }
                            None => {
                                ui.painter().rect_filled(rect, 8.0, Color32::from_rgb(38, 38, 44));
                            }
                        }
                        ui.vertical(|ui| {
                            ui.set_max_width((side_w - 76.0).max(60.0));
                            if let Some(tr) = &t {
                                ui.add(
                                    egui::Label::new(RichText::new(&tr.title).strong().size(14.5))
                                        .wrap_mode(egui::TextWrapMode::Truncate),
                                );
                                ui.add(
                                    egui::Label::new(RichText::new(&tr.artist).size(12.5).color(WEAK))
                                        .wrap_mode(egui::TextWrapMode::Truncate),
                                );
                                let f = self.engine.format();
                                if !f.is_empty() {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&f).size(11.0).color(Color32::from_rgb(110, 110, 120)),
                                        )
                                        .wrap_mode(egui::TextWrapMode::Truncate),
                                    )
                                    .on_hover_text(f.clone());
                                }
                            } else {
                                ui.label(RichText::new("Ничего не играет").color(WEAK));
                            }
                        });
                    });

                    // ---- по центру: управление и перемотка
                    ui.allocate_ui_with_layout(vec2(mid_w, h), Layout::top_down(Align::LEFT), |ui| {
                        ui.spacing_mut().item_spacing = vec2(14.0, 4.0);
                        ui.allocate_ui_with_layout(vec2(mid_w, 46.0), Layout::left_to_right(Align::Center), |ui| {
                            ui.add_space(((mid_w - 132.0) / 2.0).max(0.0));
                            if icon_button(ui, Icon::Prev, 30.0, TEXT, "Предыдущий").clicked() {
                                self.prev();
                            }
                            if play_button(ui, playing).clicked() {
                                self.engine.toggle_pause();
                                self.announce();
                            }
                            if icon_button(ui, Icon::Next, 30.0, TEXT, "Дальше").clicked() {
                                self.skip();
                            }
                        });
                        ui.allocate_ui_with_layout(vec2(mid_w, 20.0), Layout::left_to_right(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            ui.add_sized(
                                vec2(40.0, 16.0),
                                egui::Label::new(RichText::new(fmt_time(shown_pos)).size(12.0).color(WEAK)),
                            );
                            let bw = (mid_w - 100.0).max(60.0);
                            if let Some(f) = bar(ui, pos / dur, bw, false, &mut self.seek_drag) {
                                self.engine.seek((f * dur) as f64);
                                self.announce();
                            }
                            ui.add_sized(
                                vec2(40.0, 16.0),
                                egui::Label::new(RichText::new(fmt_time(dur)).size(12.0).color(WEAK)),
                            );
                        });
                    });

                    // ---- справа: лайк, «не то», громкость
                    ui.allocate_ui_with_layout(vec2(side_w, h), Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        if let Some(f) = bar(ui, self.volume, 96.0, true, &mut self.vol_drag) {
                            self.volume = f;
                            self.engine.set_volume(f);
                        }
                        let liked = t.as_ref().map_or(false, |t| self.liked.contains(&t.id));
                        let can_like = self.user.is_some() && t.as_ref().map_or(false, |t| t.local.is_none());
                        if can_like {
                            let col = if liked { HEART } else { Color32::from_rgb(130, 130, 140) };
                            let tip = if liked { "Убрать из лайков" } else { "Нравится (сохранится в аккаунте)" };
                            if icon_button(ui, Icon::Heart, 34.0, col, tip).clicked() {
                                if let Some(tr) = t.clone() {
                                    self.toggle_like(tr);
                                }
                            }
                        }
                        if t.as_ref().map_or(false, |t| t.local.is_none()) {
                            if icon_button(ui, Icon::Cross, 30.0, WEAK, "Не то: пропустить и не предлагать похожее")
                                .clicked()
                            {
                                self.react(Feedback::Dislike);
                            }
                        }
                    });
                });
            });
    }

    pub fn draw_center(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(Frame::none().fill(BG).inner_margin(Margin::symmetric(24.0, 20.0)))
            .show(ctx, |ui| {
                ui.label(RichText::new(self.view_title()).size(26.0).strong());
                ui.add_space(8.0);

                match self.view.clone() {
                    View::Search => {
                        ui.horizontal(|ui| {
                            let r = ui.add(
                                egui::TextEdit::singleline(&mut self.query)
                                    .hint_text("Название трека, артист, тег")
                                    .font(FontId::proportional(15.0))
                                    .desired_width((ui.available_width() - 110.0).max(120.0)),
                            );
                            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if accent_button(ui, "Найти", 90.0).clicked() || enter {
                                self.do_search();
                            }
                        });
                    }
                    View::Wave => {
                        let hint = if self.user.is_some() {
                            "Подборка по вашим лайкам и тому, что вы слушаете. Лайки и пропуски меняют вкус."
                        } else {
                            "Подборка по тому, что вы слушаете. Войдите в SoundCloud, чтобы начать с ваших лайков."
                        };
                        ui.label(RichText::new(hint).size(13.0).color(WEAK));
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            for (i, (name, _)) in MOODS.iter().enumerate() {
                                if pill(ui, name, self.mood == i).clicked() && self.mood != i {
                                    self.mood = i;
                                    self.mood_changed();
                                }
                            }
                        });
                        ui.add_space(8.0);
                        if self.wave {
                            if accent_button(ui, "Остановить волну", 0.0).clicked() {
                                self.stop_wave();
                            }
                        } else if accent_button(ui, "Запустить волну", 0.0).clicked() {
                            self.start_wave();
                        }
                    }
                    _ => {}
                }

                let use_queue = matches!(self.view, View::Wave | View::Local);
                let n = if use_queue { self.queue.len() } else { self.list.len() };
                if n > 0 {
                    let tail = if use_queue {
                        ""
                    } else if self.list_loading {
                        " · подгружаю…"
                    } else if self.list_next.is_some() {
                        " · остальные подгрузятся при прокрутке"
                    } else {
                        ""
                    };
                    ui.add_space(6.0);
                    ui.label(RichText::new(format!("{n} треков{tail}")).size(12.5).color(WEAK));
                }
                if !self.status.is_empty() {
                    ui.label(RichText::new(&self.status).size(12.5).color(Color32::from_rgb(255, 170, 120)));
                }
                ui.add_space(6.0);
                self.draw_list(ui);
            });
    }

    fn draw_list(&mut self, ui: &mut Ui) {
        let use_queue = matches!(self.view, View::Wave | View::Local);
        let n = if use_queue { self.queue.len() } else { self.list.len() };
        if n == 0 {
            let msg = match &self.view {
                View::Search => {
                    if self.list_loading {
                        "Ищем…"
                    } else {
                        "Введите запрос и нажмите Enter"
                    }
                }
                View::Wave => {
                    if self.wave {
                        "Собираю волну…"
                    } else {
                        ""
                    }
                }
                View::Local => "Перетащите аудиофайлы в окно плеера",
                _ => {
                    if self.list_loading {
                        "Загрузка…"
                    } else {
                        "Здесь пока пусто"
                    }
                }
            };
            if !msg.is_empty() {
                ui.add_space(20.0);
                ui.label(RichText::new(msg).size(14.0).color(WEAK));
            }
            return;
        }

        let cur_t = self.cur_track().cloned();
        let playing = self.engine.is_playing();
        let logged = self.user.is_some();
        let mut action: Option<(usize, RowAction)> = None;
        let mut last = 0usize;

        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show_rows(ui, 42.0, n, |ui, range| {
                    last = range.end;
                    let tracks = if use_queue { &self.queue } else { &self.list };
                    for i in range {
                        let t = &tracks[i];
                        let is_cur = cur_t.as_ref().map_or(false, |c| c.id == t.id && c.local == t.local);
                        let liked = self.liked.contains(&t.id);
                        let a = track_row(ui, t, i, is_cur, playing, liked, logged && t.local.is_none());
                        if a != RowAction::None {
                            action = Some((i, a));
                        }
                    }
                });
        });

        if let Some((i, a)) = action {
            match a {
                RowAction::Play => {
                    if use_queue {
                        self.play_index(i);
                    } else {
                        self.play_from_list(i);
                    }
                }
                RowAction::ToggleLike => {
                    let t = if use_queue { self.queue.get(i).cloned() } else { self.list.get(i).cloned() };
                    if let Some(t) = t {
                        self.toggle_like(t);
                    }
                }
                RowAction::None => {}
            }
        }
        // Бесконечная прокрутка: дошли почти до конца загруженного — просим следующую страницу.
        if !use_queue && last + 8 >= n {
            self.fetch_more();
        }
    }
}
