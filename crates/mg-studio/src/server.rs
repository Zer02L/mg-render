//! Embedded HTTP + WebSocket studio server (`mg-studio --serve`).
//!
//! Serves the single-file Vue 3 + TypeScript + CodeMirror bundle embedded via `include_str!`
//! along with REST endpoints and a live binary-frame WebSocket stream.
//!
//! Runs with zero async runtime (`std::net::TcpListener` + `tungstenite`).

use anyhow::{Context, Result};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use tungstenite::Message;

use mg_render::scene::RenderPass;

use crate::session::{
    Args, MAX_EDITABLE_FILE_BYTES, PreviewBackend, StudioCommand, StudioSession, encode_png_fast,
    parse_pass,
};

const INDEX_HTML: &str = include_str!("../web/dist/index.html");
const MAX_HTTP_BODY_BYTES: usize = MAX_EDITABLE_FILE_BYTES + 128 * 1024;
const MAX_HTTP_HEADER_BYTES: usize = 32 * 1024;

#[derive(Clone)]
enum WsOut {
    Text(String),
    FramePng(Arc<[u8]>),
}

struct SharedState {
    snapshot_json: String,
    audio_wav: Option<Arc<[u8]>>,
    last_png: Arc<[u8]>,
}

enum SessionReq {
    Command(StudioCommand),
    ReadFile {
        path: String,
        reply: mpsc::Sender<Result<(String, String)>>,
    },
    SaveFile {
        path: String,
        content: String,
        reply: mpsc::Sender<Result<String>>,
    },
    RenderFrame {
        frame: usize,
        pass: Option<RenderPass>,
        guides: Option<bool>,
        reply: mpsc::Sender<Result<Vec<u8>>>,
    },
}

#[derive(Clone)]
struct ServerCtx {
    tx: mpsc::Sender<SessionReq>,
    shared: Arc<RwLock<SharedState>>,
    clients: Arc<Mutex<Vec<mpsc::Sender<WsOut>>>>,
}

fn broadcast(clients: &Mutex<Vec<mpsc::Sender<WsOut>>>, msg: WsOut) {
    let Ok(mut list) = clients.lock() else {
        return;
    };
    list.retain(|tx| tx.send(msg.clone()).is_ok());
}

fn pack_ws_frame(frame: usize, png: &[u8]) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(5 + png.len());
    pkt.push(0x01u8); // tag: PNG frame
    pkt.extend_from_slice(&(frame as u32).to_le_bytes());
    pkt.extend_from_slice(png);
    pkt
}

fn sync_shared(
    session: &StudioSession,
    shared: &RwLock<SharedState>,
    clients: &Mutex<Vec<mpsc::Sender<WsOut>>>,
) {
    let snap = session.snapshot();
    let json = serde_json::to_string(&serde_json::json!({
        "type": "snapshot",
        "data": snap,
    }))
    .unwrap_or_else(|_| "{}".to_string());
    let snap_only = serde_json::to_string(&snap).unwrap_or_else(|_| "{}".to_string());
    if let Ok(mut st) = shared.write() {
        st.snapshot_json = snap_only;
        st.audio_wav = session.audio_wav.clone().map(Arc::from);
    }
    broadcast(clients, WsOut::Text(json));
}

