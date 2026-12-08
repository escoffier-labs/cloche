//! `cloche studio`: a local page for choosing backdrops without flags.
//!
//! Phase 2 of the styling-preferences work. The page is a front end over the
//! same config `capture` and `polish` read, and over [`polish::render_backdrop`]
//! for its swatches. It writes `config.json` on the machine it runs on, so it
//! binds to loopback by default and there is no authentication: treat the bind
//! address as the security boundary. Every request is also checked for a `Host`
//! (and, when sent, `Origin`) that names this server, and a POST must be JSON
//! from the page's own origin, so a web page the user happens to visit cannot
//! read or write through the loopback port.
//!
//! The HTTP handling here is deliberately small and hand-rolled rather than a
//! dependency. It serves one page and four JSON/PNG endpoints, and handles each
//! connection on its own thread because the page requests dozens of swatches at
//! once. There is no keep-alive, TLS, or routing beyond that; anything more
//! would be the wrong shape for a local picker.

use std::io::BufRead;
use std::io::BufReader;
use std::io::Read;
use std::io::Write;
use std::net::IpAddr;
use std::net::TcpListener;
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use clap::Args;
use image::RgbaImage;
use serde::Serialize;

use crate::captures;
use crate::config;
use crate::polish;

/// Refuse absurd swatch sizes: the dimensions arrive on a query string, and a
/// procedural space scene is painted per pixel.
const MIN_SIZE: u32 = 8;
const MAX_SIZE: u32 = 2048;
/// Upper bound on `w * h` for one backdrop render (about 1.5 megapixels). Each
/// side may still reach `MAX_SIZE`, but not both at once.
const MAX_PIXELS: u64 = 1_500_000;
/// Handlers that may run at once. More connections than this are answered with
/// a quick 503 instead of getting a thread, so idle sockets cannot pile up.
const MAX_CONNECTIONS: usize = 16;
/// The request line and all headers together may not exceed this. It is
/// enforced while reading, so a line with no newline cannot grow without bound.
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = 256 * 1024;
/// Browsers pre-open sockets and then sit on them without sending anything.
/// Without a read deadline one of those idles wedges the whole server.
const IO_TIMEOUT: Duration = Duration::from_secs(10);
/// A whole request must arrive within this, however slowly it trickles in.
/// `IO_TIMEOUT` alone resets on every byte, so a client sending one byte every
/// few seconds could hold a handler slot for hours.
const REQUEST_DEADLINE: Duration = Duration::from_secs(30);

const PAGE: &str = include_str!("studio.html");

#[derive(Debug, Args)]
pub struct StudioArgs {
    /// Port to listen on. 0 asks the OS for a free one.
    #[arg(long, default_value_t = 4317)]
    pub port: u16,
    /// Address to bind. Defaults to loopback. A non-loopback address needs
    /// `--allow-remote`: anyone who can reach the port can rewrite your styling
    /// config and fetch a render of your newest screenshot and the paths on this
    /// machine, with no authentication.
    #[arg(long, default_value = "127.0.0.1")]
    pub host: String,
    /// Allow `--host` to be a non-loopback address. Only on a network you trust.
    #[arg(long)]
    pub allow_remote: bool,
    /// Print the URL and exit instead of serving. Useful for scripts.
    #[arg(long)]
    pub print_url: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct StudioState {
    config_path: PathBuf,
    exists: bool,
    config: config::ClocheConfig,
    options: crate::contract::StyleOptions,
    /// Newest capture on disk, used for the full-card preview. `None` means the
    /// page shows backdrops only.
    sample: Option<PathBuf>,
    warnings: Vec<String>,
}

/// Whether `host` is a loopback bind, or an error when it is not and
/// `--allow-remote` was not passed.
fn bind_is_loopback(host: &str, allow_remote: bool) -> Result<bool, String> {
    let loopback = host.eq_ignore_ascii_case("localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if !loopback && !allow_remote {
        return Err(format!(
            "refusing to bind studio to non-loopback address {host}: anyone who can reach the \
             port could rewrite your styling config and fetch a render of your newest \
             screenshot. Pass --allow-remote if you really mean it"
        ));
    }
    Ok(loopback)
}

/// What every request is checked against.
#[derive(Debug, Clone)]
struct Policy {
    port: u16,
    /// Bound to loopback, so only loopback addresses are accepted in `Host`.
    loopback: bool,
    /// Time allowed to receive one whole request, however slowly it arrives.
    read_deadline: Duration,
}

impl Policy {
    fn new(port: u16, loopback: bool) -> Self {
        Policy {
            port,
            loopback,
            read_deadline: REQUEST_DEADLINE,
        }
    }
}

pub fn run(args: StudioArgs) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let loopback = bind_is_loopback(&args.host, args.allow_remote)?;
    let listener = TcpListener::bind((args.host.as_str(), args.port))?;
    let local = listener.local_addr()?;
    let url = format!("http://{local}/");
    let policy = Policy::new(local.port(), loopback);

    if args.print_url {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "ok": true, "url": url, "configPath": config::path(),
            }))?
        );
        return Ok(ExitCode::SUCCESS);
    }

    eprintln!("cloche studio: {url}");
    eprintln!("editing {}", config::path().display());
    if !loopback {
        eprintln!(
            "warning: studio is reachable from the network and has no authentication; \
             it serves a render of your newest screenshot and local file paths"
        );
    }
    eprintln!("stop with ctrl-c");

    let active = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => dispatch(stream, &policy, &active, MAX_CONNECTIONS),
            Err(err) => eprintln!("studio: connection failed: {err}"),
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Releases a handler slot when the handler thread ends, however it ends.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Hand a connection to its own thread, unless `max` handlers are already
/// running. A thread per connection: the page asks for dozens of swatches at
/// once and browsers open several sockets in parallel, so serving them strictly
/// in turn makes the page load one image at a time. The cap keeps a flood of
/// sockets from turning that into unbounded threads; the overflow gets a 503
/// and is closed.
fn dispatch(mut stream: TcpStream, policy: &Policy, active: &Arc<AtomicUsize>, max: usize) {
    if active.fetch_add(1, Ordering::SeqCst) >= max {
        active.fetch_sub(1, Ordering::SeqCst);
        let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
        let _ = write_response(&mut stream, Response::error(503, "too many connections"));
        return;
    }
    let slot = Slot(Arc::clone(active));
    let policy = policy.clone();
    // One bad client should not end the session either.
    std::thread::spawn(move || {
        let _slot = slot;
        if let Err(err) = serve(stream, &policy) {
            eprintln!("studio: {err}");
        }
    });
}

