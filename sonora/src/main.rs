#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod audio;
mod auth;
mod presence;
mod soundcloud;
mod ui;
mod wave;

use anyhow::anyhow;
use audio::Engine;
use eframe::egui;
use serde::Deserialize;
use soundcloud::{Page, PlaylistInfo, SoundCloud, Track};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc, Arc,
    },
    time::Duration,
};
use wave::{Feedback, Taste};

#[derive(Deserialize, Default)]
struct Config {
    #[serde(default)]
    soundcloud: ScCfg,
    #[serde(default)]
    discord: DcCfg,
}
#[derive(Deserialize, Default)]
struct ScCfg {
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    client_secret: String,
    #[serde(default)]
    redirect_port: u16,
}
#[derive(Deserialize, Default)]
struct DcCfg {
    #[serde(default)]
    app_id: String,
}

fn load_config() -> Config {
    let dir = dirs::config_dir().unwrap_or_default().join("sonora");
    let p = dir.join("config.toml");
    if !p.exists() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(&p, include_str!("../config.example.toml"));
    }
    std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| toml::from_str(&s).ok())
        .unwrap_or_default()
}

/// Что сейчас показано в центральной области.
#[derive(Clone, PartialEq)]
enum View {
    Search,
    Wave,
    Likes,
    Feed,
    Playlist(String),
    Local,
}

/// Откуда брать (и докачивать по страницам) список треков.
#[derive(Clone, PartialEq)]
enum Source {
    None,
    Search(String),
    Likes,
    Feed,
    Playlist(String),
}

/// Страница относится к показываемому списку или к очереди воспроизведения.
#[derive(Clone, Copy, PartialEq)]
enum Target {
    List,
    Queue,
}

enum Msg {
    Page { target: Target, epoch: u64, source: Source, append: bool, page: Page },
    PageErr { target: Target, epoch: u64, err: String },
    Wave(Vec<Track>),
    Ready { id: u64, path: PathBuf },
    Failed { id: u64, err: String },
    LoginUrl(String),
    LoginFailed(String),
    LoggedIn(String),
    Imported(String, Vec<Track>),
    Playlists(Vec<PlaylistInfo>),
    LikeDone { id: u64, like: bool, err: Option<String> },
    Cover { id: u64, size: [usize; 2], rgba: Vec<u8> },
    Status(String),
    Error(String),
}

const MOODS: [(&str, &str); 5] = [
    ("Любое", ""),
    ("Фокус", "lofi focus"),
    ("Энергия", "energetic electronic"),
    ("Спокойно", "chill ambient"),
    ("Ночь", "night synthwave"),
];

struct App {
    ctx: egui::Context,
    engine: Engine,
    sc: Option<SoundCloud>,
    taste: Taste,

    view: View,
    // показываемый список (поиск, лайки, лента, плейлист)
    list: Vec<Track>,
    list_source: Source,
    list_next: Option<String>,
    list_loading: bool,
    epoch: u64,
    // очередь воспроизведения (для волны и файлов она же показывается в центре)
    queue: Vec<Track>,
    cur: Option<usize>,
    queue_source: Source,
    queue_next: Option<String>,
    queue_loading: bool,
    qgen: u64,
    waiting_more: bool,

    query: String,
    wave: bool,
    waiting: bool,
    wave_busy: bool,
    mood: usize,
    volume: f32,
    seek_drag: Option<f32>,
    vol_drag: Option<f32>,
    status: String,

    user: Option<String>,
    login_busy: bool,
    login_url: Option<String>,
    cancel: Arc<AtomicBool>,
    port: u16,
    playlists: Vec<PlaylistInfo>,
    playlists_loading: bool,
    liked: HashSet<u64>,
    cover: Option<(u64, egui::TextureHandle)>,
    cover_for: Option<u64>,

    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    pres: mpsc::Sender<presence::Msg>,
}

