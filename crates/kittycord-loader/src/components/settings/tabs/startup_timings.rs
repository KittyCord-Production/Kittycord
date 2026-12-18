use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::components::gpui::{Div, Gpui, SharedString};
use crate::plugin_api::notifications;
use crate::plugins;

const SURFACE: [f32; 4] = [0.65, 0.08, 0.52, 0.05];
const TRACK: [f32; 4] = [0.65, 0.08, 0.52, 0.16];
const TEXT: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const MUTED: [f32; 4] = [0.0, 0.0, 0.86, 1.0];
const BAR: [f32; 4] = [0.653, 0.86, 0.65, 0.85];
const SECONDARY: u8 = 1;
const SMALL: u8 = 1;
const CENTER: u8 = 4;

struct Row {
    start: String,
    interval: String,
    delta: String,
    name: String,
    offset: f32,
    fraction: f32,
}

type Report = Arc<(String, Vec<Row>)>;

static REPORT: Mutex<Option<Report>> = Mutex::new(None);

#[cfg(windows)]
pub(crate) fn enable_capture() {
    // Phoenix's default filter already includes startup. Keep any explicit startup directive.
    let filter = ["DISCORD_DESKTOP_LOG", "RUST_LOG"]
        .into_iter()
        .find_map(|key| std::env::var(key).ok().filter(|value| !value.trim().is_empty()));
    if let Some(filter) = filter {
        let has_startup = filter.split(',').any(|directive| {
            directive
                .split('=')
                .next()
                .is_some_and(|target| target.trim() == "startup")
        });
        if !has_startup {
            // SAFETY: Windows only, where the environment may change while other threads read it.
            unsafe { std::env::set_var("DISCORD_DESKTOP_LOG", format!("{filter},startup=info")) };
        }
    }
}

fn refresh() {
    *REPORT.lock().unwrap_or_else(|err| err.into_inner()) = None;
}

fn copy_timings() {
    let snapshot = REPORT.lock().unwrap_or_else(|err| err.into_inner()).clone();
    let Some(report) = snapshot else {
        notifications::show("No startup timings available to copy.");
        return;
    };
    let (summary, rows) = &*report;
    if rows.is_empty() {
        notifications::show("No startup timings available to copy.");
        return;
    }
    let mut out = String::new();
    let _ = writeln!(out, "Kittycord Startup Timings — {summary}");
    let _ = writeln!(out, "{:<10} {:<11} {:<9} Event", "Start", "Interval", "Delta");
    for row in rows {
        let _ = writeln!(
            out,
            "{:<10} {:<11} {:<9} {}",
            row.start, row.interval, row.delta, row.name
        );
    }
    std::thread::spawn(move || {
        let ok = plugins::natives::call("copyToClipboard", &serde_json::json!([out]))
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if ok {
            notifications::show("Copied startup timings to clipboard!");
        } else {
            notifications::show("Failed to copy startup timings to clipboard.");
        }
    });
}

#[derive(Default)]
struct Trace {
    events: Vec<Event>,
    summary: String,
    end: String,
}

struct Event {
    uptime: u64,
    name: String,
    delta: Option<f64>,
}

impl Trace {
    fn record(&mut self, row: &Value) {
        if row["target"] != "startup" {
            return;
        }
        let fields = &row["fields"];
        if row["message"] == "startup summary" {
            self.summary = fields["line"].as_str().unwrap_or_default().to_owned();
        }
        let Some(time) = fields["uptime_ms"].as_u64() else {
            return;
        };
        let name = fields["step"]
            .as_str()
            .or(fields["milestone"].as_str())
            .or(row["message"].as_str())
            .unwrap_or_default();
        self.events.push(Event {
            uptime: time,
            name: name.to_owned(),
            delta: fields["delta_ms"].as_f64(),
        });
        if let Some(end) = fields["utc"].as_str().or(row["timestamp"].as_str()) {
            self.end = end.to_owned();
        }
    }