struct Response {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
}

impl Response {
    fn json(status: u16, value: &serde_json::Value) -> Self {
        Response {
            status,
            content_type: "application/json; charset=utf-8",
            body: serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec()),
        }
    }
    fn error(status: u16, message: &str) -> Self {
        Response::json(
            status,
            &serde_json::json!({ "ok": false, "error": message }),
        )
    }
}

/// A stream whose reads all share one deadline. Each read gets what is left of
/// it (capped at `IO_TIMEOUT`) as its timeout, so trickling bytes in cannot
/// extend the total.
struct DeadlineStream {
    stream: TcpStream,
    until: std::time::Instant,
}

impl Read for DeadlineStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self
            .until
            .checked_duration_since(std::time::Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "request took too long")
            })?;
        self.stream.set_read_timeout(Some(left.min(IO_TIMEOUT)))?;
        self.stream.read(buf)
    }
}

/// Request headers the studio acts on.
#[derive(Debug, Default)]
struct Head {
    content_length: usize,
    host: Option<String>,
    origin: Option<String>,
    content_type: Option<String>,
}

/// Read one line, counting it against `budget` (bytes left for the whole
/// request head). `Ok(None)` means the head went over budget.
fn read_head_line<R: BufRead>(
    reader: &mut R,
    budget: &mut usize,
) -> Result<Option<String>, String> {
    let mut line = String::new();
    // One byte over the budget is enough to know it was exceeded, and stops a
    // line with no newline from being buffered without limit.
    let read = reader
        .by_ref()
        .take(*budget as u64 + 1)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    if read > *budget {
        return Ok(None);
    }
    *budget -= read;
    Ok(Some(line))
}

/// Whether `host` (already lowercased) is an address the page can legitimately
/// be reached at: `localhost` or an IP literal, with this server's port. Names
/// that need DNS are refused, which is what stops DNS rebinding: the attacker's
/// page can only reach this server under a name it controls. On a loopback bind
/// the IP must be a loopback address too.
fn host_allowed(host: &str, policy: &Policy) -> bool {
    let (name, port) = if let Some(rest) = host.strip_prefix('[') {
        // `[::1]:4317` or `[::1]`
        let Some((addr, after)) = rest.split_once(']') else {
            return false;
        };
        (format!("[{addr}]"), after.strip_prefix(':'))
    } else {
        match host.rsplit_once(':') {
            Some((name, port)) => (name.to_string(), Some(port)),
            None => (host.to_string(), None),
        }
    };
    let port_ok = match port {
        Some(port) => port.parse::<u16>().ok() == Some(policy.port),
        // Browsers leave the port out of `Host` for the scheme default.
        None => policy.port == 80,
    };
    if !port_ok {
        return false;
    }
    if name == "localhost" {
        return true;
    }
    match name.trim_matches(['[', ']']).parse::<IpAddr>() {
        Ok(ip) => !policy.loopback || ip.is_loopback(),
        Err(_) => false,
    }
}

/// Check `Host`, `Origin` and, for a POST, `Content-Type` against the policy.
/// `None` means the request may proceed; otherwise the 403 to send.
fn check_request(method: &str, head: &Head, policy: &Policy) -> Option<Response> {
    let forbidden = |why: &str| Some(Response::error(403, why));
    let Some(host) = head.host.as_deref().map(str::to_ascii_lowercase) else {
        return forbidden("missing Host header");
    };
    if !host_allowed(&host, policy) {
        return forbidden("Host not allowed");
    }
    // The page is served over plain http, so its origin is http://<Host>. Any
    // other origin is a different site talking to this one.
    let own_origin = format!("http://{host}");
    let origin = head.origin.as_deref().map(str::to_ascii_lowercase);
    if origin.as_ref().is_some_and(|origin| *origin != own_origin) {
        return forbidden("cross-origin request refused");
    }
    if method == "POST" {
        // A cross-site form or no-cors fetch cannot set a JSON content type
        // without a preflight, and cannot hide its origin.
        if origin.is_none() {
            return forbidden("POST requires an Origin header");
        }
        let json = head.content_type.as_deref().is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
        });
        if !json {
            return forbidden("POST requires Content-Type: application/json");
        }
    }
    None
}

/// Answer, then read off (a bounded amount of) what the client is still
/// sending before closing. Closing a socket with unread data makes the OS send
/// a reset, and some stacks discard the response when that arrives.
fn refuse_and_drain(stream: &mut TcpStream, response: Response) -> Result<(), String> {
    let result = write_response(stream, response);
    let _ = stream.shutdown(std::net::Shutdown::Write);
    // Read from the socket itself: what the buffered reader already holds is
    // gone, and it is the kernel's unread bytes that cause the reset. The short
    // timeout keeps a client that stopped sending from holding the slot.
    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
    let _ = std::io::copy(&mut (&*stream).take(64 * 1024), &mut std::io::sink());
    result
}

