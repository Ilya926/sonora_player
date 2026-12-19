//! Клиент официального API SoundCloud (https://developers.soundcloud.com).
//! Два режима: приложение без входа (client_credentials) и вход пользователя (Authorization Code + PKCE).
//! После входа все запросы идут с токеном пользователя; refresh-токен одноразовый, поэтому
//! обновление делается под замком и новый токен сразу пишется на диск.
//! Списки постраничные: `linked_partitioning=true` и `next_href` из ответа.

use crate::auth::{self, Session};
use anyhow::{anyhow, Result};
use base64::Engine as _;
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{self, Read},
    net::TcpListener,
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc, Mutex},
    time::{Duration, Instant},
};

const API: &str = "https://api.soundcloud.com";
const TOKEN_URL: &str = "https://secure.soundcloud.com/oauth/token";
const AUTH_URL: &str = "https://secure.soundcloud.com/authorize";

#[derive(Clone, Debug, Default)]
pub struct Track {
    pub id: u64,
    pub urn: String,
    pub title: String,
    pub artist: String,
    pub duration_ms: u64,
    pub tags: Vec<String>,
    pub artwork: String,
    pub liked: bool,
    pub local: Option<PathBuf>,
}

impl Track {
    /// Идентификатор для путей API: urn вида `soundcloud:tracks:123`, если он есть.
    pub fn key(&self) -> String {
        if self.urn.is_empty() {
            self.id.to_string()
        } else {
            self.urn.clone()
        }
    }
}