    fn record_text(&mut self, line: &str) {
        let Some((_, message)) = line.split_once(" startup: ") else {
            return;
        };
        if let Some(summary) = message.strip_prefix("startup summary line=") {
            self.summary = summary.to_owned();
            return;
        }
        let Some((_, fields)) = message.split_once(" utc=") else {
            return;
        };
        let mut fields = fields.split_whitespace();
        let end = fields.next().unwrap_or_default();
        let Some(uptime) = fields.find_map(|field| field.strip_prefix("uptime_ms=")?.parse().ok()) else {
            return;
        };
        let name = if let Some(step) = message.strip_prefix("startup step step=") {
            step.split_once(" ms=").map(|(name, _)| name)
        } else {
            message
                .strip_prefix("startup milestone milestone=")
                .and_then(|name| name.split_whitespace().next())
        };
        let Some(name) = name else { return };
        let delta = message
            .split_whitespace()
            .find_map(|field| field.strip_prefix("delta_ms=")?.parse().ok());
        self.events.push(Event {
            uptime,
            name: name.to_owned(),
            delta,
        });
        self.end = end.to_owned();
    }
}

// Phoenix appends launches to a shared JSON-lines file. Work backwards to the
// latest session record so opening settings costs only the current launch's tail.
fn latest_launch(file: &mut (impl Read + Seek)) -> io::Result<u64> {
    const SESSIONS: [&[u8]; 2] = [
        br#""message":"session start","fields":{"pid":"#,
        b"discord_desktop::logging: session start pid=",
    ];
    let mut end = file.seek(SeekFrom::End(0))?;
    let mut block = [0; 16384];
    while end > 0 {
        let start = end.saturating_sub(block.len() as u64);
        let len = (end - start) as usize;
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut block[..len])?;
        if let Some(pos) = SESSIONS
            .iter()
            .filter_map(|marker| {
                block[..len]
                    .windows(marker.len())
                    .rposition(|w| w == *marker)
                    .map(|pos| pos + marker.len())
            })
            .max()
        {
            return Ok(start + pos as u64);
        }
        if start == 0 {
            break;
        }
        end = start + SESSIONS.iter().map(|marker| marker.len()).max().unwrap() as u64 - 1;
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "No Phoenix startup trace in this log",
    ))
}

fn load() -> io::Result<Trace> {
    let path = std::env::var_os("LIBDISCORD_DATA_DIR")
        .filter(|path| !path.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(crate::phoenix_home)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "The Phoenix log directory is unavailable."))?
        .join("logs/discord-desktop.log");
    let trace = read_trace(File::open(path)?, std::process::id())?;
    crate::log(&format!(
        "startup timings: loaded {} events for the current process",
        trace.events.len()
    ));
    Ok(trace)
}

fn read_trace(mut file: impl Read + Seek, pid: u32) -> io::Result<Trace> {
    let start = latest_launch(&mut file)?;
    file.seek(SeekFrom::Start(start))?;
    let mut trace = Trace::default();
    let mut lines = BufReader::new(file).lines();
    let session = lines.next().transpose()?.unwrap_or_default();
    if session
        .split([',', '}', ' '])
        .next()
        .and_then(|value| value.parse::<u32>().ok())
        != Some(pid)
    {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "No trace for the running Phoenix process",
        ));
    }
    for line in lines {
        let line = line?;
        if line.contains(r#""target":"startup""#) {
            if let Ok(row) = serde_json::from_str(&line) {
                trace.record(&row);
            }
        } else {
            trace.record_text(&line);
        }
    }
    Ok(trace)
}