fn spawn_session_thread(
    args: Args,
    shared: Arc<RwLock<SharedState>>,
    clients: Arc<Mutex<Vec<mpsc::Sender<WsOut>>>>,
) -> Result<mpsc::Sender<SessionReq>> {
    let (tx, rx) = mpsc::channel::<SessionReq>();
    let (init_tx, init_rx) = mpsc::channel::<Result<()>>();

    thread::spawn(move || {
        let mut session = match StudioSession::new(args.clone(), true) {
            Ok(s) => s,
            Err(e) => {
                let _ = init_tx.send(Err(e));
                return;
            }
        };
        let mut backend =
            PreviewBackend::open(args.width, args.height, args.software, args.cpu_raster);
        session.backend_label = backend.label();

        // Render initial frame so `/api/frame/0` and first WS client get pixels immediately.
        if let Ok(rgba) = session.render_current_rgba(&mut backend)
            && let Ok(png) = encode_png_fast(args.width, args.height, &rgba)
        {
            let pkt: Arc<[u8]> = Arc::from(pack_ws_frame(session.frame, &png));
            if let Ok(mut st) = shared.write() {
                st.last_png = Arc::clone(&pkt);
            }
        }
        sync_shared(&session, &shared, &clients);
        let _ = init_tx.send(Ok(()));

        let mut last_tick = Instant::now();
        let mut dirty = false;

        loop {
            let wait = if session.playing {
                Duration::from_millis(8)
            } else {
                Duration::from_millis(30)
            };
            match rx.recv_timeout(wait) {
                Ok(req) => match req {
                    SessionReq::Command(cmd) => {
                        match session.apply_command(cmd) {
                            Ok(d) => dirty |= d,
                            Err(err) => {
                                let msg = format!("{err:#}");
                                session.reload_error = Some(msg);
                                session.bump_revision();
                            }
                        }
                        sync_shared(&session, &shared, &clients);
                    }
                    SessionReq::ReadFile { path, reply } => {
                        let _ = reply.send(session.read_sandboxed_file(&path));
                    }
                    SessionReq::SaveFile {
                        path,
                        content,
                        reply,
                    } => {
                        let res = session.write_sandboxed_file(&path, &content);
                        if res.is_ok() {
                            session.try_reload();
                            dirty = true;
                            sync_shared(&session, &shared, &clients);
                        }
                        let _ = reply.send(res);
                    }
                    SessionReq::RenderFrame {
                        frame,
                        pass,
                        guides,
                        reply,
                    } => {
                        let p = pass.unwrap_or_else(|| session.current_pass());
                        let g = guides.unwrap_or(session.guides);
                        let res = session
                            .render_frame_rgba(&mut backend, frame, p, g)
                            .and_then(|rgba| encode_png_fast(args.width, args.height, &rgba));
                        let _ = reply.send(res);
                    }
                },
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }

            if session.poll_hot_reload() {
                dirty = true;
                sync_shared(&session, &shared, &clients);
            }
            if session.poll_export_status() {
                sync_shared(&session, &shared, &clients);
            }

            if session.playing {
                let step = Duration::from_secs_f64(1.0 / session.fps() as f64);
                if last_tick.elapsed() >= step {
                    last_tick = Instant::now();
                    let total = session.total_frames();
                    session.frame = (session.frame + 1) % total;
                    dirty = true;
                }
            }

            if dirty {
                dirty = false;
                if let Ok(rgba) = session.render_current_rgba(&mut backend)
                    && let Ok(png) = encode_png_fast(args.width, args.height, &rgba)
                {
                    let pkt: Arc<[u8]> = Arc::from(pack_ws_frame(session.frame, &png));
                    if let Ok(mut st) = shared.write() {
                        st.last_png = Arc::clone(&pkt);
                    }
                    broadcast(&clients, WsOut::FramePng(pkt));
                }
            }
        }
    });

    init_rx
        .recv()
        .context("studio session thread failed to initialize")??;
    Ok(tx)
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = &s[i + 1..i + 3];
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn parse_query(qs: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in qs.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(percent_decode(k), percent_decode(v));
    }
    map
}