fn serve(mut stream: TcpStream, policy: &Policy) -> Result<(), String> {
    // Deadlines on both directions so a silent or stalled peer releases the
    // thread instead of holding it for the life of the process.
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let mut reader = BufReader::new(DeadlineStream {
        stream: stream.try_clone().map_err(|e| e.to_string())?,
        until: std::time::Instant::now() + policy.read_deadline,
    });

    let mut budget = MAX_HEADER_BYTES;
    let Some(line) = read_head_line(&mut reader, &mut budget)? else {
        return refuse_and_drain(&mut stream, Response::error(431, "headers too large"));
    };
    if line.is_empty() {
        // Peer opened a socket and never spoke. Nothing to answer.
        return Ok(());
    }
    let Some((method, path, query)) = parse_request_line(&line) else {
        return write_response(&mut stream, Response::error(400, "malformed request line"));
    };

    let mut head = Head::default();
    loop {
        let Some(header) =
            read_head_line(&mut reader, &mut budget).map_err(|e| format!("read header: {e}"))?
        else {
            return refuse_and_drain(&mut stream, Response::error(431, "headers too large"));
        };
        if header.is_empty() || header == "\r\n" || header == "\n" {
            break;
        }
        if let Some(value) = header_value(&header, "content-length") {
            head.content_length = value.trim().parse().unwrap_or(0);
        } else if let Some(value) = header_value(&header, "host") {
            if head.host.replace(value.to_string()).is_some() {
                return write_response(&mut stream, Response::error(400, "duplicate Host header"));
            }
        } else if let Some(value) = header_value(&header, "origin") {
            head.origin = Some(value.to_string());
        } else if let Some(value) = header_value(&header, "content-type") {
            head.content_type = Some(value.to_string());
        }
    }

    if let Some(refusal) = check_request(&method, &head, policy) {
        return write_response(&mut stream, refusal);
    }
    let content_length = head.content_length;
    if content_length > MAX_BODY_BYTES {
        return write_response(&mut stream, Response::error(413, "body too large"));
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader
            .read_exact(&mut body)
            .map_err(|e| format!("read body: {e}"))?;
    }

    let response = route(&method, &path, &query, &body);
    write_response(&mut stream, response)
}

/// `GET /api/backdrop?w=10 HTTP/1.1` -> ("GET", "/api/backdrop", "w=10")
fn parse_request_line(line: &str) -> Option<(String, String, String)> {
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?;
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, query),
        None => (target, ""),
    };
    Some((method, path.to_string(), query.to_string()))
}

fn header_value<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    let (key, value) = header.split_once(':')?;
    // Trim both ends: `Content-Length: 42\r\n` carries a leading space as well
    // as the line ending, and callers should get the bare value.
    key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
}

/// Percent-decoded value for `key`, or `None` when absent or empty.
fn query_get(query: &str, key: &str) -> Option<String> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(name, _)| *name == key)
        .map(|(_, value)| percent_decode(value))
        .filter(|value| !value.is_empty())
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn size_param(query: &str, key: &str, fallback: u32) -> u32 {
    query_get(query, key)
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(fallback)
        .clamp(MIN_SIZE, MAX_SIZE)
}

fn route(method: &str, path: &str, query: &str, body: &[u8]) -> Response {
    match (method, path) {
        ("GET", "/") => Response {
            status: 200,
            content_type: "text/html; charset=utf-8",
            body: PAGE.as_bytes().to_vec(),
        },
        ("GET", "/api/state") => Response::json(200, &state_value()),
        ("POST", "/api/config") => match save_body(body) {
            Ok(()) => Response::json(200, &state_value()),
            Err(err) => Response::error(400, &err),
        },
        ("GET", "/api/backdrop") => match backdrop_png(query) {
            Ok(bytes) => Response {
                status: 200,
                content_type: "image/png",
                body: bytes,
            },
            Err(err) => Response::error(400, &err),
        },
        ("GET", "/api/card") => match card_png(query) {
            Ok(bytes) => Response {
                status: 200,
                content_type: "image/png",
                body: bytes,
            },
            Err(err) => Response::error(404, &err),
        },
        ("GET", _) => Response::error(404, "not found"),
        _ => Response::error(405, "method not allowed"),
    }
}

fn state_value() -> serde_json::Value {
    let path = config::path();
    let (config, warnings) = config::load_from(&path);
    let state = StudioState {
        exists: path.exists(),
        config_path: path,
        config,
        options: crate::contract::StyleOptions {
            palettes: polish::palette_catalog()
                .into_iter()
                .map(|(name, kind)| crate::contract::PaletteOption {
                    name: name.to_string(),
                    kind: kind.to_string(),
                })
                .collect(),
            scenes: polish::scene_names()
                .into_iter()
                .map(str::to_string)
                .collect(),
            motifs: polish::motif_names()
                .into_iter()
                .map(str::to_string)
                .collect(),
            skies: polish::sky_names()
                .into_iter()
                .map(str::to_string)
                .collect(),
            terrains: polish::terrain_names()
                .into_iter()
                .map(str::to_string)
                .collect(),
        },
        sample: newest_capture(),
        warnings,
    };
    serde_json::to_value(state).unwrap_or_else(|_| serde_json::json!({}))
}

/// The full-card preview needs a real screenshot. The newest capture on disk is
/// the honest choice: it is what the user last shot.
fn newest_capture() -> Option<PathBuf> {
    captures::find_captures(Vec::new(), 1)
        .into_iter()
        .next()
        .and_then(|capture| capture.image.map(|info| info.path))
}