#[cfg_attr(not(test), allow(dead_code))]
fn columns(trace: &Trace, first: u64) -> [String; 4] {
    let mut columns = std::array::from_fn(|_| String::new());
    let mut last = first;
    for event in &trace.events {
        let measured = match event.name.as_str() {
            "store_hydrated" => "store hydrate took ",
            "ready" => "ready took ",
            "ready_supplemental" => "ready supplemental took ",
            _ => "",
        };
        let delta = event
            .delta
            .or_else(|| {
                if measured.is_empty() {
                    return None;
                }
                trace
                    .summary
                    .split(" | ")
                    .find_map(|field| field.strip_prefix(measured)?.strip_suffix(" ms")?.parse().ok())
            })
            .map(|ms| format!("{ms:.0}"))
            .unwrap_or_default();
        let name = match event.name.as_str() {
            "gateway_connect" => "Gateway connect",
            "identify" => "Gateway IDENTIFY",
            "gateway_hello" => "Gateway HELLO",
            "ready" => "Gateway READY",
            "ready_supplemental" => "Gateway READY Supplemental",
            "fully_loaded" => "Fully loaded",
            _ => &event.name,
        };
        let start = event.uptime.saturating_sub(first) as f64 / 1000.0;
        let interval = event.uptime.saturating_sub(last) as f64 / 1000.0;
        let _ = writeln!(columns[0], "{start:.3}s");
        let _ = writeln!(columns[1], "{interval:.3}s");
        let _ = writeln!(columns[2], "{}", if delta.is_empty() { "-" } else { &delta });
        let _ = writeln!(columns[3], "{name}");
        last = event.uptime;
    }
    columns
}

fn build_rows(trace: &Trace, first: u64) -> Vec<Row> {
    let total = trace
        .events
        .last()
        .map_or(1, |event| event.uptime.saturating_sub(first).max(1)) as f32;
    let mut out = Vec::with_capacity(trace.events.len());
    let mut last = first;
    for event in &trace.events {
        let measured = match event.name.as_str() {
            "store_hydrated" => "store hydrate took ",
            "ready" => "ready took ",
            "ready_supplemental" => "ready supplemental took ",
            _ => "",
        };
        let delta = event
            .delta
            .or_else(|| {
                if measured.is_empty() {
                    return None;
                }
                trace
                    .summary
                    .split(" | ")
                    .find_map(|field| field.strip_prefix(measured)?.strip_suffix(" ms")?.parse().ok())
            })
            .map(|ms| format!("{ms:.0}ms"))
            .unwrap_or_else(|| "-".to_owned());
        let name = match event.name.as_str() {
            "gateway_connect" => "Gateway connect",
            "identify" => "Gateway IDENTIFY",
            "gateway_hello" => "Gateway HELLO",
            "ready" => "Gateway READY",
            "ready_supplemental" => "Gateway READY Supplemental",
            "fully_loaded" => "Fully loaded",
            _ => &event.name,
        };
        let start_ms = event.uptime.saturating_sub(first);
        let prev_ms = last.saturating_sub(first);
        let interval_ms = event.uptime.saturating_sub(last);
        let offset = (prev_ms as f32 / total).clamp(0.0, 0.98);
        let fraction = (interval_ms as f32 / total).clamp(0.0, 1.0 - offset);
        out.push(Row {
            start: format!("{:.3}s", start_ms as f64 / 1000.0),
            interval: format!("+{interval_ms}ms"),
            delta,
            name: name.to_owned(),
            offset,
            fraction,
        });
        last = event.uptime;
    }
    out
}

