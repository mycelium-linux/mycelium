//! vfs.myc raw byte route.
//!
//! Serves ONLY explicitly published VFS objects listed in an allowlist file
//! (one `path<TAB>local-file<TAB>cid` per line). Deny-by-default: anything
//! not listed is 404. This is not a general VFS HTTP export; publishing a
//! path here is the ACL decision (ACL before retrieval).
//!
//! Auth model: the service binds loopback and is reached through the
//! mycelium frontdoor (`vfs.myc`), which is only resolvable/reachable on
//! enrolled nodes and terminates TLS with the fleet client CA. Cross-origin
//! browser fetch (Canvas page, chat webview on an enrolled surface) is
//! enabled with CORS for the allowlisted bytes only.
//!
//! Routes:
//!   GET|HEAD /raw/<published-path>   Cache-Control: no-cache, ETag: "<cid>"
//!   GET|HEAD /cid/<cid>              Cache-Control: immutable (CID-pinned)
//!   OPTIONS  *                       CORS preflight
//!
//! Env: VFS_RAW_LISTEN (default 127.0.0.1:48910),
//!      VFS_RAW_ALLOWLIST (required path to allowlist file)

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;

#[derive(Clone)]
struct Entry {
    path: String,
    file: PathBuf,
    cid: String,
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "wasm" => "application/wasm",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "html" => "text/html",
        "css" => "text/css",
        "soil" | "txt" | "md" => "text/plain; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

fn load_allowlist(file: &str) -> Result<Vec<Entry>, String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("allowlist {file}: {e}"))?;
    let mut entries = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split('\t');
        let (Some(path), Some(local), Some(cid)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(format!("allowlist line not path<TAB>file<TAB>cid: {line}"));
        };
        if path.contains("..") || path.starts_with('/') {
            return Err(format!("allowlist path must be relative, no ..: {path}"));
        }
        entries.push(Entry {
            path: path.to_owned(),
            file: PathBuf::from(local),
            cid: cid.to_owned(),
        });
    }
    Ok(entries)
}

fn respond(stream: &mut TcpStream, status: &str, headers: &[(&str, &str)], body: &[u8], head: bool) {
    let mut out = format!("HTTP/1.1 {status}\r\n");
    out.push_str("Access-Control-Allow-Origin: *\r\n");
    out.push_str("Access-Control-Allow-Methods: GET, HEAD, OPTIONS\r\n");
    out.push_str("Access-Control-Allow-Headers: *\r\n");
    out.push_str("Access-Control-Expose-Headers: ETag, Content-Type, Content-Length\r\n");
    for (k, v) in headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str(&format!("Content-Length: {}\r\nConnection: close\r\n\r\n", body.len()));
    let _ = stream.write_all(out.as_bytes());
    if !head {
        let _ = stream.write_all(body);
    }
}

fn handle(mut stream: TcpStream, by_path: &HashMap<String, Entry>, by_cid: &HashMap<String, Entry>) {
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
    // Drain headers (bounded).
    let mut total = 0usize;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(n) => {
                total += n;
                if line == "\r\n" || line == "\n" || total > 65536 {
                    break;
                }
            }
            Err(_) => return,
        }
    }
    let mut parts = request_line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else {
        respond(&mut stream, "400 Bad Request", &[], b"bad request", false);
        return;
    };
    let path = target.split('?').next().unwrap_or("/");
    let decoded = percent_decode(path);
    if method == "OPTIONS" {
        respond(&mut stream, "204 No Content", &[("Access-Control-Max-Age", "86400")], &[], false);
        return;
    }
    if method != "GET" && method != "HEAD" {
        respond(&mut stream, "405 Method Not Allowed", &[("Allow", "GET, HEAD, OPTIONS")], b"method not allowed", false);
        return;
    }
    let head = method == "HEAD";
    let (entry, immutable) = if let Some(rest) = decoded.strip_prefix("/raw/") {
        (by_path.get(rest), false)
    } else if let Some(rest) = decoded.strip_prefix("/cid/") {
        (by_cid.get(rest), true)
    } else {
        (None, false)
    };
    let Some(entry) = entry else {
        respond(&mut stream, "404 Not Found", &[("Content-Type", "text/plain")], b"not published", head);
        return;
    };
    match std::fs::read(&entry.file) {
        Ok(bytes) => {
            let etag = format!("\"{}\"", entry.cid);
            let cache = if immutable {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            };
            respond(
                &mut stream,
                "200 OK",
                &[
                    ("Content-Type", content_type(&entry.path)),
                    ("ETag", &etag),
                    ("Cache-Control", cache),
                    ("X-VFS-CID", &entry.cid),
                ],
                &bytes,
                head,
            );
        }
        Err(_) => respond(&mut stream, "502 Bad Gateway", &[], b"published object unavailable", head),
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn main() {
    let listen = std::env::var("VFS_RAW_LISTEN").unwrap_or_else(|_| "127.0.0.1:48910".into());
    let allowlist = std::env::var("VFS_RAW_ALLOWLIST").unwrap_or_else(|_| {
        eprintln!("VFS_RAW_ALLOWLIST is required");
        std::process::exit(2);
    });
    let entries = load_allowlist(&allowlist).unwrap_or_else(|e| {
        eprintln!("mycelium-vfs-raw: {e}");
        std::process::exit(2);
    });
    let by_path: HashMap<String, Entry> =
        entries.iter().map(|e| (e.path.clone(), e.clone())).collect();
    let by_cid: HashMap<String, Entry> =
        entries.iter().map(|e| (e.cid.clone(), e.clone())).collect();
    let listener = TcpListener::bind(&listen).unwrap_or_else(|e| {
        eprintln!("mycelium-vfs-raw: bind {listen}: {e}");
        std::process::exit(2);
    });
    eprintln!("mycelium-vfs-raw: {listen}, {} published object(s)", entries.len());
    for stream in listener.incoming() {
        if let Ok(stream) = stream {
            let by_path = by_path.clone();
            let by_cid = by_cid.clone();
            std::thread::spawn(move || handle(stream, &by_path, &by_cid));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_types() {
        assert_eq!(content_type("a/b.wasm"), "application/wasm");
        assert_eq!(content_type("glue.js"), "text/javascript");
        assert_eq!(content_type("prelude.soil"), "text/plain; charset=utf-8");
        assert_eq!(content_type("x.bin"), "application/octet-stream");
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("/raw/a%20b.wasm"), "/raw/a b.wasm");
        assert_eq!(percent_decode("/cid/blake3%3Aabc"), "/cid/blake3:abc");
    }
}
