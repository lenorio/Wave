//! Локальный MCP для управления уже запущенным Wave Lite.

use crate::api::{Api, Track};
use crate::player::{Cmd, Player, Source, Status};
use serde_json::{json, Value};
use std::io::{self, BufRead, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response, Server};

const ADDRESS: &str = "127.0.0.1:17328";
pub const URL: &str = "http://127.0.0.1:17328/mcp";
const MODERN: &str = "2026-07-28";
const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_BODY: usize = 64 * 1024;

pub struct LocalServer {
    enabled: Arc<AtomicBool>,
}

impl LocalServer {
    pub fn start(player: Player) -> Result<Self, String> {
        Self::listen(ADDRESS, player).map(|(server, _)| server)
    }

    fn listen(address: &str, player: Player) -> Result<(Self, u16), String> {
        let server = Server::http(address).map_err(|error| error.to_string())?;
        let port = server.server_addr().to_ip().ok_or("Expected a TCP listener")?.port();
        let enabled = Arc::new(AtomicBool::new(true));
        let running = enabled.clone();
        std::thread::Builder::new()
            .name("wave-mcp".into())
            .spawn(move || {
                while running.load(Ordering::Acquire) {
                    match server.recv_timeout(Duration::from_millis(100)) {
                        Ok(Some(request)) => serve(request, port, &player, &running),
                        Ok(None) => (),
                        Err(error) => {
                            crate::config::log(format!("MCP: {error}"));
                            break;
                        }
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        Ok((Self { enabled }, port))
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.enabled.store(false, Ordering::Release);
    }
}

fn header<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    request.headers().iter().find(|field| field.field.equiv(name)).map(|field| field.value.as_str())
}

fn serve(mut request: Request, port: u16, player: &Player, enabled: &AtomicBool) {
    let response = |status, body: Option<Value>| {
        let data = body.map_or_else(String::new, |value| value.to_string());
        Response::from_string(data)
            .with_status_code(status)
            .with_header(Header::from_bytes("Content-Type", "application/json").unwrap())
    };
    let host = header(&request, "Host");
    let local = format!("127.0.0.1:{port}");
    let localhost = format!("localhost:{port}");
    let origin_ok = header(&request, "Origin")
        .is_none_or(|origin| origin.strip_prefix("http://").is_some_and(|origin_host| host == Some(origin_host)));
    let status = if !enabled.load(Ordering::Acquire) {
        503
    } else if !matches!(host, Some(host) if host == local || host.eq_ignore_ascii_case(&localhost)) || !origin_ok {
        403
    } else if request.url() != "/mcp" {
        404
    } else if request.method() != &Method::Post {
        let reply = response(405, None).with_header(Header::from_bytes("Allow", "POST").unwrap());
        let _ = request.respond(reply);
        return;
    } else if !header(&request, "Content-Type")
        .is_some_and(|v| v.split(';').next().is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json")))
    {
        415
    } else if request.body_length().is_some_and(|length| length > MAX_BODY) {
        413
    } else {
        0
    };
    if status != 0 {
        let _ = request.respond(response(status, None));
        return;
    }
    let mut body = Vec::new();
    let parsed = request
        .as_reader()
        .take(MAX_BODY as u64 + 1)
        .read_to_end(&mut body)
        .ok()
        .and_then(|_| serde_json::from_slice::<Value>(&body).ok());
    let reply = match parsed {
        _ if body.len() > MAX_BODY => response(413, None),
        None => response(400, Some(rpc_error(Value::Null, -32700, "Parse error"))),
        Some(message) => {
            let version = header(&request, "MCP-Protocol-Version");
            let modern = meta_version(&message).is_some() || version == Some(MODERN);
            if modern
                && (version != meta_version(&message)
                    || header(&request, "Mcp-Method") != message["method"].as_str()
                    || (message["method"] == "tools/call"
                        && header(&request, "Mcp-Name") != message["params"]["name"].as_str()))
            {
                response(400, Some(rpc_error(message["id"].clone(), -32020, "MCP headers do not match request")))
            } else if let Some(version) = version.filter(|version| *version != MODERN && !LEGACY.contains(version)) {
                let mut error = rpc_error(message["id"].clone(), -32022, "Unsupported protocol version");
                error["error"]["data"] = json!({"supported": [MODERN, LEGACY[0]], "requested": version});
                response(400, Some(error))
            } else if let Some(value) = dispatch(&message, player, enabled) {
                let status = if modern && value["error"]["code"] == -32601 { 404 } else { 200 };
                response(status, Some(value))
            } else {
                response(202, None)
            }
        }
    };
    let _ = request.respond(reply);
}

fn meta_version(message: &Value) -> Option<&str> {
    message["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"].as_str()
}

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn dispatch(message: &Value, player: &Player, enabled: &AtomicBool) -> Option<Value> {
    let id = message["id"].clone();
    let Some(method) = message["method"].as_str().filter(|_| message["jsonrpc"] == "2.0") else {
        return Some(rpc_error(id, -32600, "Invalid request"));
    };
    if message.get("id").is_none() {
        return None;
    }
    let server = json!({"name": "wave-lite", "version": env!("CARGO_PKG_VERSION")});
    let caps = json!({"tools": {}});
    let mut result = match method {
        "initialize" => {
            let version =
                message["params"]["protocolVersion"].as_str().filter(|v| LEGACY.contains(v)).unwrap_or(LEGACY[0]);
            json!({"protocolVersion": version, "serverInfo": server, "capabilities": caps})
        }
        "server/discover" => {
            json!({"supportedVersions": [MODERN, LEGACY[0], LEGACY[1], LEGACY[2], LEGACY[3]],
                "capabilities": caps, "_meta": {"io.modelcontextprotocol/serverInfo": server}})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools()}),
        "tools/call" => {
            let params = &message["params"];
            let Some(name) = params["name"].as_str() else { return Some(rpc_error(id, -32602, "Missing tool name")) };
            if !matches!(name, "wave_status" | "search_tracks" | "enqueue_track" | "playback" | "start_wave") {
                return Some(rpc_error(id, -32602, "Unknown tool"));
            }
            match call(name, &params["arguments"], player, enabled) {
                Ok(data) => {
                    json!({"content": [{"type": "text", "text": data.to_string()}], "structuredContent": data, "isError": false})
                }
                Err(message) => json!({"content": [{"type": "text", "text": message}], "isError": true}),
            }
        }
        _ => return Some(rpc_error(id, -32601, "Method not found")),
    };
    if method == "server/discover" || (meta_version(message) == Some(MODERN) && method != "ping") {
        result["resultType"] = json!("complete");
    }
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn tools() -> Value {
    json!([
        {"name":"wave_status","description":"Read the current track, playback status and ordered queue.",
            "inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}},
        {"name":"search_tracks","description":"Search Yandex Music for tracks. Returns up to 20 results with track IDs.",
            "inputSchema":{"type":"object","properties":{"query":{"type":"string","minLength":1,"maxLength":200}},"required":["query"]},"annotations":{"readOnlyHint":true,"openWorldHint":true}},
        {"name":"enqueue_track","description":"Add a Yandex Music track by ID as next or at the end of the queue.",
            "inputSchema":{"type":"object","properties":{"track_id":{"type":"string"},"placement":{"type":"string","enum":["next","end"],"default":"end"}},"required":["track_id"]},"annotations":{"destructiveHint":false,"openWorldHint":true}},
        {"name":"playback","description":"Play, pause, skip, go back or seek to a position in seconds.",
            "inputSchema":{"type":"object","properties":{"action":{"type":"string","enum":["play","pause","next","previous","seek"]},"seconds":{"type":"number","minimum":0}},"required":["action"]}},
        {"name":"start_wave","description":"Start My Wave, optionally seeded by a track ID. Replaces the current queue.",
            "inputSchema":{"type":"object","properties":{"track_id":{"type":"string"}}},"annotations":{"destructiveHint":true,"openWorldHint":true}}
    ])
}

fn track_data(track: &Track) -> Value {
    json!({"id": track.id, "title": track.title, "artists": track.artists, "duration_ms": track.duration_ms})
}

fn catalog(player: &Player) -> Result<Api, String> {
    let (tx, rx) = mpsc::channel();
    player.send(Cmd::CatalogApi(tx));
    rx.recv_timeout(Duration::from_secs(2)).ok().flatten().ok_or_else(|| "Sign in to Yandex Music in Wave Lite".into())
}

fn track_id(args: &Value) -> Result<&str, String> {
    args["track_id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 32 && id.bytes().all(|c| c.is_ascii_digit()))
        .ok_or_else(|| "Use a numeric track_id from search_tracks".into())
}

fn call(name: &str, args: &Value, player: &Player, enabled: &AtomicBool) -> Result<Value, String> {
    let state = player.state();
    if name == "wave_status" {
        return Ok(json!({"ready": state.status == Status::Ready, "playing": state.playing, "loading": state.loading,
            "position_seconds": state.position, "track": state.track.as_ref().map(track_data),
            "queue": state.upcoming.iter().map(track_data).collect::<Vec<_>>()}));
    }
    if state.status != Status::Ready {
        return Err("Sign in to Yandex Music in Wave Lite".into());
    }
    let mut result = json!({"accepted": true});
    let command = match name {
        "search_tracks" => {
            let query = args["query"]
                .as_str()
                .map(str::trim)
                .filter(|q| !q.is_empty() && q.chars().count() <= 200)
                .ok_or("Provide a search query of 1–200 characters")?;
            let search = catalog(player)?.search(query, "track").map_err(|_| "Yandex Music search failed")?;
            return Ok(json!({"tracks": search.tracks.iter().take(20).map(track_data).collect::<Vec<_>>()}));
        }
        "enqueue_track" => {
            let next = match args["placement"].as_str().unwrap_or("end") {
                "next" => true,
                "end" => false,
                _ => return Err("Use placement next or end".into()),
            };
            let id = track_id(args)?;
            let tracks = catalog(player)?.tracks(&[id.to_owned()]).map_err(|_| "Track lookup failed")?;
            let track = tracks.into_iter().find(|track| track.id == id).ok_or("Track not found")?;
            if track.explicit && !crate::api::allow_explicit() {
                return Err("The track is unavailable under the current playback settings".into());
            }
            result["track"] = track_data(&track);
            Cmd::Enqueue { tracks: vec![track], next }
        }
        "start_wave" => {
            let source = if args.get("track_id").is_some() {
                let id = track_id(args)?;
                Source::Seed {
                    station: format!("track:{id}"),
                    header: "Моя волна по треку".into(),
                    title: String::new(),
                }
            } else {
                Source::Wave
            };
            if !enabled.load(Ordering::Acquire) {
                return Err("MCP is disabled".into());
            }
            player.send(Cmd::Wave(source));
            Cmd::Resume
        }
        "playback" => match args["action"].as_str() {
            Some("play") => Cmd::Resume,
            Some("pause") => Cmd::Pause,
            Some("next") => Cmd::Next,
            Some("previous") => Cmd::Prev,
            Some("seek") => {
                let seconds = args["seconds"]
                    .as_f64()
                    .filter(|s| *s >= 0.0 && *s <= f64::from(state.duration))
                    .ok_or("Provide a position within the current track")?;
                if !enabled.load(Ordering::Acquire) {
                    return Err("MCP is disabled".into());
                }
                return player
                    .seek(seconds as f32)
                    .map(|position| json!({"accepted":true,"position_seconds":position}))
                    .ok_or_else(|| "No track is available for seeking".into());
            }
            _ => return Err("Choose play, pause, next, previous or seek".into()),
        },
        _ => return Err("Unknown tool".into()),
    };
    if !enabled.load(Ordering::Acquire) {
        return Err("MCP is disabled".into());
    }
    player.send(command);
    Ok(result)
}

/// Обёртка для клиентов, запускающих MCP-сервер как дочерний процесс.
pub fn stdio() -> io::Result<()> {
    relay(URL, io::stdin().lock(), io::stdout().lock())
}

fn relay(url: &str, input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(45))
        .build()
        .map_err(io::Error::other)?;
    for line in input.lines() {
        let line = line?;
        let message = match serde_json::from_str::<Value>(&line) {
            Ok(message) => message,
            Err(_) => {
                writeln!(output, "{}", rpc_error(Value::Null, -32700, "Parse error"))?;
                output.flush()?;
                continue;
            }
        };
        let mut request = client
            .post(url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .body(line);
        if let Some(version) = meta_version(&message) {
            request = request.header("MCP-Protocol-Version", version);
            if let Some(method) = message["method"].as_str() {
                request = request.header("Mcp-Method", method);
            }
            if let Some(name) = message["params"]["name"].as_str() {
                request = request.header("Mcp-Name", name);
            }
        }
        let response = request.send();
        if message.get("id").is_some() {
            let response = response.ok().and_then(|reply| reply.json::<Value>().ok()).unwrap_or_else(|| {
                rpc_error(message["id"].clone(), -32000, "Open Wave Lite and enable its local MCP server in Settings")
            });
            writeln!(output, "{response}")?;
            output.flush()?;
        }
    }
    Ok(())
}

#[test]
fn http_accepts_legacy_and_modern_clients_and_rejects_foreign_origins() {
    let player = Player::spawn(Arc::new(|| {}));
    let (_server, port) = LocalServer::listen("127.0.0.1:0", player).unwrap();
    let url = format!("http://127.0.0.1:{port}/mcp");
    let client = reqwest::blocking::Client::builder().no_proxy().timeout(Duration::from_secs(3)).build().unwrap();
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}});
    let response: Value = client.post(&url).json(&init).send().unwrap().json().unwrap();
    assert_eq!(response["result"]["protocolVersion"], "2025-11-25");

    let list = json!({"jsonrpc":"2.0","id":2,"method":"tools/list",
        "params":{"_meta":{"io.modelcontextprotocol/protocolVersion":MODERN}}});
    let response: Value = client
        .post(&url)
        .header("MCP-Protocol-Version", MODERN)
        .header("Mcp-Method", "tools/list")
        .json(&list)
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(response["result"]["resultType"], "complete");
    assert_eq!(response["result"]["tools"].as_array().unwrap().len(), 5);

    let status = json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"wave_status"}});
    let response: Value = client.post(&url).json(&status).send().unwrap().json().unwrap();
    assert_eq!(response["result"]["structuredContent"]["queue"], json!([]));
    assert_eq!(client.post(&url).header("Origin", "https://example.com").json(&status).send().unwrap().status(), 403);

    let line = format!("{list}\n");
    let mut output = Vec::new();
    relay(&url, line.as_bytes(), &mut output).unwrap();
    let response: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(response["result"]["tools"].as_array().unwrap().len(), 5);
}
