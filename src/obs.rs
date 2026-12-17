//! Browser sources for OBS. Track metadata and controls stay on loopback.

use crate::player::{Cmd, Player, Status};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response, Server};

const ADDRESS: &str = "127.0.0.1:17329";
pub const QUEUE_URL: &str = "http://127.0.0.1:17329/queue";
pub const PLAYER_URL: &str = "http://127.0.0.1:17329/player";
const MAX_BODY: usize = 1024;
const PAGE: &str = include_str!("../ui/obs/index.html");
const STYLE: &str = include_str!("../ui/obs/panel.css");
const SCRIPT: &str = include_str!("../ui/obs/panel.js");

pub enum Control {
    PlayPause,
    Wave,
    Command(Cmd),
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    PlayPause,
    Wave,
    Previous,
    Next,
    Jump { index: usize, id: String },
    Remove { index: usize, id: String },
}

pub struct LocalServer(Arc<AtomicBool>);

impl LocalServer {
    pub fn start(player: Player, dispatch: impl Fn(Control) -> bool + Send + 'static) -> Result<Self, String> {
        Self::listen(ADDRESS, player, dispatch).map(|(server, _)| server)
    }

    fn listen(
        address: &str,
        player: Player,
        dispatch: impl Fn(Control) -> bool + Send + 'static,
    ) -> Result<(Self, u16), String> {
        let server = Server::http(address).map_err(|error| error.to_string())?;
        let port = server.server_addr().to_ip().ok_or("Expected a TCP listener")?.port();
        let host = format!("127.0.0.1:{port}");
        let origin = format!("http://{host}");
        let running = Arc::new(AtomicBool::new(true));
        let enabled = running.clone();
        std::thread::Builder::new()
            .name("wave-obs".into())
            .spawn(move || {
                while enabled.load(Ordering::Acquire) {
                    match server.recv_timeout(Duration::from_millis(100)) {
                        Ok(Some(request)) => serve(request, &host, &origin, &player, &dispatch),
                        Ok(None) => {}
                        Err(error) => {
                            crate::config::log(format!("OBS: {error}"));
                            break;
                        }
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        Ok((Self(running), port))
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn header<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    request.headers().iter().find(|field| field.field.equiv(name)).map(|field| field.value.as_str())
}

fn serve(mut request: Request, host: &str, origin: &str, player: &Player, dispatch: &impl Fn(Control) -> bool) {
    let response = |status, mime: &str, body: String| {
        Response::from_string(body)
            .with_status_code(status)
            .with_header(Header::from_bytes("Content-Type", mime).unwrap())
            .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap())
            .with_header(Header::from_bytes("X-Content-Type-Options", "nosniff").unwrap())
            .with_header(Header::from_bytes("Cross-Origin-Resource-Policy", "same-origin").unwrap())
            .with_header(
                Header::from_bytes(
                    "Content-Security-Policy",
                    "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src https://*.yandex.net; frame-ancestors 'none'",
                )
                .unwrap(),
            )
    };
    let (status, mime, body) =
        if header(&request, "Host") != Some(host) || header(&request, "Origin").is_some_and(|value| value != origin) {
            (403, "text/plain", String::new())
        } else {
            match (request.method(), request.url()) {
                (Method::Get, "/queue" | "/player") => (200, "text/html; charset=utf-8", PAGE.into()),
                (Method::Get, "/panel.css") => (200, "text/css", STYLE.into()),
                (Method::Get, "/panel.js") => (200, "text/javascript", SCRIPT.into()),
                (Method::Get, "/state") => (200, "application/json", snapshot(player).to_string()),
                (Method::Post, "/action") => {
                    let (status, body) = action(&mut request, origin, player, dispatch);
                    (status, "application/json", body.to_string())
                }
                _ => (404, "text/plain", String::new()),
            }
        };
    let _ = request.respond(response(status, mime, body));
}

fn snapshot(player: &Player) -> Value {
    let state = player.state();
    let track = |track: &crate::api::Track| json!({"id": track.id, "title": track.title, "artists": track.artists});
    json!({
        "ready": state.status == Status::Ready,
        "playing": state.playing,
        "loading": state.loading,
        "wave": state.source.station().is_some() && state.track.is_some(),
        "track": state.track.as_ref().map(|current| {
            let mut data = track(current);
            data["cover"] = json!(current.cover_url(100));
            data
        }),
        "queue": state.upcoming.iter().map(track).collect::<Vec<_>>(),
    })
}

fn action(request: &mut Request, origin: &str, player: &Player, dispatch: &impl Fn(Control) -> bool) -> (u16, Value) {
    let error = |status, message| (status, json!({"error": message}));
    if header(request, "Origin") != Some(origin) || header(request, "X-Wave-OBS") != Some("1") {
        return error(403, "Команда доступна со страницы Wave Lite.");
    }
    if header(request, "Content-Type") != Some("application/json") {
        return error(415, "Ожидается JSON.");
    }
    if !matches!(request.body_length(), Some(length) if length <= MAX_BODY) {
        return error(413, "Слишком большой запрос.");
    }
    let Ok(action) = serde_json::from_reader::<_, Action>(request.as_reader().take(MAX_BODY as u64)) else {
        return error(400, "Неизвестная команда.");
    };
    let state = player.state();
    if state.status != Status::Ready {
        return error(409, "Войдите в аккаунт в Wave Lite.");
    }
    if let Action::Jump { index, id } | Action::Remove { index, id } = &action {
        if !state.upcoming.get(*index).is_some_and(|track| track.id == *id) {
            return error(409, "Очередь уже изменилась. Выберите трек ещё раз.");
        }
    }
    let control = match action {
        Action::PlayPause => Control::PlayPause,
        Action::Wave => Control::Wave,
        Action::Previous => Control::Command(Cmd::Prev),
        Action::Next => Control::Command(Cmd::Next),
        Action::Jump { index, id } => Control::Command(Cmd::Jump { index, id: Some(id) }),
        Action::Remove { index, id } => Control::Command(Cmd::RemoveQueued { index, id }),
    };
    if dispatch(control) {
        (202, json!({}))
    } else {
        error(503, "Wave Lite недоступен.")
    }
}

#[test]
fn panels_route_controls_and_reject_foreign_origins_and_stale_rows() {
    use crate::player::Shared;
    use std::sync::mpsc;

    let track = crate::api::parse_track(&json!({
        "id": "42", "title": "Test track", "coverUri": "avatars.yandex.net/example/%%"
    }))
    .unwrap();
    let mut state = Shared::default();
    state.status = Status::Ready;
    state.track = Some(track.clone());
    state.upcoming.push(track);
    let player = Player::with_test_state(state);
    let (tx, rx) = mpsc::channel();
    let (_server, port) = LocalServer::listen("127.0.0.1:0", player, move |control| tx.send(control).is_ok()).unwrap();
    let origin = format!("http://127.0.0.1:{port}");
    let client = reqwest::blocking::Client::builder().no_proxy().timeout(Duration::from_secs(3)).build().unwrap();
    for path in ["/queue", "/player", "/panel.js", "/panel.css"] {
        assert_eq!(client.get(format!("{origin}{path}")).send().unwrap().status(), 200);
    }
    let state: Value = client.get(format!("{origin}/state")).send().unwrap().json().unwrap();
    assert_eq!(state["queue"][0]["id"], "42");
    assert_eq!(state["track"]["cover"], "https://avatars.yandex.net/example/100x100");
    let post = |from: &str, value: Value| {
        client
            .post(format!("{origin}/action"))
            .header("Origin", from)
            .header("X-Wave-OBS", "1")
            .json(&value)
            .send()
            .unwrap()
            .status()
    };
    assert_eq!(post("http://example.test", json!({"action": "wave"})), 403);
    assert_eq!(post(&origin, json!({"action": "remove", "index": 0, "id": "old"})), 409);
    assert!(rx.try_recv().is_err());
    assert_eq!(post(&origin, json!({"action": "remove", "index": 0, "id": "42"})), 202);
    assert!(matches!(rx.try_recv().unwrap(), Control::Command(Cmd::RemoveQueued { index: 0, id }) if id == "42"));
    assert_eq!(post(&origin, json!({"action": "jump", "index": 0, "id": "42"})), 202);
    assert!(matches!(rx.try_recv().unwrap(), Control::Command(Cmd::Jump { index: 0, id: Some(id) }) if id == "42"));
    assert_eq!(post(&origin, json!({"action": "play_pause"})), 202);
    assert!(matches!(rx.try_recv().unwrap(), Control::PlayPause));
    assert_eq!(post(&origin, json!({"action": "wave"})), 202);
    assert!(matches!(rx.try_recv().unwrap(), Control::Wave));
}