fn parse_range_header(header: &str, total: usize) -> Option<(usize, usize)> {
    let spec = header.trim().strip_prefix("bytes=")?;
    let (start_s, end_s) = spec.split_once('-')?;
    if total == 0 {
        return None;
    }
    let start: usize = start_s.parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if end_s.is_empty() {
        total - 1
    } else {
        end_s.parse::<usize>().ok()?.min(total - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

fn write_http(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    extra_headers: &[(&str, String)],
    body: &[u8],
) {
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn write_json(stream: &mut TcpStream, status: &str, val: &serde_json::Value) {
    let body = serde_json::to_vec(val).unwrap_or_else(|_| b"{}".to_vec());
    write_http(
        stream,
        status,
        "application/json; charset=utf-8",
        &[],
        &body,
    );
}

struct HttpRequest {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn read_http_request(stream: &mut TcpStream) -> Option<HttpRequest> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() > MAX_HTTP_HEADER_BYTES {
            return None;
        }
    }
    let head_str = std::str::from_utf8(&buf[..header_end]).ok()?;
    let mut lines = head_str.split("\r\n");
    let req_line = lines.next()?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let content_len = headers
        .get("content-length")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    if content_len > MAX_HTTP_BODY_BYTES {
        return None;
    }
    let mut body = buf[header_end..].to_vec();
    while body.len() < content_len {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
        if body.len() > MAX_HTTP_BODY_BYTES {
            return None;
        }
    }
    body.truncate(content_len);
    Some(HttpRequest {
        method,
        target,
        headers,
        body,
    })
}

fn handle_ws(stream: TcpStream, ctx: ServerCtx) {
    let Ok(mut ws) = tungstenite::accept(stream) else {
        return;
    };
    let _ = ws.get_mut().set_nonblocking(true);

    let (out_tx, out_rx) = mpsc::channel::<WsOut>();
    if let Ok(st) = ctx.shared.read() {
        let snap_msg = format!(r#"{{"type":"snapshot","data":{}}}"#, st.snapshot_json);
        let _ = out_tx.send(WsOut::Text(snap_msg));
        if !st.last_png.is_empty() {
            let _ = out_tx.send(WsOut::FramePng(Arc::clone(&st.last_png)));
        }
    }
    if let Ok(mut list) = ctx.clients.lock() {
        list.push(out_tx);
    }

    loop {
        // Drain outbound messages (coalescing frame bursts to newest frame for low latency).
        let mut latest_frame: Option<Arc<[u8]>> = None;
        let mut disconnected = false;
        while let Ok(msg) = out_rx.try_recv() {
            match msg {
                WsOut::Text(s) => {
                    if ws.send(Message::Text(s.into())).is_err() {
                        disconnected = true;
                        break;
                    }
                }
                WsOut::FramePng(pkt) => latest_frame = Some(pkt),
            }
        }
        if disconnected {
            break;
        }
        if let Some(pkt) = latest_frame
            && ws.send(Message::Binary(pkt.to_vec().into())).is_err()
        {
            break;
        }

        // Read inbound commands.
        match ws.read() {
            Ok(Message::Text(txt)) => {
                if let Ok(cmd) = serde_json::from_str::<StudioCommand>(txt.as_str()) {
                    let _ = ctx.tx.send(SessionReq::Command(cmd));
                }
            }
            Ok(Message::Ping(payload)) => {
                let _ = ws.send(Message::Pong(payload));
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e)) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(3));
            }
            Err(_) => break,
        }
    }
}

fn handle_client(stream: TcpStream, ctx: ServerCtx) {
    // Peek request line to detect WebSocket upgrade before consuming stream bytes.
    let mut peek = [0u8; 512];
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let Ok(n) = stream.peek(&mut peek) else {
        return;
    };
    if n == 0 {
        return;
    }
    let head_preview = String::from_utf8_lossy(&peek[..n]);
    let first_line = head_preview.lines().next().unwrap_or("");
    if first_line.starts_with("GET /ws ") || first_line.starts_with("GET /ws?") {
        handle_ws(stream, ctx);
        return;
    }

    let mut stream = stream;
    let Some(HttpRequest {
        method,
        target,
        headers,
        body,
    }) = read_http_request(&mut stream)
    else {
        return;
    };
    let (path, qs) = target.split_once('?').unwrap_or((&target, ""));
    let query = parse_query(qs);

    match (method.as_str(), path) {
        ("GET", "/") | ("GET", "/index.html") => {
            write_http(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                &[],
                INDEX_HTML.as_bytes(),
            );
        }
        ("GET", "/api/health") => {
            write_json(&mut stream, "200 OK", &serde_json::json!({ "ok": true }));
        }
        ("GET", "/api/snapshot") => {
            let body = ctx
                .shared
                .read()
                .map(|s| s.snapshot_json.clone())
                .unwrap_or_else(|_| "{}".to_string());
            write_http(
                &mut stream,
                "200 OK",
                "application/json; charset=utf-8",
                &[],
                body.as_bytes(),
            );
        }
        ("GET", "/api/audio.wav") => {
            let wav_opt = ctx.shared.read().ok().and_then(|s| s.audio_wav.clone());
            let Some(wav) = wav_opt else {
                write_json(
                    &mut stream,
                    "404 Not Found",
                    &serde_json::json!({ "error": "no audio track" }),
                );
                return;
            };
            let total = wav.len();
            if let Some(range) = headers.get("range")
                && let Some((start, end)) = parse_range_header(range, total)
            {
                let slice = &wav[start..=end];
                write_http(
                    &mut stream,
                    "206 Partial Content",
                    "audio/wav",
                    &[
                        ("Accept-Ranges", "bytes".to_string()),
                        ("Content-Range", format!("bytes {start}-{end}/{total}")),
                    ],
                    slice,
                );
                return;
            }
            write_http(
                &mut stream,
                "200 OK",
                "audio/wav",
                &[("Accept-Ranges", "bytes".to_string())],
                &wav,
            );
        }
        ("GET", "/api/file") => {
            let Some(req_path) = query.get("path").cloned() else {
                write_json(
                    &mut stream,
                    "400 Bad Request",
                    &serde_json::json!({ "error": "missing ?path=" }),
                );
                return;
            };
            let (reply_tx, reply_rx) = mpsc::channel();
            if ctx
                .tx
                .send(SessionReq::ReadFile {
                    path: req_path,
                    reply: reply_tx,
                })
                .is_err()
            {
                return;
            }
            match reply_rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok((display, content))) => {
                    write_json(
                        &mut stream,
                        "200 OK",
                        &serde_json::json!({ "path": display, "content": content }),
                    );
                }
                Ok(Err(e)) => {
                    write_json(
                        &mut stream,
                        "403 Forbidden",
                        &serde_json::json!({ "error": format!("{e:#}") }),
                    );
                }
                Err(_) => {
                    write_json(
                        &mut stream,
                        "504 Gateway Timeout",
                        &serde_json::json!({ "error": "session timeout" }),
                    );
                }
            }
        }
        ("POST", "/api/file") => {
            #[derive(serde::Deserialize)]
            struct SaveReq {
                path: String,
                content: String,
            }
            let Ok(req) = serde_json::from_slice::<SaveReq>(&body) else {
                write_json(
                    &mut stream,
                    "400 Bad Request",
                    &serde_json::json!({ "error": "invalid JSON body" }),
                );
                return;
            };
            let (reply_tx, reply_rx) = mpsc::channel();
            if ctx
                .tx
                .send(SessionReq::SaveFile {
                    path: req.path,
                    content: req.content,
                    reply: reply_tx,
                })
                .is_err()
            {
                return;
            }
            match reply_rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(_saved)) => {
                    let snap = ctx
                        .shared
                        .read()
                        .map(|s| s.snapshot_json.clone())
                        .unwrap_or_else(|_| "{}".to_string());
                    write_http(
                        &mut stream,
                        "200 OK",
                        "application/json; charset=utf-8",
                        &[],
                        snap.as_bytes(),
                    );
                }
                Ok(Err(e)) => {
                    write_json(
                        &mut stream,
                        "403 Forbidden",
                        &serde_json::json!({ "error": format!("{e:#}") }),
                    );
                }
                Err(_) => {
                    write_json(
                        &mut stream,
                        "504 Gateway Timeout",
                        &serde_json::json!({ "error": "session timeout" }),
                    );
                }
            }
        }
        ("GET", p) if p.starts_with("/api/frame/") => {
            let Ok(frame) = p.trim_start_matches("/api/frame/").parse::<usize>() else {
                write_json(
                    &mut stream,
                    "400 Bad Request",
                    &serde_json::json!({ "error": "invalid frame index" }),
                );
                return;
            };
            let pass = query
                .get("pass")
                .and_then(|s| parse_pass(s))
                .map(|i| crate::session::PASSES[i]);
            let guides = query.get("guides").map(|v| v == "1" || v == "true");
            let (reply_tx, reply_rx) = mpsc::channel();
            if ctx
                .tx
                .send(SessionReq::RenderFrame {
                    frame,
                    pass,
                    guides,
                    reply: reply_tx,
                })
                .is_err()
            {
                return;
            }
            match reply_rx.recv_timeout(Duration::from_secs(10)) {
                Ok(Ok(png)) => {
                    write_http(&mut stream, "200 OK", "image/png", &[], &png);
                }
                Ok(Err(e)) => {
                    write_json(
                        &mut stream,
                        "500 Internal Server Error",
                        &serde_json::json!({ "error": format!("{e:#}") }),
                    );
                }
                Err(_) => {
                    write_json(
                        &mut stream,
                        "504 Gateway Timeout",
                        &serde_json::json!({ "error": "render timeout" }),
                    );
                }
            }
        }
        _ => {
            write_json(
                &mut stream,
                "404 Not Found",
                &serde_json::json!({ "error": "not found" }),
            );
        }
    }
}