impl App {
    fn new(ctx: egui::Context) -> Self {
        ui::apply_theme(&ctx);
        let cfg = load_config();
        let port = if cfg.soundcloud.redirect_port == 0 { 53682 } else { cfg.soundcloud.redirect_port };
        let sc = (!cfg.soundcloud.client_id.trim().is_empty()
            && !cfg.soundcloud.client_secret.trim().is_empty())
        .then(|| {
            SoundCloud::new(
                cfg.soundcloud.client_id.trim().to_string(),
                cfg.soundcloud.client_secret.trim().to_string(),
            )
        });
        let (tx, rx) = mpsc::channel();
        let (ptx, prx) = mpsc::channel();
        let app_id = cfg.discord.app_id;
        std::thread::spawn(move || presence::run(app_id, prx));
        let status = if sc.is_none() {
            "Добавьте ключи SoundCloud в config.toml или перетащите аудиофайлы в окно".to_string()
        } else {
            String::new()
        };
        let app = Self {
            ctx,
            engine: Engine::new(),
            sc,
            taste: Taste::load(),
            view: View::Search,
            list: Vec::new(),
            list_source: Source::None,
            list_next: None,
            list_loading: false,
            epoch: 0,
            queue: Vec::new(),
            cur: None,
            queue_source: Source::None,
            queue_next: None,
            queue_loading: false,
            qgen: 0,
            waiting_more: false,
            query: String::new(),
            wave: false,
            waiting: false,
            wave_busy: false,
            mood: 0,
            volume: 1.0,
            seek_drag: None,
            vol_drag: None,
            status,
            user: None,
            login_busy: false,
            login_url: None,
            cancel: Arc::new(AtomicBool::new(false)),
            port,
            playlists: Vec::new(),
            playlists_loading: false,
            liked: HashSet::new(),
            cover: None,
            cover_for: None,
            tx,
            rx,
            pres: ptx,
        };
        app.check_session();
        app
    }

    fn cur_track(&self) -> Option<&Track> {
        self.cur.and_then(|c| self.queue.get(c))
    }

    fn announce(&self) {
        let Some(t) = self.cur_track() else { return };
        let msg = if self.engine.is_playing() {
            presence::Msg::Playing {
                title: t.title.clone(),
                artist: t.artist.clone(),
                art: (!t.artwork.is_empty()).then(|| t.artwork.clone()),
                pos_s: self.engine.position_ms() / 1000,
                dur_s: t.duration_ms / 1000,
            }
        } else {
            presence::Msg::Paused { title: t.title.clone(), artist: t.artist.clone() }
        };
        let _ = self.pres.send(msg);
    }

    // ------------------------------------------------------------ списки и страницы