/// Parse and validate a posted preferences body without touching disk.
fn parse_prefs(body: &[u8]) -> Result<config::PolishPrefs, String> {
    let prefs: config::PolishPrefs =
        serde_json::from_slice(body).map_err(|err| format!("invalid preferences: {err}"))?;
    let known_palette: Vec<&str> = polish::palette_names();
    let known_scene: Vec<&str> = polish::scene_names();
    // The page should never send an unknown name, but this endpoint is reachable
    // by anything that can hit the port, and the file it writes is read on every
    // capture.
    for name in prefs.palettes.iter().chain(prefs.palette.iter()) {
        if !known_palette.contains(&name.as_str()) {
            return Err(format!("unknown palette: {name}"));
        }
    }
    for name in prefs.scenes.iter().chain(prefs.scene.iter()) {
        if !known_scene.contains(&name.as_str()) {
            return Err(format!("unknown scene: {name}"));
        }
    }
    let known_motif: Vec<&str> = polish::motif_names();
    for name in prefs.motifs.iter().chain(prefs.motif.iter()) {
        if !known_motif.contains(&name.as_str()) {
            return Err(format!("unknown motif: {name}"));
        }
    }
    let known_sky: Vec<&str> = polish::sky_names();
    for name in prefs.skies.iter().chain(prefs.sky.iter()) {
        if !known_sky.contains(&name.as_str()) {
            return Err(format!("unknown sky: {name}"));
        }
    }
    let known_terrain: Vec<&str> = polish::terrain_names();
    for name in prefs.terrains.iter().chain(prefs.terrain.iter()) {
        if !known_terrain.contains(&name.as_str()) {
            return Err(format!("unknown terrain: {name}"));
        }
    }
    Ok(prefs)
}

fn save_body(body: &[u8]) -> Result<(), String> {
    let prefs = parse_prefs(body)?;
    let path = config::path();
    let (mut stored, _) = config::load_from(&path);
    stored.polish = prefs;
    config::save_to(&path, &stored).map_err(|err| err.to_string())
}

fn style_from_query(query: &str) -> polish::PresentationStyle {
    let seed = query_get(query, "seed")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    let mut style = query_get(query, "palette")
        .and_then(|name| polish::style_with_palette(seed, &name))
        .unwrap_or_else(|| polish::style_from_seed(seed));
    if let Some(scene) = query_get(query, "scene").and_then(|n| polish::scene_from_name(&n))
        && style.is_space()
    {
        style.scene = Some(scene);
    }
    if let Some(motif) = query_get(query, "motif").and_then(|n| polish::motif_from_name(&n))
        && style.is_pattern()
    {
        style.motif = Some(motif);
    }
    if let Some(sky) = query_get(query, "sky").and_then(|n| polish::sky_from_name(&n))
        && style.is_sky()
    {
        style.sky = Some(sky);
    }
    if let Some(terrain) = query_get(query, "terrain").and_then(|n| polish::terrain_from_name(&n))
        && style.is_terrain()
    {
        style.terrain = Some(terrain);
    }
    style
}

/// Scale `(width, height)` down, keeping its shape, until it is at most
/// `MAX_PIXELS` pixels. Smaller sizes pass through unchanged.
fn fit_pixels(width: u32, height: u32) -> (u32, u32) {
    let pixels = u64::from(width) * u64::from(height);
    if pixels <= MAX_PIXELS {
        return (width, height);
    }
    let scale = (MAX_PIXELS as f64 / pixels as f64).sqrt();
    let fit = |side: u32| ((f64::from(side) * scale).floor() as u32).max(MIN_SIZE);
    (fit(width), fit(height))
}

fn backdrop_png(query: &str) -> Result<Vec<u8>, String> {
    let (width, height) = fit_pixels(size_param(query, "w", 320), size_param(query, "h", 240));
    png_bytes(&polish::render_backdrop(
        width,
        height,
        &style_from_query(query),
    ))
}

fn card_png(query: &str) -> Result<Vec<u8>, String> {
    let sample = newest_capture().ok_or("no capture on disk to preview")?;
    let input = image::open(&sample).map_err(|err| format!("{}: {err}", sample.display()))?;
    let card = polish::compose_card(&input, &style_from_query(query));
    png_bytes(&card)
}

fn png_bytes(image: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image.clone())
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|err| err.to_string())?;
    Ok(out.into_inner())
}

fn write_response(stream: &mut TcpStream, response: Response) -> Result<(), String> {
    let reason = match response.status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        response.status,
        response.content_type,
        response.body.len(),
    );
    stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(&response.body))
        .and_then(|()| stream.flush())
        .or_else(write_response_error)
}

