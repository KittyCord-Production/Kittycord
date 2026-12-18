use crate::core::{Image, Kind};
use serde_json::{Value, json};
use std::io::{BufRead, Write};

pub fn run(image_path: Option<String>) {
    let mut image = image_path.and_then(|p| match Image::load(&p) {
        Ok(i) => Some(i),
        Err(e) => {
            eprintln!("kittycord-devkit mcp: {e}");
            None
        }
    });
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = req.get("id").cloned();
        let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let reply = match method {
            "initialize" => Some(json!({
                "protocolVersion": "2024-11-05",
                "serverInfo": {"name": "kittycord-devkit", "version": "0.1.0"},
                "capabilities": {"tools": {}}
            })),
            "tools/list" => Some(json!({"tools": tool_list()})),
            "tools/call" => Some(call(&mut image, req.get("params"))),
            _ => None,
        };
        // Notifications (no id) get no response.
        let Some(id) = id else { continue };
        let msg = match reply {
            Some(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            None => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "method not found"}}),
        };
        let _ = writeln!(stdout, "{msg}");
        let _ = stdout.flush();
    }
}

fn tool_list() -> Value {
    let addr = json!({"type": "string", "description": "VA, hex (0x...) or decimal"});
    json!([
        {"name": "load", "description": "Load a PE image for analysis",
         "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}},
        {"name": "search_strings", "description": "Search extracted strings by substring (case-insensitive)",
         "inputSchema": {"type": "object", "properties": {
            "query": {"type": "string"}, "min_len": {"type": "integer"},
            "utf16": {"type": "boolean"}, "data_only": {"type": "boolean", "description": "skip .text code (default true)"},
            "limit": {"type": "integer"}}}},
        {"name": "find", "description": "Find a byte signature in .text; ?? wildcards a byte",
         "inputSchema": {"type": "object", "properties": {"pattern": {"type": "string"}}, "required": ["pattern"]}},
        {"name": "make_sig", "description": "Build a masked signature over len bytes from a VA",
         "inputSchema": {"type": "object", "properties": {"va": addr, "len": {"type": "integer"}}, "required": ["va", "len"]}},
        {"name": "xrefs", "description": "rip-relative lea/mov references to a VA",
         "inputSchema": {"type": "object", "properties": {"va": addr, "limit": {"type": "integer"}}, "required": ["va"]}},
        {"name": "disasm", "description": "Disassemble count instructions from a VA",
         "inputSchema": {"type": "object", "properties": {"va": addr, "count": {"type": "integer"}}, "required": ["va"]}}
    ])
}

fn call(image: &mut Option<Image>, params: Option<&Value>) -> Value {
    let Some(params) = params else {
        return err("missing params");
    };
    let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or(json!({}));

    if name == "load" {
        let Some(path) = args.get("path").and_then(|p| p.as_str()) else {
            return err("missing path");
        };
        return match Image::load(path) {
            Ok(i) => {
                let secs: Vec<String> = i
                    .sections
                    .iter()
                    .map(|s| format!("{:<8} va {:#x} size {:#x}", s.name, s.va, s.rsize))
                    .collect();
                let out = format!("loaded {}\nimage base {:#x}\n{}", i.path, i.image_base, secs.join("\n"));
                *image = Some(i);
                text(&out)
            }
            Err(e) => err(&e),
        };
    }

    let Some(img) = image.as_ref() else {
        return err("no image loaded; call load first or pass --image");
    };

    match name {
        "search_strings" => {
            let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
            let min_len = args.get("min_len").and_then(|v| v.as_u64()).unwrap_or(6) as usize;
            let utf16 = args.get("utf16").and_then(|v| v.as_bool()).unwrap_or(false);
            let data_only = args.get("data_only").and_then(|v| v.as_bool()).unwrap_or(true);
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize;
            let mut lines = Vec::new();
            for h in img.strings(min_len, utf16, data_only) {
                if q.is_empty() || h.text.to_lowercase().contains(&q) {
                    let va = h.va.map(|v| format!("{v:#x}")).unwrap_or_else(|| "-".into());
                    let k = if h.kind == Kind::Utf16 { "w" } else { "a" };
                    lines.push(format!("va {va} off {:#x} {k}  {}", h.off, h.text));
                    if lines.len() >= limit {
                        break;
                    }
                }
            }
            text(&format!("{} hit(s)\n{}", lines.len(), lines.join("\n")))
        }
        "find" => {
            let Some(pat) = args.get("pattern").and_then(|v| v.as_str()) else {
                return err("missing pattern");
            };
            match img.find_sig(pat) {
                Ok(hits) => {
                    let shown: Vec<String> = hits.iter().take(50).map(|v| format!("{v:#x}")).collect();
                    text(&format!("{} match(es)\n{}", hits.len(), shown.join("\n")))
                }
                Err(e) => err(&e),
            }
        }
        "make_sig" => {
            let Some(va) = args.get("va").and_then(parse_u64) else {
                return err("bad va");
            };
            let len = args.get("len").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if len == 0 {
                return err("len must be > 0");
            }
            match img.make_sig(va, len) {
                Ok(sig) => text(&format!("matches {}\n{}\n\n{}", sig.matches, sig.ida(), sig.rust())),
                Err(e) => err(&e),
            }
        }
        "xrefs" => {
            let Some(va) = args.get("va").and_then(parse_u64) else {
                return err("bad va");
            };
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(100) as usize;
            let hits = img.lea_refs(va);
            let shown: Vec<String> = hits.iter().take(limit).map(|v| format!("{v:#x}")).collect();
            text(&format!("{} ref(s)\n{}", hits.len(), shown.join("\n")))
        }
        "disasm" => {
            let Some(va) = args.get("va").and_then(parse_u64) else {
                return err("bad va");
            };
            let count = args.get("count").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
            match img.disasm(va, count) {
                Ok(s) => text(&s),
                Err(e) => err(&e),
            }
        }
        _ => err("unknown tool"),
    }
}

fn parse_u64(v: &Value) -> Option<u64> {
    if let Some(n) = v.as_u64() {
        return Some(n);
    }
    let s = v.as_str()?.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        s.parse().ok().or_else(|| u64::from_str_radix(s, 16).ok())
    }
}

fn text(s: &str) -> Value {
    json!({"content": [{"type": "text", "text": s}]})
}

fn err(s: &str) -> Value {
    json!({"content": [{"type": "text", "text": s}], "isError": true})
}