    /// Запрашивает страницу (первую, если next = None) в фоне.
    fn fetch(&mut self, target: Target, source: Source, next: Option<String>) {
        let Some(sc) = self.sc.clone() else {
            self.status = "Нет ключей SoundCloud в config.toml".into();
            return;
        };
        let epoch = match target {
            Target::List => {
                self.list_loading = true;
                self.epoch
            }
            Target::Queue => {
                self.queue_loading = true;
                self.qgen
            }
        };
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let n = next.as_deref();
            let r = match &source {
                Source::Search(q) => sc.search_page(q, n, 30),
                Source::Likes => sc.likes_page(n, 50),
                Source::Feed => sc.feed_page(n, 50),
                Source::Playlist(k) => sc.playlist_page(k, n, 50),
                Source::None => Err(anyhow!("нет источника")),
            };
            let append = next.is_some();
            let m = match r {
                Ok(page) => Msg::Page { target, epoch, source, append, page },
                Err(e) => Msg::PageErr { target, epoch, err: e.to_string() },
            };
            let _ = tx.send(m);
            ctx.request_repaint();
        });
    }

    fn open_view(&mut self, v: View) {
        self.status.clear();
        self.view = v.clone();
        match v {
            View::Likes => self.open_source(Source::Likes),
            View::Feed => self.open_source(Source::Feed),
            View::Playlist(k) => self.open_source(Source::Playlist(k)),
            _ => {}
        }
    }

    fn open_source(&mut self, s: Source) {
        self.epoch += 1;
        self.list.clear();
        self.list_next = None;
        self.list_loading = false;
        self.list_source = s.clone();
        self.fetch(Target::List, s, None);
    }

    fn do_search(&mut self) {
        let q = self.query.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.view = View::Search;
        self.status.clear();
        self.open_source(Source::Search(q));
    }

    fn fetch_more(&mut self) {
        if self.list_loading {
            return;
        }
        if let Some(n) = self.list_next.clone() {
            let s = self.list_source.clone();
            self.fetch(Target::List, s, Some(n));
        }
    }

    fn prefetch_queue(&mut self) {
        if self.wave || self.queue_loading {
            return;
        }
        let left = self.cur.map_or(0, |c| self.queue.len().saturating_sub(c));
        if left <= 5 {
            if let Some(n) = self.queue_next.clone() {
                let s = self.queue_source.clone();
                self.fetch(Target::Queue, s, Some(n));
            }
        }
    }

    // ------------------------------------------------------------ воспроизведение

    fn play_from_list(&mut self, i: usize) {
        self.wave = false;
        self.waiting = false;
        self.waiting_more = false;
        self.queue = self.list.clone();
        self.qgen += 1;
        self.queue_source = self.list_source.clone();
        self.queue_next = self.list_next.clone();
        self.queue_loading = false;
        self.play_index(i);
    }

    fn play_index(&mut self, i: usize) {
        let Some(t) = self.queue.get(i).cloned() else { return };
        self.cur = Some(i);
        if let Some(p) = &t.local {
            self.engine.play(p.clone());
            self.announce();
            return;
        }
        let Some(sc) = self.sc.clone() else { return };
        self.engine.stop();
        self.status = format!("Загрузка: {}", t.title);
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let m = match sc.fetch_to_disk(&t) {
                Ok(path) => Msg::Ready { id: t.id, path },
                Err(e) => Msg::Failed { id: t.id, err: format!("{}: {e}", t.title) },
            };
            let _ = tx.send(m);
            ctx.request_repaint();
        });
    }

    fn advance(&mut self, fb: Option<Feedback>) {
        if let (Some(fb), Some(t)) = (fb, self.cur_track().cloned()) {
            if t.local.is_none() {
                self.taste.feedback(&t, fb);
                self.taste.save();
            }
        }
        let next = self.cur.map_or(0, |c| c + 1);
        if next < self.queue.len() {
            self.play_index(next);
            self.prefetch_queue();
        } else if !self.wave && (self.queue_next.is_some() || self.queue_loading) {
            // Очередь закончилась, но у списка есть следующие страницы: ждём их и продолжаем.
            self.waiting_more = true;
            self.engine.stop();
            if !self.queue_loading {
                if let Some(n) = self.queue_next.clone() {
                    let s = self.queue_source.clone();
                    self.fetch(Target::Queue, s, Some(n));
                }
            }
        } else {
            self.engine.stop();
            let _ = self.pres.send(presence::Msg::Clear);
            if self.wave {
                self.waiting = true;
            }
        }
        let left = self.cur.map_or(0, |c| self.queue.len().saturating_sub(c));
        if self.wave && (left <= 4 || self.waiting) {
            self.refill();
        }
    }

    fn skip(&mut self) {
        let fb = if self.engine.position_ms() < 30_000 { Feedback::Skip } else { Feedback::Finished };
        self.advance(Some(fb));
    }

    fn prev(&mut self) {
        if self.engine.position_ms() > 3_000 {
            self.engine.seek(0.0);
            self.announce();
        } else if let Some(c) = self.cur {
            if c > 0 {
                self.play_index(c - 1);
            }
        }
    }

    /// «Не то»: учитываем в профиле и переходим к следующему.
    fn react(&mut self, fb: Feedback) {
        let Some(t) = self.cur_track().cloned() else { return };
        if t.local.is_some() {
            return;
        }
        self.taste.feedback(&t, fb);
        self.taste.save();
        if fb == Feedback::Dislike {
            self.advance(None);
        }
    }

    /// Лайк/анлайк: сразу меняем в интерфейсе, затем синхронизируем с аккаунтом (при ошибке откатываем).
    fn toggle_like(&mut self, t: Track) {
        if t.local.is_some() {
            return;
        }
        if self.user.is_none() {
            self.status = "Войдите в SoundCloud, чтобы ставить лайки".into();
            return;
        }
        let Some(sc) = self.sc.clone() else { return };
        let like = !self.liked.contains(&t.id);
        if like {
            self.liked.insert(t.id);
            self.taste.feedback(&t, Feedback::Like);
            self.taste.save();
        } else {
            self.liked.remove(&t.id);
        }
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let err = sc.set_like(&t, like).err().map(|e| e.to_string());
            let _ = tx.send(Msg::LikeDone { id: t.id, like, err });
            ctx.request_repaint();
        });
    }

    // ------------------------------------------------------------ волна

    fn start_wave(&mut self) {
        if self.sc.is_none() {
            self.status = "Для волны нужны ключи SoundCloud в config.toml".into();
            return;
        }
        self.view = View::Wave;
        self.wave = true;
        self.waiting = true;
        self.waiting_more = false;
        self.queue.clear();
        self.cur = None;
        self.qgen += 1;
        self.queue_next = None;
        self.queue_source = Source::None;
        self.queue_loading = false;
        self.engine.stop();
        self.status = "Собираю волну…".into();
        self.refill();
    }

    fn stop_wave(&mut self) {
        self.wave = false;
        self.waiting = false;
        self.status.clear();
    }

    fn mood_changed(&mut self) {
        if self.wave {
            let keep = self.cur.map_or(0, |c| c + 1);
            self.queue.truncate(keep);
            self.refill();
        }
    }

    fn refill(&mut self) {
        if !self.wave || self.wave_busy {
            return;
        }
        let Some(sc) = self.sc.clone() else { return };
        self.wave_busy = true;
        let taste = self.taste.clone();
        let mood = MOODS[self.mood].1.to_string();
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let m = if mood.is_empty() { None } else { Some(mood.as_str()) };
            let msg = match wave::next_batch(&sc, &taste, m) {
                Ok(v) => Msg::Wave(v),
                Err(e) => Msg::Error(e.to_string()),
            };
            let _ = tx.send(msg);
            ctx.request_repaint();
        });
    }

    // ------------------------------------------------------------ аккаунт

    fn login(&mut self) {
        let Some(sc) = self.sc.clone() else {
            self.status = "Сначала впишите ключи SoundCloud в config.toml".into();
            return;
        };
        self.login_busy = true;
        self.login_url = None;
        self.cancel.store(false, Relaxed);
        self.status = "Готовлю вход…".into();
        let (tx, ctx, port, cancel) = (self.tx.clone(), self.ctx.clone(), self.port, self.cancel.clone());
        std::thread::spawn(move || {
            let send = |m: Msg| {
                let _ = tx.send(m);
                ctx.request_repaint();
            };
            let flow = match sc.login_begin(port) {
                Ok(f) => f,
                Err(e) => {
                    send(Msg::LoginFailed(e.to_string()));
                    return;
                }
            };
            // Ссылку показываем в интерфейсе сразу: если браузер не откроется сам, вход можно завершить вручную.
            send(Msg::LoginUrl(flow.url.clone()));
            if auth::open_browser(&flow.url) {
                send(Msg::Status("Подтвердите вход в браузере (ждём до 3 минут)".into()));
            } else {
                send(Msg::Status("Браузер не открылся сам: откройте ссылку слева вручную".into()));
            }
            match sc.login_finish(flow, &cancel) {
                Ok(name) => send(Msg::LoggedIn(name)),
                Err(e) => send(Msg::LoginFailed(e.to_string())),
            }
        });
    }

    /// При запуске: если на диске есть сессия, проверяем, что она жива, и узнаём имя.
    fn check_session(&self) {
        let Some(sc) = self.sc.clone() else { return };
        if !sc.is_logged_in() {
            return;
        }
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let m = match sc.me() {
                Ok(name) => Msg::LoggedIn(name),
                Err(e) => Msg::Error(e.to_string()),
            };
            let _ = tx.send(m);
            ctx.request_repaint();
        });
    }

    fn logout(&mut self) {
        if let Some(sc) = self.sc.clone() {
            std::thread::spawn(move || sc.logout());
        }
        self.user = None;
        self.playlists.clear();
        self.liked.clear();
        self.wave = false;
        self.waiting = false;
        if matches!(self.view, View::Likes | View::Feed | View::Playlist(_)) {
            self.view = View::Search;
        }
        self.list.clear();
        self.status = "Вы вышли из SoundCloud".into();
    }

    fn fetch_playlists(&mut self) {
        let Some(sc) = self.sc.clone() else { return };
        self.playlists_loading = true;
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let m = match sc.playlists() {
                Ok(v) => Msg::Playlists(v),
                Err(e) => Msg::Error(e.to_string()),
            };
            let _ = tx.send(m);
            ctx.request_repaint();
        });
    }

    // ------------------------------------------------------------ сообщения из потоков

    fn handle(&mut self, m: Msg) {
        match m {
            Msg::Page { target, epoch, source, append, page } => {
                for t in &page.tracks {
                    if t.liked || source == Source::Likes {
                        self.liked.insert(t.id);
                    }
                }
                match target {
                    Target::List => {
                        if epoch != self.epoch {
                            return;
                        }
                        self.list_loading = false;
                        self.list_next = page.next;
                        if append {
                            self.list.extend(page.tracks);
                        } else {
                            self.list = page.tracks;
                        }
                    }
                    Target::Queue => {
                        if epoch != self.qgen {
                            return;
                        }
                        self.queue_loading = false;
                        self.queue_next = page.next;
                        let start = self.queue.len();
                        self.queue.extend(page.tracks);
                        if self.waiting_more {
                            self.waiting_more = false;
                            if start < self.queue.len() {
                                self.play_index(start);
                            }
                        }
                    }
                }
            }
            Msg::PageErr { target, epoch, err } => {
                match target {
                    Target::List if epoch == self.epoch => self.list_loading = false,
                    Target::Queue if epoch == self.qgen => {
                        self.queue_loading = false;
                        self.waiting_more = false;
                    }
                    _ => {}
                }
                self.status = err;
            }
            Msg::Wave(v) => {
                self.wave_busy = false;
                if !self.wave {
                    return;
                }
                for t in &v {
                    self.taste.mark_seen(t.id);
                }
                if let Some(c) = self.cur {
                    if c > 50 {
                        self.queue.drain(..c - 10);
                        self.cur = Some(10);
                    }
                }
                let start = self.queue.len();
                self.queue.extend(v);
                self.status.clear();
                if self.waiting && start < self.queue.len() {
                    self.waiting = false;
                    self.play_index(start);
                }
            }
            Msg::Ready { id, path } => {
                if self.cur_track().map(|t| t.id) == Some(id) {
                    self.status.clear();
                    self.engine.play(path);
                    self.announce();
                }
            }
            Msg::Failed { id, err } => {
                self.status = err;
                if self.cur_track().map(|t| t.id) == Some(id) {
                    self.advance(None);
                }
            }
            Msg::LoginUrl(u) => self.login_url = Some(u),
            Msg::LoginFailed(e) => {
                self.login_busy = false;
                self.login_url = None;
                self.status = e;
            }
            Msg::LoggedIn(name) => {
                self.login_busy = false;
                self.login_url = None;
                self.status = format!("Вы вошли как {name}");
                self.fetch_playlists();
                if self.taste.imported_for() != name {
                    if let Some(sc) = self.sc.clone() {
                        let (tx, ctx, n) = (self.tx.clone(), self.ctx.clone(), name.clone());
                        std::thread::spawn(move || {
                            let m = match sc.likes(200) {
                                Ok(v) => Msg::Imported(n, v),
                                Err(e) => Msg::Error(e.to_string()),
                            };
                            let _ = tx.send(m);
                            ctx.request_repaint();
                        });
                    }
                }
                self.user = Some(name);
            }
            Msg::Imported(name, tracks) => {
                for t in &tracks {
                    self.liked.insert(t.id);
                }
                self.taste.import_likes(&name, &tracks);
                self.taste.save();
                self.status = format!("Профиль «Моей волны» собран из ваших лайков: {}", tracks.len());
            }
            Msg::Playlists(v) => {
                self.playlists = v;
                self.playlists_loading = false;
            }
            Msg::LikeDone { id, like, err } => {
                if let Some(e) = err {
                    if like {
                        self.liked.remove(&id);
                    } else {
                        self.liked.insert(id);
                    }
                    self.status = format!("Не удалось синхронизировать лайк: {e}");
                }
            }
            Msg::Cover { id, size, rgba } => {
                if self.cur_track().map(|t| t.id) == Some(id) {
                    let img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                    let tex = self.ctx.load_texture("cover", img, egui::TextureOptions::LINEAR);
                    self.cover = Some((id, tex));
                }
            }
            Msg::Status(s) => self.status = s,
            Msg::Error(e) => {
                self.wave_busy = false;
                self.playlists_loading = false;
                self.status = e;
            }
        }
    }

    /// Всё, что нужно сделать в начале кадра: сообщения потоков, конец трека, файлы, обложка.
    fn pump(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            self.handle(m);
        }

        if self.engine.sh.ended.swap(false, Relaxed) {
            match self.engine.take_error() {
                Some(e) => {
                    self.status = e;
                    self.advance(None);
                }
                None => self.advance(Some(Feedback::Finished)),
            }
        }

        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).filter(|p| p.is_file()).collect()
        });
        if !dropped.is_empty() {
            self.wave = false;
            self.waiting = false;
            self.waiting_more = false;
            self.qgen += 1;
            self.queue_next = None;
            self.queue_source = Source::None;
            self.queue_loading = false;
            self.queue = dropped.into_iter().map(local_track).collect();
            self.cur = None;
            self.view = View::Local;
            self.play_index(0);
        }

        if ctx.input(|i| i.key_pressed(egui::Key::Space)) && !ctx.wants_keyboard_input() {
            self.engine.toggle_pause();
            self.announce();
        }

        // Длительность локального файла становится известна только после открытия.
        if let Some(c) = self.cur {
            let d = self.engine.sh.dur_ms.load(Relaxed);
            let need = self.queue.get(c).map_or(false, |t| t.duration_ms == 0);
            if d > 0 && need {
                self.queue[c].duration_ms = d;
                self.announce();
            }
        }

        // Обложка текущего трека (одна текстура ~112 px, предыдущая освобождается).
        if let Some(t) = self.cur_track().cloned() {
            if !t.artwork.is_empty() && t.local.is_none() && self.cover_for != Some(t.id) {
                self.cover_for = Some(t.id);
                if let Some(sc) = self.sc.clone() {
                    let (tx, ctx2, id, url) = (self.tx.clone(), self.ctx.clone(), t.id, t.artwork.clone());
                    std::thread::spawn(move || {
                        if let Ok((size, rgba)) = sc.fetch_cover(&url) {
                            let _ = tx.send(Msg::Cover { id, size, rgba });
                            ctx2.request_repaint();
                        }
                    });
                }
            }
        }
    }
}

fn local_track(p: PathBuf) -> Track {
    let title = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    Track { title, artist: "Локальный файл".into(), local: Some(p), ..Default::default() }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.pump(ctx);
        self.draw_side(ctx);
        self.draw_bottom(ctx);
        self.draw_center(ctx);
        // Редкие перерисовки = минимум CPU; воркеры сами будят UI через request_repaint().
        let every = if self.engine.is_playing() { 400 } else { 1500 };
        ctx.request_repaint_after(Duration::from_millis(every));
    }
}

fn main() -> eframe::Result<()> {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Sonora")
            .with_inner_size([1000.0, 640.0])
            .with_min_inner_size([780.0, 440.0]),
        ..Default::default()
    };
    eframe::run_native("Sonora", opts, Box::new(|cc| Ok(Box::new(App::new(cc.egui_ctx.clone())))))
}