/// Client disconnects mid-response are normal for a local picker under load;
/// map them to success so the accept loop does not journal noise. Real write
/// failures still become `studio: write response: …` via [`serve`].
fn write_response_error(err: std::io::Error) -> Result<(), String> {
    match err.kind() {
        std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset => Ok(()),
        _ => Err(format!("write response: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_requests_all_get_answered() {
        // Regression: the accept loop used to be strictly serial, so a browser
        // pre-opening a socket without sending a request wedged the server and
        // the page loaded no swatches at all.
        use std::io::Read as _;
        use std::io::Write as _;
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let policy = Policy::new(port, true);
        std::thread::spawn(move || {
            for stream in listener.incoming().take(5).flatten() {
                let policy = policy.clone();
                std::thread::spawn(move || {
                    let _ = serve(stream, &policy);
                });
            }
        });

        // An idle socket, opened first and never written to, exactly like a
        // browser pre-connect.
        let _idle = TcpStream::connect(("127.0.0.1", port)).expect("idle connect");

        for _ in 0..3 {
            let mut client = TcpStream::connect(("127.0.0.1", port)).expect("connect");
            client
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("timeout");
            client
                .write_all(
                    format!("GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes(),
                )
                .expect("write");
            let mut response = Vec::new();
            client.read_to_end(&mut response).expect("read");
            let head = String::from_utf8_lossy(&response);
            assert!(
                head.starts_with("HTTP/1.1 200"),
                "got: {}",
                &head[..40.min(head.len())]
            );
        }
    }

    #[test]
    fn an_empty_connection_is_not_an_error() {
        // read_line returning 0 means the peer closed without speaking.
        assert!(parse_request_line("").is_none());
    }

    #[test]
    fn request_line_splits_path_from_query() {
        let (method, path, query) =
            parse_request_line("GET /api/backdrop?palette=jwst&w=10 HTTP/1.1\r\n").expect("parsed");
        assert_eq!(method, "GET");
        assert_eq!(path, "/api/backdrop");
        assert_eq!(query, "palette=jwst&w=10");
    }

    #[test]
    fn request_line_without_a_query_is_still_valid() {
        let (_, path, query) = parse_request_line("GET / HTTP/1.1\r\n").expect("parsed");
        assert_eq!(path, "/");
        assert_eq!(query, "");
    }

    #[test]
    fn garbage_request_line_is_rejected() {
        assert!(parse_request_line("").is_none());
        assert!(parse_request_line("GET\r\n").is_none());
    }

    #[test]
    fn header_lookup_ignores_case_and_whitespace() {
        assert_eq!(
            header_value("Content-Length: 42\r\n", "content-length"),
            Some("42")
        );
        assert_eq!(
            header_value("content-length:7\r\n", "content-length"),
            Some("7")
        );
        assert_eq!(header_value("Host: x\r\n", "content-length"), None);
    }

    #[test]
    fn query_values_are_percent_decoded() {
        assert_eq!(
            query_get("scene=deep%2Dfield", "scene").as_deref(),
            Some("deep-field")
        );
        assert_eq!(query_get("a=1&b=2", "b").as_deref(), Some("2"));
        assert_eq!(
            query_get("a=&b=2", "a"),
            None,
            "empty value reads as absent"
        );
        assert_eq!(query_get("a=1", "missing"), None);
    }

    #[test]
    fn sizes_are_clamped_so_a_query_string_cannot_ask_for_a_huge_render() {
        assert_eq!(size_param("w=999999", "w", 320), MAX_SIZE);
        assert_eq!(size_param("w=1", "w", 320), MIN_SIZE);
        assert_eq!(size_param("w=not-a-number", "w", 320), 320);
        assert_eq!(size_param("", "w", 320), 320);
        assert_eq!(size_param("w=640", "w", 320), 640);
    }

    #[test]
    fn unknown_paths_and_methods_are_refused() {
        assert_eq!(route("GET", "/nope", "", b"").status, 404);
        assert_eq!(route("DELETE", "/api/config", "", b"").status, 405);
    }

    #[test]
    fn the_page_is_served_at_the_root() {
        let response = route("GET", "/", "", b"");
        assert_eq!(response.status, 200);
        assert_eq!(response.content_type, "text/html; charset=utf-8");
        assert!(!response.body.is_empty());
    }

    #[test]
    fn backdrop_endpoint_returns_a_png() {
        let bytes = backdrop_png("palette=orion-emission&seed=3&w=32&h=24").expect("png");
        assert_eq!(&bytes[0..8], b"\x89PNG\r\n\x1a\n");
        let decoded = image::load_from_memory(&bytes).expect("decodes");
        assert_eq!(decoded.width(), 32);
        assert_eq!(decoded.height(), 24);
    }

    #[test]
    fn backdrop_endpoint_honors_the_palette() {
        let a = backdrop_png("palette=ember-glow&seed=3&w=24&h=18").expect("png");
        let b = backdrop_png("palette=aurora-teal&seed=3&w=24&h=18").expect("png");
        assert_ne!(a, b);
    }

    #[test]
    fn a_motif_is_ignored_on_a_non_pattern_palette() {
        let style = style_from_query("palette=orion-emission&motif=plaid&seed=1");
        assert_eq!(style.motif, None);
        let woven = style_from_query("palette=tartan-moss&motif=plaid&seed=1");
        assert_eq!(woven.motif, polish::motif_from_name("plaid"));
    }

    #[test]
    fn posting_an_unknown_motif_is_refused() {
        let err = save_body(br#"{"motifs":["paisley"]}"#).expect_err("rejected");
        assert!(err.contains("paisley"), "{err}");
    }

    #[test]
    fn a_scene_is_ignored_on_a_gradient_palette() {
        // Matches the CLI and config behavior: scenes are space-only.
        let style = style_from_query("palette=ember-glow&scene=jwst&seed=1");
        assert_eq!(style.scene, None);
        let space = style_from_query("palette=orion-emission&scene=jwst&seed=1");
        assert_eq!(space.scene, polish::scene_from_name("jwst"));
    }

    #[test]
    fn posting_an_unknown_name_is_refused_before_it_reaches_the_config() {
        let err = save_body(br#"{"palettes":["hotdog-stand"]}"#).expect_err("rejected");
        assert!(err.contains("hotdog-stand"), "{err}");
        let err = save_body(br#"{"scene":"not-a-scene"}"#).expect_err("rejected");
        assert!(err.contains("not-a-scene"), "{err}");
        let err = save_body(b"not json").expect_err("rejected");
        assert!(err.contains("invalid preferences"), "{err}");
    }

    #[test]
    fn state_reports_the_menu_the_page_needs() {
        let value = state_value();
        assert_eq!(
            value["options"]["palettes"]
                .as_array()
                .expect("palettes")
                .len(),
            polish::palette_names().len()
        );
        assert_eq!(
            value["options"]["scenes"].as_array().expect("scenes").len(),
            polish::scene_names().len()
        );
        assert!(value["configPath"].is_string());
    }

    #[test]
    fn a_terrain_is_ignored_on_a_non_terrain_palette() {
        let style = style_from_query("palette=ember-glow&terrain=dunes&seed=1");
        assert_eq!(style.terrain, None);
        let terrain = style_from_query("palette=dunes&terrain=mesa&seed=1");
        assert_eq!(terrain.terrain, polish::terrain_from_name("mesa"));
    }

    #[test]
    fn posting_an_unknown_terrain_is_refused() {
        let err = save_body(br#"{"terrains":["butte"]}"#).expect_err("rejected");
        assert!(err.contains("butte"), "{err}");
    }

    #[test]
    fn state_reports_the_terrain_menu() {
        let value = state_value();
        assert_eq!(
            value["options"]["terrains"]
                .as_array()
                .expect("terrains")
                .len(),
            polish::terrain_names().len()
        );
    }

    #[test]
    fn state_reports_the_sky_menu_and_both_palette_kinds() {
        let value = state_value();
        assert_eq!(
            value["options"]["skies"].as_array().expect("skies").len(),
            polish::sky_names().len()
        );
        let kinds: Vec<&str> = value["options"]["palettes"]
            .as_array()
            .expect("palettes")
            .iter()
            .filter_map(|palette| palette["kind"].as_str())
            .collect();
        // The page groups palettes by this field; without both kinds it has no
        // sky or terrain grid to build.
        assert!(kinds.contains(&"sky"), "no sky palettes in options");
        assert!(kinds.contains(&"terrain"), "no terrain palettes in options");
    }

    #[test]
    fn a_sky_is_ignored_on_a_non_sky_palette() {
        let style = style_from_query("palette=ember-glow&sky=storm&seed=1");
        assert_eq!(style.sky, None);
        let sky = style_from_query("palette=blue-hour&sky=storm&seed=1");
        assert_eq!(sky.sky, polish::sky_from_name("storm"));
    }

    #[test]
    fn sky_and_terrain_backdrops_honor_their_kind() {
        let storm = backdrop_png("palette=supercell&sky=storm&seed=3&w=24&h=18").expect("png");
        let aurora = backdrop_png("palette=supercell&sky=aurora&seed=3&w=24&h=18").expect("png");
        assert_ne!(storm, aurora);
        let dunes = backdrop_png("palette=mesa&terrain=dunes&seed=3&w=24&h=18").expect("png");
        let glacier = backdrop_png("palette=mesa&terrain=glacier&seed=3&w=24&h=18").expect("png");
        assert_ne!(dunes, glacier);
    }

    #[test]
    fn sky_and_terrain_prefs_round_trip_through_the_config_file() {
        // What the page posts: pools in random mode, pins in pinned mode.
        let body = br#"{"mode":"random","palettes":["blue-hour","mesa"],
            "skies":["storm","aurora"],"terrains":["dunes","glacier"],
            "sky":"bolt","terrain":"mesa"}"#;
        let prefs = parse_prefs(body).expect("valid");
        assert_eq!(prefs.skies, ["storm", "aurora"]);
        assert_eq!(prefs.terrains, ["dunes", "glacier"]);
        assert_eq!(prefs.sky.as_deref(), Some("bolt"));
        assert_eq!(prefs.terrain.as_deref(), Some("mesa"));

        let dir = std::env::temp_dir().join(format!("cloche-studio-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("config.json");
        let stored = config::ClocheConfig { polish: prefs };
        config::save_to(&path, &stored).expect("saved");
        let (loaded, warnings) = config::load_from(&path);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(loaded, stored);
    }

    #[test]
    fn unknown_sky_and_terrain_pins_are_refused() {
        let err = parse_prefs(br#"{"sky":"hail"}"#).expect_err("rejected");
        assert!(err.contains("hail"), "{err}");
        let err = parse_prefs(br#"{"terrain":"tundra"}"#).expect_err("rejected");
        assert!(err.contains("tundra"), "{err}");
    }

    #[test]
    fn the_page_builds_a_grid_for_every_second_axis() {
        // The page is a static string, so assert the wiring it needs exists:
        // a palette grid and a kind grid for sky and terrain, each with the
        // bulk buttons and a pool count.
        for id in [
            "gridSky",
            "gridTerrain",
            "gridSkyKind",
            "gridTerrainKind",
            "skyCount",
            "terCount",
            "focusSky",
            "focusTerrain",
            "roSky",
            "roTerrain",
        ] {
            assert!(PAGE.contains(&format!("id=\"{id}\"")), "missing #{id}");
        }
        for bulk in ["sky-all", "sky-none", "ter-all", "ter-none"] {
            assert!(
                PAGE.contains(&format!("data-bulk=\"{bulk}\"")),
                "missing {bulk}"
            );
        }
        assert!(PAGE.contains("flags: \"--skies\""));
        assert!(PAGE.contains("flags: \"--terrains\""));
    }

    #[test]
    fn client_disconnect_write_errors_are_quiet() {
        // Regression for #40: abandoned clients during PNG writes used to spam
        // `studio: write response: Broken pipe` into stderr/journal.
        let broken = std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe");
        assert!(
            write_response_error(broken).is_ok(),
            "BrokenPipe must take the quiet path"
        );
        let reset = std::io::Error::new(std::io::ErrorKind::ConnectionReset, "reset");
        assert!(
            write_response_error(reset).is_ok(),
            "ConnectionReset must take the quiet path"
        );
    }

    #[test]
    fn unrelated_write_errors_are_still_surfaced() {
        let err = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied");
        let msg = write_response_error(err).expect_err("other write failures must surface");
        assert!(
            msg.contains("write response"),
            "must keep the write-response prefix for real failures: {msg}"
        );
        assert!(
            msg.contains("denied") || msg.to_lowercase().contains("permission"),
            "must still include the underlying error: {msg}"
        );
    }

    #[test]
    fn idle_rotation_cannot_invoke_hero_fetch_or_render() {
        // Regression for #39: the idle timer used to call paintHero() every
        // 3.2s (`setInterval(() => { ... paintHero(); rollCaption(); }, 3200)`),
        // which reassigned img.src to /api/backdrop or /api/card and forced a
        // full server-side re-render forever while a tab stayed open.
        let idle = js_function_body(PAGE, "idleTick")
            .expect("studio page must define idleTick for the rotation timer");
        assert!(
            !idle.contains("paintHero"),
            "idleTick must not call paintHero (would re-fetch hero PNG):\n{idle}"
        );
        assert!(
            !idle.contains("heroSrc") && !idle.contains("/api/"),
            "idleTick must not build or assign hero URLs:\n{idle}"
        );
        assert!(
            !idle.contains(".src"),
            "idleTick must not change an image src:\n{idle}"
        );
        assert!(
            idle.contains("rollCaption"),
            "idleTick should keep caption motion via rollCaption:\n{idle}"
        );
        assert!(
            idle.contains("document.hidden"),
            "idleTick must pause while the tab is hidden:\n{idle}"
        );
        assert!(
            PAGE.contains("prefers-reduced-motion"),
            "page must honor prefers-reduced-motion for idle motion"
        );
        assert!(
            PAGE.contains("setInterval(idleTick"),
            "idle timer must call idleTick, not an inline paintHero body"
        );
        assert!(
            !PAGE.contains("paintHero(); rollCaption()"),
            "old setInterval body must not call paintHero then rollCaption"
        );
    }

    /// Brace-matched body of `function name(...) { ... }` in embedded JS.
    fn js_function_body<'a>(source: &'a str, name: &str) -> Option<&'a str> {
        let marker = format!("function {name}");
        let start = source.find(&marker)?;
        let after = &source[start..];
        let open = after.find('{')?;
        let bytes = after.as_bytes();
        let mut depth = 0usize;
        for (i, &b) in bytes.iter().enumerate().skip(open) {
            match b {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(&after[open..=i]);
                    }
                }
                _ => {}
            }
        }
        None
    }

    // --- request checks ---------------------------------------------------

    /// Send `raw` to a one-connection studio and return what it answered.
    fn exchange(policy_loopback: bool, raw: &str) -> String {
        use std::io::Read as _;
        use std::io::Write as _;
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let policy = Policy::new(port, policy_loopback);
        // `{port}` in the request stands for the port this server got.
        let raw = raw.replace("{port}", &port.to_string());
        let server = std::thread::spawn(move || {
            if let Some(stream) = listener.incoming().flatten().next() {
                let _ = serve(stream, &policy);
            }
        });
        let mut client = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        let _ = client.write_all(raw.as_bytes());
        let mut response = Vec::new();
        let _ = client.read_to_end(&mut response);
        let _ = server.join();
        String::from_utf8_lossy(&response).into_owned()
    }

    fn status_line(response: &str) -> &str {
        response.lines().next().unwrap_or("")
    }

    fn head(host: Option<&str>, origin: Option<&str>, content_type: Option<&str>) -> Head {
        Head {
            content_length: 0,
            host: host.map(str::to_string),
            origin: origin.map(str::to_string),
            content_type: content_type.map(str::to_string),
        }
    }

    fn loopback_policy() -> Policy {
        Policy::new(4317, true)
    }

    #[test]
    fn a_foreign_host_gets_403() {
        let response = exchange(
            true,
            "GET /api/state HTTP/1.1\r\nHost: evil.example:{port}\r\n\r\n",
        );
        assert!(status_line(&response).contains("403"), "{response}");
        // A rebound name that happens to use the right port is still foreign.
        let response = exchange(true, "GET / HTTP/1.1\r\nHost: rebind.example\r\n\r\n");
        assert!(status_line(&response).contains("403"), "{response}");
        let response = exchange(true, "GET / HTTP/1.1\r\n\r\n");
        assert!(status_line(&response).contains("403"), "{response}");
    }

    #[test]
    fn a_foreign_origin_gets_403() {
        let policy = loopback_policy();
        let foreign = head(
            Some("127.0.0.1:4317"),
            Some("http://evil.example"),
            Some("application/json"),
        );
        assert_eq!(
            check_request("GET", &foreign, &policy).expect("403").status,
            403
        );
        assert_eq!(
            check_request("POST", &foreign, &policy)
                .expect("403")
                .status,
            403
        );
        let null_origin = head(Some("127.0.0.1:4317"), Some("null"), None);
        assert_eq!(
            check_request("GET", &null_origin, &policy)
                .expect("403")
                .status,
            403
        );
        let response = exchange(
            true,
            "GET /api/state HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://evil.example\r\n\r\n",
        );
        assert!(status_line(&response).contains("403"), "{response}");
    }

    #[test]
    fn a_text_plain_post_gets_403() {
        let policy = loopback_policy();
        let plain = head(
            Some("127.0.0.1:4317"),
            Some("http://127.0.0.1:4317"),
            Some("text/plain"),
        );
        assert_eq!(
            check_request("POST", &plain, &policy).expect("403").status,
            403
        );
        let missing = head(Some("127.0.0.1:4317"), Some("http://127.0.0.1:4317"), None);
        assert_eq!(
            check_request("POST", &missing, &policy)
                .expect("403")
                .status,
            403
        );
        let form = head(
            Some("127.0.0.1:4317"),
            Some("http://127.0.0.1:4317"),
            Some("application/x-www-form-urlencoded"),
        );
        assert_eq!(
            check_request("POST", &form, &policy).expect("403").status,
            403
        );
        // A cross-site POST with no Origin at all is refused too.
        let no_origin = head(Some("127.0.0.1:4317"), None, Some("application/json"));
        assert_eq!(
            check_request("POST", &no_origin, &policy)
                .expect("403")
                .status,
            403
        );
    }

    #[test]
    fn the_page_own_requests_pass_the_checks() {
        let policy = loopback_policy();
        for host in [
            "127.0.0.1:4317",
            "localhost:4317",
            "LOCALHOST:4317",
            "[::1]:4317",
        ] {
            let get = head(Some(host), None, None);
            assert!(check_request("GET", &get, &policy).is_none(), "{host}");
            let origin = format!("http://{host}");
            let post = head(
                Some(host),
                Some(&origin),
                Some("application/json; charset=utf-8"),
            );
            assert!(check_request("POST", &post, &policy).is_none(), "{host}");
        }
        // Wrong port on an otherwise loopback name is not this server.
        let other_port = head(Some("localhost:9999"), None, None);
        assert!(check_request("GET", &other_port, &policy).is_some());
    }

    #[test]
    fn a_remote_bind_still_ties_origin_to_host() {
        let policy = Policy::new(4317, false);
        let get = head(Some("192.168.1.20:4317"), None, None);
        assert!(check_request("GET", &get, &policy).is_none());
        let same = head(
            Some("192.168.1.20:4317"),
            Some("http://192.168.1.20:4317"),
            Some("application/json"),
        );
        assert!(check_request("POST", &same, &policy).is_none());
        let foreign = head(
            Some("192.168.1.20:4317"),
            Some("http://evil.example"),
            Some("application/json"),
        );
        assert!(check_request("POST", &foreign, &policy).is_some());
    }

    #[test]
    fn a_non_loopback_host_needs_allow_remote() {
        for host in ["0.0.0.0", "192.168.1.20", "::", "studio.example"] {
            let err = bind_is_loopback(host, false).expect_err(host);
            assert!(err.contains("--allow-remote"), "{err}");
            assert_eq!(bind_is_loopback(host, true), Ok(false), "{host}");
        }
        for host in ["127.0.0.1", "127.0.0.2", "::1", "[::1]", "localhost"] {
            assert_eq!(bind_is_loopback(host, false), Ok(true), "{host}");
        }
        let args = StudioArgs {
            port: 0,
            host: "0.0.0.0".to_string(),
            allow_remote: false,
            print_url: true,
        };
        let err = run(args).expect_err("must refuse before binding");
        assert!(err.to_string().contains("--allow-remote"));
    }

    #[test]
    fn a_20_kib_header_line_gets_431() {
        let raw = format!(
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{{port}}\r\nX-Long: {}\r\n\r\n",
            "a".repeat(20 * 1024)
        );
        let response = exchange(true, &raw);
        assert!(status_line(&response).contains("431"), "{response}");
    }

    #[test]
    fn a_request_line_with_no_newline_is_cut_off_at_the_cap() {
        use std::io::Write as _;
        // No newline anywhere: without a bounded read this would buffer until
        // the 10 s timeout. The write half closes so the test never waits.
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let policy = Policy::new(port, true);
        let server = std::thread::spawn(move || {
            let stream = listener.incoming().flatten().next().expect("conn");
            let started = std::time::Instant::now();
            let _ = serve(stream, &policy);
            started.elapsed()
        });
        let mut client = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let _ = client.write_all(&vec![b'a'; 20 * 1024]);
        let elapsed = server.join().expect("server");
        assert!(elapsed < Duration::from_secs(5), "took {elapsed:?}");
    }

    #[test]
    fn idle_sockets_cannot_push_handlers_past_the_cap() {
        use std::io::Read as _;
        const CAP: usize = 4;
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let policy = Policy::new(port, true);
        let active = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&active);
        let server = std::thread::spawn(move || {
            let mut peak = 0;
            for stream in listener.incoming().take(100).flatten() {
                dispatch(stream, &policy, &active, CAP);
                peak = peak.max(active.load(Ordering::SeqCst));
            }
            peak
        });
        // 100 sockets that connect and never speak, held open.
        let mut clients: Vec<TcpStream> = (0..100)
            .map(|_| TcpStream::connect(("127.0.0.1", port)).expect("connect"))
            .collect();
        let peak = server.join().expect("server");
        assert!(peak <= CAP, "peak {peak} over cap {CAP}");
        assert_eq!(observed.load(Ordering::SeqCst), CAP);
        // The overflow was told so, not left hanging.
        let late = clients.last_mut().expect("client");
        late.set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        let mut answer = Vec::new();
        let _ = late.read_to_end(&mut answer);
        assert!(
            String::from_utf8_lossy(&answer).starts_with("HTTP/1.1 503"),
            "{}",
            String::from_utf8_lossy(&answer)
        );
    }

    #[test]
    fn backdrop_renders_are_capped_in_pixels() {
        assert_eq!(fit_pixels(880, 610), (880, 610));
        let (w, h) = fit_pixels(2048, 2048);
        assert!(u64::from(w) * u64::from(h) <= MAX_PIXELS);
        let (w, h) = fit_pixels(2048, 1024);
        assert!(u64::from(w) * u64::from(h) <= MAX_PIXELS);
        assert!(w > h, "keeps the shape");
        assert!(fit_pixels(2048, 8).0 >= MIN_SIZE);
    }

    #[test]
    fn hosts_must_be_an_ip_literal_or_localhost_on_this_port() {
        let loopback = Policy::new(4317, true);
        for host in [
            "127.0.0.1:4317",
            "127.0.0.2:4317",
            "localhost:4317",
            "[::1]:4317",
        ] {
            assert!(host_allowed(host, &loopback), "{host}");
        }
        for host in [
            "evil.example:4317",
            "127.0.0.1.evil.example:4317",
            "localhost.:4317",
            "127.0.0.1",
            "127.0.0.1:9999",
            "192.168.1.20:4317",
            "[::ffff:192.168.1.20]:4317",
            "[::1",
            "",
        ] {
            assert!(!host_allowed(host, &loopback), "{host}");
        }
        // A remote bind takes any IP literal, but still no DNS names, so a
        // rebinding page cannot reach it under a name it controls.
        let remote = Policy::new(4317, false);
        assert!(host_allowed("192.168.1.20:4317", &remote));
        assert!(host_allowed("[fe80::1]:4317", &remote));
        assert!(!host_allowed("rebind.example:4317", &remote));
        assert!(!host_allowed("lan-name.example:4317", &remote));
        // Port 80 is left out of `Host` by browsers.
        assert!(host_allowed("127.0.0.1", &Policy::new(80, true)));
    }

    #[test]
    fn a_slow_trickle_cannot_hold_a_handler_past_the_deadline() {
        use std::io::Write as _;
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let mut policy = Policy::new(port, true);
        policy.read_deadline = Duration::from_millis(800);
        let server = std::thread::spawn(move || {
            let stream = listener.incoming().flatten().next().expect("conn");
            let started = std::time::Instant::now();
            let _ = serve(stream, &policy);
            started.elapsed()
        });
        let mut client = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        // One byte at a time, each well inside the per-read timeout, and never
        // finishing the request line.
        let trickle = std::thread::spawn(move || {
            for _ in 0..40 {
                if client.write_all(b"G").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        });
        let elapsed = server.join().expect("server");
        assert!(elapsed < Duration::from_secs(4), "took {elapsed:?}");
        let _ = trickle.join();
    }
}