pub fn render(g: &Gpui) -> Div {
    let report = {
        let mut guard = REPORT.lock().unwrap_or_else(|err| err.into_inner());
        let report = guard.get_or_insert_with(|| {
            Arc::new(match load() {
                Ok(trace) => match trace.events.first() {
                    Some(first) => (
                        format!("Trace ended at {} ({} events)", trace.end, trace.events.len()),
                        build_rows(&trace, first.uptime),
                    ),
                    None => ("Phoenix has not recorded any startup timings.".to_owned(), Vec::new()),
                },
                Err(err) => (format!("Unable to read Phoenix startup timings: {err}"), Vec::new()),
            })
        });
        Arc::clone(report)
    };
    let (summary, rows) = &*report;
    let heading = g.heading(SharedString::new("Startup Timings"), SharedString::owned(summary));
    let mut actions = g.style(g.flex(g.div()), |style| {
        style.px::<2>(style.layout.gap, 8.0);
        style.put(style.layout.align_items, CENTER);
    });
    actions = g.button_with(actions, "Refresh", SECONDARY, SMALL, false, None, false, refresh);
    actions = g.button_with(
        actions,
        "Copy Timings",
        SECONDARY,
        SMALL,
        false,
        None,
        rows.is_empty(),
        copy_timings,
    );
    let mut page = g.child(g.child(g.stack(12.0), heading), actions);
    if rows.is_empty() {
        return g.center(page);
    }

    let cell = |text: &str, width: f32, bold: bool, color: [f32; 4]| {
        let box_div = g.style(g.div(), |style| {
            style.px::<1>(style.layout.size, width);
            style.put(style.layout.flex_shrink, 1u64);
        });
        g.child(box_div, g.text(text, 14.0, if bold { 700.0 } else { 0.0 }, color))
    };
    let make_row = |start: &str,
                    interval: &str,
                    delta: &str,
                    name: &str,
                    waterfall: Option<(f32, f32)>,
                    bold: bool,
                    color: [f32; 4]| {
        let mut r = g.style(g.flex(g.div()), |style| {
            style.px::<2>(style.layout.gap, 12.0);
            style.put(style.layout.align_items, CENTER);
        });
        r = g.child(r, cell(start, 68.0, bold, color));
        r = g.child(r, cell(interval, 78.0, bold, color));
        r = g.child(r, cell(delta, 60.0, bold, color));
        let event_col = g.style(g.stack(4.0), |style| {
            style.put(style.layout.flex_grow, (u64::from(1.0f32.to_bits()) << 32) | 1);
        });
        let mut event_col = g.child(event_col, g.text(name, 14.0, if bold { 700.0 } else { 0.0 }, color));
        if let Some((offset, fraction)) = waterfall {
            let mut track = g.style(g.flex(g.div()), |style| {
                style.width(1.0);
                style.px::<1>(style.layout.size + 8, 4.0);
                style.px::<4>(style.layout.corner_radii, 2.0);
                style.put(style.layout.overflow, [2u8; 2]);
                style.background(TRACK);
            });
            if offset > 0.0 {
                let spacer = g.style(g.div(), |style| {
                    style.width(offset);
                    style.put(style.layout.flex_shrink, 1u64);
                });
                track = g.child(track, spacer);
            }
            let bar = g.style(g.div(), |style| {
                style.width(fraction);
                style.px::<1>(style.layout.min_size, 3.0);
                style.px::<1>(style.layout.size + 8, 4.0);
                style.px::<4>(style.layout.corner_radii, 2.0);
                style.background(BAR);
            });
            track = g.child(track, bar);
            event_col = g.child(event_col, track);
        }
        g.child(r, event_col)
    };

    let mut table = g.card(8.0, 12.0, SURFACE, true);
    table = g.child(table, make_row("Start", "Interval", "Delta", "Event", None, true, TEXT));
    table = g.child(table, g.divider());
    for row in rows {
        table = g.child(
            table,
            make_row(
                &row.start,
                &row.interval,
                &row.delta,
                &row.name,
                Some((row.offset, row.fraction)),
                false,
                MUTED,
            ),
        );
    }
    page = g.child(page, table);
    g.center(page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const TRACE: &str = concat!(
        r#"{"message":"session start","fields":{"pid":7}}"#,
        "\n",
        r#"{"target":"startup","message":"startup milestone","fields":{"uptime_ms":1,"milestone":"old"}}"#,
        "\n",
        r#"{"message":"session start","fields":{"pid":42}}"#,
        "\n",
        r#"{"target":"startup","message":"startup step","fields":{"uptime_ms":100,"step":"core runtime","utc":"2026-11-29T00:00:00Z"}}"#,
        "\n",
        r#"{"target":"other","message":"ignored","fields":{"uptime_ms":101}}"#,
        "\n",
        r#"{"target":"startup","message":"startup milestone","fields":{"uptime_ms":225,"milestone":"fully_loaded","delta_ms":7,"utc":"2026-11-29T00:00:01Z"}}"#,
        "\n",
    );

    #[test]
    fn only_the_latest_session_is_loaded() {
        let trace = read_trace(Cursor::new(TRACE), 42).unwrap();
        assert_eq!(trace.events.len(), 2);
        assert_eq!(trace.events[0].name, "core runtime");
        assert_eq!(trace.end, "2026-11-29T00:00:01Z");
    }

    #[test]
    fn text_sessions_after_json_sessions_are_loaded() {
        let text = concat!(
            "2026-11-29T17:25:00Z  INFO main discord_desktop::logging: session start pid=50899 version=0.1.0 format=text\n",
            "2026-11-29T17:25:01Z  INFO main startup: startup step step=core runtime ms=100 mark=step utc=2026-11-29T17:25:01Z uptime_ms=100 cpu_ms=1\n",
            "2026-11-29T17:25:02Z  INFO libdiscord client{account=1}: startup: startup milestone milestone=fully_loaded delta_ms=7 utc=2026-11-29T17:25:02Z uptime_ms=225 cpu_ms=2\n",
            "2026-11-29T17:25:02Z  INFO libdiscord client{account=1}: startup: startup summary line=ready took 473 ms | ready supplemental took 2 ms\n",
            "2026-11-29T17:25:03Z  WARN main startup: first frame over the budget ms=200 utc=2026-11-29T17:25:03Z uptime_ms=300\n",
        );
        let mixed = format!("{TRACE}{text}");
        let trace = read_trace(Cursor::new(&mixed), 50899).unwrap();
        assert_eq!(trace.events.len(), 2);
        assert_eq!(trace.events[0].name, "core runtime");
        assert_eq!(trace.events[1].name, "fully_loaded");
        assert_eq!(trace.events[1].delta, Some(7.0));
        assert_eq!(trace.end, "2026-11-29T17:25:02Z");
        assert_eq!(trace.summary, "ready took 473 ms | ready supplemental took 2 ms");
        assert_eq!(columns(&trace, 100)[0], "0.000s\n0.125s\n");
        assert!(read_trace(Cursor::new(&mixed), 42).is_err());
        let json_after_text = format!("{text}{TRACE}");
        assert_eq!(read_trace(Cursor::new(json_after_text), 42).unwrap().events.len(), 2);
        let mut boundary = mixed.clone();
        let marker = boundary.rfind("discord_desktop::logging: session start pid=").unwrap();
        boundary.push_str(&"\n".repeat(marker + 16384 + 10 - boundary.len()));
        assert_eq!(read_trace(Cursor::new(boundary), 50899).unwrap().events.len(), 2);
    }

    #[test]
    fn a_different_process_is_rejected() {
        assert_eq!(
            read_trace(Cursor::new(TRACE), 7).err().unwrap().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn session_markers_can_cross_the_read_block_boundary() {
        let mut text = TRACE.to_owned();
        let marker = text.rfind(r#""message":"session start""#).unwrap();
        text.push_str(&"\n".repeat(marker + 16384 + 10 - text.len()));
        let trace = read_trace(Cursor::new(text), 42).unwrap();
        assert_eq!(trace.events.len(), 2);
        assert_eq!(trace.events[1].name, "fully_loaded");
    }

    #[test]
    fn timing_columns_keep_the_windows_units_and_labels() {
        let trace = read_trace(Cursor::new(TRACE), 42).unwrap();
        let values = columns(&trace, trace.events[0].uptime);
        assert_eq!(values[0], "0.000s\n0.125s\n");
        assert_eq!(values[1], "0.000s\n0.125s\n");
        assert_eq!(values[2], "-\n7\n");
        assert_eq!(values[3], "core runtime\nFully loaded\n");
    }

    #[test]
    fn an_empty_log_has_no_startup_trace() {
        assert_eq!(
            read_trace(Cursor::new(""), 42).err().unwrap().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    #[ignore = "Requires KITTYCORD_PHOENIX_LOG and KITTYCORD_PHOENIX_PID for a local Phoenix session."]
    fn local_phoenix_startup_trace_is_readable() {
        let path = std::env::var_os("KITTYCORD_PHOENIX_LOG").expect("Set KITTYCORD_PHOENIX_LOG.");
        let pid = std::env::var("KITTYCORD_PHOENIX_PID")
            .expect("Set KITTYCORD_PHOENIX_PID.")
            .parse()
            .unwrap();
        let trace = read_trace(File::open(path).unwrap(), pid).unwrap();
        assert!(!trace.events.is_empty());
        assert!(trace.events.iter().any(|event| event.name == "fully_loaded"));
    }
}