/// Одна страница списка треков + ссылка на следующую (если есть).
pub struct Page {
    pub tracks: Vec<Track>,
    pub next: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PlaylistInfo {
    pub key: String,
    pub title: String,
    pub count: u64,
    pub mine: bool,
}

/// Состояние входа между «открыли браузер» и «получили код».
pub struct LoginFlow {
    listener: TcpListener,
    pub url: String,
    verifier: String,
    state: String,
    redirect: String,
}

#[derive(Clone)]
pub struct SoundCloud {
    id: String,
    secret: String,
    agent: ureq::Agent,
    app_token: Arc<Mutex<Option<(String, Instant)>>>,
    session: Arc<Mutex<Option<Session>>>,
}

impl SoundCloud {
    pub fn new(id: String, secret: String) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(30))
            .build();
        Self {
            id,
            secret,
            agent,
            app_token: Arc::new(Mutex::new(None)),
            session: Arc::new(Mutex::new(Session::load())),
        }
    }

    pub fn is_logged_in(&self) -> bool {
        self.session.lock().unwrap().is_some()
    }

    // ---------- токены ----------

    /// Токен приложения (client_credentials, только публичные данные).
    fn app_token(&self) -> Result<String> {
        let mut guard = self.app_token.lock().unwrap();
        if let Some((t, exp)) = guard.as_ref() {
            if Instant::now() < *exp {
                return Ok(t.clone());
            }
        }
        let basic = base64::engine::general_purpose::STANDARD
            .encode(format!("{}:{}", self.id, self.secret));
        let v: Value = self
            .agent
            .post(TOKEN_URL)
            .set("Authorization", &format!("Basic {basic}"))
            .set("Accept", "application/json; charset=utf-8")
            .send_form(&[("grant_type", "client_credentials")])?
            .into_json()?;
        let t = v["access_token"]
            .as_str()
            .ok_or_else(|| anyhow!("SoundCloud не выдал токен"))?
            .to_string();
        let ttl = v["expires_in"].as_u64().unwrap_or(3600).saturating_sub(120);
        *guard = Some((t.clone(), Instant::now() + Duration::from_secs(ttl)));
        Ok(t)
    }

    /// Обмен кода или refresh-токена на сессию пользователя.
    fn exchange(&self, extra: &[(&str, &str)]) -> Result<Session> {
        let mut form: Vec<(&str, &str)> =
            vec![("client_id", self.id.as_str()), ("client_secret", self.secret.as_str())];
        form.extend_from_slice(extra);
        let v: Value = self
            .agent
            .post(TOKEN_URL)
            .set("Accept", "application/json; charset=utf-8")
            .send_form(&form)?
            .into_json()?;
        let access = v["access_token"]
            .as_str()
            .ok_or_else(|| anyhow!("SoundCloud не выдал access_token"))?
            .to_string();
        let refresh = v["refresh_token"]
            .as_str()
            .ok_or_else(|| anyhow!("SoundCloud не выдал refresh_token"))?
            .to_string();
        let ttl = v["expires_in"].as_u64().unwrap_or(3600);
        Ok(Session { access, refresh, expires_at: auth::unix_now() + ttl })
    }

    /// Токен пользователя, если вошли (при необходимости обновляется), иначе токен приложения.
    fn bearer(&self) -> Result<String> {
        let mut g = self.session.lock().unwrap();
        if let Some(s) = g.as_ref() {
            if s.expires_at > auth::unix_now() + 60 {
                return Ok(s.access.clone());
            }
            let rt = s.refresh.clone();
            match self.exchange(&[("grant_type", "refresh_token"), ("refresh_token", &rt)]) {
                Ok(ns) => {
                    ns.save(); // refresh-токен одноразовый: новый сохраняем сразу
                    let a = ns.access.clone();
                    *g = Some(ns);
                    return Ok(a);
                }
                Err(e) => {
                    let dead = matches!(
                        e.downcast_ref::<ureq::Error>(),
                        Some(ureq::Error::Status(c, _)) if *c == 400 || *c == 401
                    );
                    if dead {
                        *g = None;
                        Session::delete();
                        return Err(anyhow!("вход в SoundCloud истёк, войдите заново"));
                    }
                    return Err(anyhow!("не удалось обновить вход в SoundCloud: {e}"));
                }
            }
        }
        drop(g);
        self.app_token()
    }

    // ---------- вход / выход ----------

    /// Шаг 1: занимает порт и готовит ссылку для браузера. Ссылку сразу показываем в интерфейсе,
    /// чтобы вход можно было завершить вручную, если браузер сам не открылся.
    pub fn login_begin(&self, port: u16) -> Result<LoginFlow> {
        let redirect = format!("http://127.0.0.1:{port}/callback");
        let (verifier, challenge) = auth::pkce();
        let state = auth::random_string(24);
        let url = format!(
            "{AUTH_URL}?client_id={}&redirect_uri={}&response_type=code&code_challenge={}&code_challenge_method=S256&state={}",
            auth::pct_encode(&self.id),
            auth::pct_encode(&redirect),
            challenge,
            state
        );
        // Порт занимаем до открытия браузера, чтобы не потерять редирект.
        let listener = TcpListener::bind(("127.0.0.1", port))
            .map_err(|e| anyhow!("порт {port} занят или недоступен: {e}"))?;
        Ok(LoginFlow { listener, url, verifier, state, redirect })
    }

    /// Шаг 2: ждёт редирект (до 3 минут), меняет код на токены, возвращает имя пользователя.
    pub fn login_finish(&self, f: LoginFlow, cancel: &AtomicBool) -> Result<String> {
        let code = auth::wait_for_code(&f.listener, &f.state, Duration::from_secs(180), cancel)?;
        let session = self.exchange(&[
            ("grant_type", "authorization_code"),
            ("redirect_uri", &f.redirect),
            ("code_verifier", &f.verifier),
            ("code", &code),
        ])?;
        session.save();
        *self.session.lock().unwrap() = Some(session);
        self.me()
    }

    /// Отзывает доступ приложения (POST /disconnect) и стирает локальную сессию.
    pub fn logout(&self) {
        if self.is_logged_in() {
            if let Ok(tok) = self.bearer() {
                let _ = self
                    .agent
                    .post(&format!("{API}/disconnect"))
                    .set("Authorization", &format!("OAuth {tok}"))
                    .send_string("");
            }
        }
        *self.session.lock().unwrap() = None;
        Session::delete();
    }

    /// Имя пользователя (заодно проверяет, что сессия жива).
    pub fn me(&self) -> Result<String> {
        let v = self.get_json("/me", &[])?;
        Ok(v["username"].as_str().unwrap_or("SoundCloud").to_string())
    }

    // ---------- запросы ----------

    fn get_json(&self, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        let tok = self.bearer()?;
        let mut req = self
            .agent
            .get(&format!("{API}{path}"))
            .set("Authorization", &format!("OAuth {tok}"))
            .set("Accept", "application/json; charset=utf-8");
        for (k, v) in query {
            req = req.query(k, v);
        }
        Ok(req.call()?.into_json()?)
    }

    /// Следующая страница по `next_href`. Токен отправляем только на api.soundcloud.com.
    fn get_json_url(&self, url: &str) -> Result<Value> {
        if !url.starts_with("https://api.soundcloud.com/") {
            return Err(anyhow!("неожиданный адрес следующей страницы"));
        }
        let tok = self.bearer()?;
        Ok(self
            .agent
            .get(url)
            .set("Authorization", &format!("OAuth {tok}"))
            .set("Accept", "application/json; charset=utf-8")
            .call()?
            .into_json()?)
    }

    fn page(&self, path: &str, next: Option<&str>, limit: u32, extra: &[(&str, &str)]) -> Result<Page> {
        let v = match next {
            Some(u) => self.get_json_url(u)?,
            None => {
                let l = limit.to_string();
                let mut q: Vec<(&str, &str)> = vec![("limit", l.as_str()), ("linked_partitioning", "true")];
                q.extend_from_slice(extra);
                self.get_json(path, &q)?
            }
        };
        let nxt = v["next_href"].as_str().filter(|s| !s.is_empty()).map(String::from);
        Ok(Page { tracks: parse_tracks(v), next: nxt })
    }

    pub fn search_page(&self, q: &str, next: Option<&str>, limit: u32) -> Result<Page> {
        self.page("/tracks", next, limit, &[("q", q), ("access", "playable")])
    }

    pub fn likes_page(&self, next: Option<&str>, limit: u32) -> Result<Page> {
        self.need_login()?;
        self.page("/me/likes/tracks", next, limit, &[("access", "playable")])
    }

    pub fn feed_page(&self, next: Option<&str>, limit: u32) -> Result<Page> {
        self.need_login()?;
        self.page("/me/followings/tracks", next, limit, &[("access", "playable")])
    }

    /// Треки плейлиста. Если отдельного эндпоинта нет или он отказал, берём вложенный список из самого плейлиста.
    pub fn playlist_page(&self, key: &str, next: Option<&str>, limit: u32) -> Result<Page> {
        match self.page(&format!("/playlists/{key}/tracks"), next, limit, &[("access", "playable")]) {
            Ok(p) => Ok(p),
            Err(e) if next.is_none() => match self.get_json(&format!("/playlists/{key}"), &[]) {
                Ok(v) => Ok(Page { tracks: parse_tracks(v["tracks"].clone()), next: None }),
                Err(_) => Err(e),
            },
            Err(e) => Err(e),
        }
    }

    pub fn search(&self, q: &str, limit: u32) -> Result<Vec<Track>> {
        Ok(self.search_page(q, None, limit)?.tracks)
    }

    pub fn likes(&self, limit: u32) -> Result<Vec<Track>> {
        Ok(self.likes_page(None, limit)?.tracks)
    }

    pub fn feed(&self, limit: u32) -> Result<Vec<Track>> {
        Ok(self.feed_page(None, limit)?.tracks)
    }

    pub fn related(&self, key: &str, limit: u32) -> Result<Vec<Track>> {
        let l = limit.to_string();
        let v = self.get_json(&format!("/tracks/{key}/related"), &[("limit", l.as_str())])?;
        Ok(parse_tracks(v))
    }

    /// Ваши плейлисты и плейлисты, которые вы лайкнули (до 4 страниц по 50 каждого вида).
    pub fn playlists(&self) -> Result<Vec<PlaylistInfo>> {
        self.need_login()?;
        let mut out = Vec::new();
        for (path, mine) in [("/me/playlists", true), ("/me/likes/playlists", false)] {
            let mut next: Option<String> = None;
            for _ in 0..4 {
                let res = match &next {
                    Some(u) => self.get_json_url(u),
                    None => self.get_json(path, &[("limit", "50"), ("linked_partitioning", "true")]),
                };
                let v = match res {
                    Ok(v) => v,
                    Err(e) if mine => return Err(e),
                    Err(_) => break, // лайкнутые плейлисты — «по возможности»
                };
                let items = match &v {
                    Value::Array(a) => a.clone(),
                    other => other["collection"].as_array().cloned().unwrap_or_default(),
                };
                for j in &items {
                    let Some(title) = j["title"].as_str() else { continue };
                    let urn = j["urn"].as_str().unwrap_or("");
                    let key = if !urn.is_empty() {
                        urn.to_string()
                    } else if let Some(id) = j["id"].as_u64() {
                        id.to_string()
                    } else {
                        continue;
                    };
                    out.push(PlaylistInfo {
                        key,
                        title: title.to_string(),
                        count: j["track_count"].as_u64().unwrap_or(0),
                        mine,
                    });
                }
                next = v["next_href"].as_str().filter(|s| !s.is_empty()).map(String::from);
                if next.is_none() {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Ставит или снимает лайк в аккаунте (POST / DELETE /likes/tracks/{urn}).
    pub fn set_like(&self, t: &Track, like: bool) -> Result<()> {
        self.need_login()?;
        let tok = self.bearer()?;
        let url = format!("{API}/likes/tracks/{}", t.key());
        let req = if like { self.agent.post(&url) } else { self.agent.delete(&url) };
        let req = req
            .set("Authorization", &format!("OAuth {tok}"))
            .set("Accept", "application/json; charset=utf-8");
        if like {
            req.send_string("")?;
        } else {
            req.call()?;
        }
        Ok(())
    }

    fn need_login(&self) -> Result<()> {
        if self.is_logged_in() {
            Ok(())
        } else {
            Err(anyhow!("нужен вход в SoundCloud"))
        }
    }

    /// Скачивает обложку и уменьшает до ~112 px: RGBA, готово для текстуры.
    pub fn fetch_cover(&self, url: &str) -> Result<([usize; 2], Vec<u8>)> {
        let resp = self.agent.get(url).call()?;
        let mut bytes = Vec::new();
        resp.into_reader().take(3_000_000).read_to_end(&mut bytes)?;
        let img = image::load_from_memory(&bytes)?.thumbnail(112, 112).to_rgba8();
        let (w, h) = img.dimensions();
        Ok(([w as usize, h as usize], img.into_raw()))
    }

    /// Скачивает прогрессивный mp3-поток на диск (в RAM трек не держим) и возвращает путь.
    pub fn fetch_to_disk(&self, t: &Track) -> Result<PathBuf> {
        let streams = self.get_json(&format!("/tracks/{}/streams", t.key()), &[])?;
        let url = streams["http_mp3_128_url"]
            .as_str()
            .ok_or_else(|| anyhow!("у трека нет прогрессивного потока (только HLS)"))?;

        let dir = std::env::temp_dir().join("sonora");
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{}.mp3", t.id));
        if !path.exists() {
            let tok = self.bearer()?;
            let resp = self
                .agent
                .get(url)
                .set("Authorization", &format!("OAuth {tok}"))
                .call()?;
            let part = path.with_extension("part");
            let mut f = File::create(&part)?;
            io::copy(&mut resp.into_reader(), &mut f)?;
            fs::rename(&part, &path)?;
        }
        prune(&dir, 4);
        Ok(path)
    }
}

fn parse_tracks(v: Value) -> Vec<Track> {
    let arr = match v {
        Value::Array(_) => v,
        other => other["collection"].clone(),
    };
    arr.as_array()
        .map(|a| a.iter().filter_map(parse_track).collect())
        .unwrap_or_default()
}

fn parse_track(j: &Value) -> Option<Track> {
    // Записи ленты/активностей оборачивают трек в `origin`.
    let j = if j["origin"].is_object() { &j["origin"] } else { j };
    if j["streamable"].as_bool() == Some(false) {
        return None;
    }
    if let Some(a) = j["access"].as_str() {
        if a != "playable" {
            return None;
        }
    }
    let id = j["id"].as_u64()?;
    let genre = j["genre"].as_str().unwrap_or("");
    let artwork = j["artwork_url"]
        .as_str()
        .map(|u| u.replace("-large", "-t300x300"))
        .unwrap_or_default();
    Some(Track {
        id,
        urn: j["urn"].as_str().unwrap_or("").to_string(),
        title: j["title"].as_str()?.to_string(),
        artist: j["user"]["username"].as_str().unwrap_or("?").to_string(),
        duration_ms: j["duration"].as_u64().unwrap_or(0),
        tags: parse_tags(j["tag_list"].as_str().unwrap_or(""), genre),
        artwork,
        liked: j["user_favorite"].as_bool().unwrap_or(false),
        local: None,
    })
}

/// `tag_list` у SoundCloud — строка через пробел, многословные теги в кавычках.
fn parse_tags(list: &str, genre: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for ch in list.chars() {
        match ch {
            '"' => quoted = !quoted,
            ' ' if !quoted => {
                if !cur.is_empty() {
                    out.push(cur.to_lowercase());
                    cur.clear();
                }
            }
            _ => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur.to_lowercase());
    }
    if !genre.is_empty() {
        out.push(genre.to_lowercase());
    }
    out.sort();
    out.dedup();
    out.truncate(12);
    out
}

fn prune(dir: &Path, keep: usize) {
    let mut files: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().map_or(false, |x| x == "mp3"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, p) in files.into_iter().skip(keep) {
        let _ = fs::remove_file(p);
    }
}