pub fn run_server(args: Args) -> Result<()> {
    let addr = format!("{}:{}", args.host, args.port);
    let listener = TcpListener::bind(&addr)
        .with_context(|| format!("failed to bind mg-studio server on {addr}"))?;

    let shared = Arc::new(RwLock::new(SharedState {
        snapshot_json: "{}".to_string(),
        audio_wav: None,
        last_png: Arc::from([]),
    }));
    let clients: Arc<Mutex<Vec<mpsc::Sender<WsOut>>>> = Arc::new(Mutex::new(Vec::new()));
    let tx = spawn_session_thread(args.clone(), Arc::clone(&shared), Arc::clone(&clients))?;
    let ctx = ServerCtx {
        tx,
        shared,
        clients,
    };

    eprintln!(
        "[mg-studio] Vue + CodeMirror studio ready at http://{}  (scene: {})",
        addr,
        args.scene.display()
    );
    for incoming in listener.incoming() {
        let Ok(stream) = incoming else {
            continue;
        };
        let c = ctx.clone();
        thread::spawn(move || handle_client(stream, c));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_header_parses_bounds() {
        assert_eq!(parse_range_header("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_range_header("bytes=500-", 1000), Some((500, 999)));
        assert_eq!(parse_range_header("bytes=900-2000", 1000), Some((900, 999)));
        assert_eq!(parse_range_header("bytes=1000-", 1000), None);
    }

    #[test]
    fn percent_decode_handles_paths() {
        assert_eq!(percent_decode("shaders%2Fgrade.wgsl"), "shaders/grade.wgsl");
        assert_eq!(percent_decode("a+b%20c"), "a b c");
    }

    #[test]
    fn ws_frame_packet_has_tag_and_frame_index() {
        let pkt = pack_ws_frame(42, &[1, 2, 3]);
        assert_eq!(pkt[0], 0x01);
        assert_eq!(u32::from_le_bytes([pkt[1], pkt[2], pkt[3], pkt[4]]), 42);
        assert_eq!(&pkt[5..], &[1, 2, 3]);
    }
}
