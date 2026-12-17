//! Timings of the editor, for finding what makes a frame slow. Off unless
//! `ONEIROI_PROFILE` is set; then every span is kept and a summary is
//! printed every few seconds and when the editor closes.
//!
//! `ONEIROI_PROFILE=script` also drives the editor by itself: it opens the
//! fence, waits until it is drawn, then pans and zooms the graph and drags
//! a node, and quits. The same run every time, to compare builds.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

struct Profile {
    start: Instant,
    spans: Mutex<BTreeMap<&'static str, Vec<Duration>>>,
    marks: Mutex<Vec<(Duration, String)>>,
}

fn profile() -> Option<&'static Profile> {
    static PROFILE: OnceLock<Option<Profile>> = OnceLock::new();
    PROFILE
        .get_or_init(|| {
            std::env::var_os("ONEIROI_PROFILE").map(|_| Profile {
                start: Instant::now(),
                spans: Mutex::new(BTreeMap::new()),
                marks: Mutex::new(Vec::new()),
            })
        })
        .as_ref()
}

pub fn enabled() -> bool {
    profile().is_some()
}

pub fn scripted() -> bool {
    std::env::var("ONEIROI_PROFILE").is_ok_and(|value| value == "script")
}

/// Measures until it is dropped.
pub struct Span(Option<(&'static str, Instant)>);

impl Drop for Span {
    fn drop(&mut self) {
        if let Some((name, start)) = self.0.take() {
            record(name, start.elapsed());
        }
    }
}

pub fn span(name: &'static str) -> Span {
    Span(profile().map(|_| (name, Instant::now())))
}

pub fn record(name: &'static str, took: Duration) {
    if let Some(profile) = profile() {
        profile
            .spans
            .lock()
            .unwrap()
            .entry(name)
            .or_default()
            .push(took);
    }
}

/// Something which happened once, with the time since the start.
pub fn mark(what: impl Into<String>) {
    if let Some(profile) = profile() {
        let at = profile.start.elapsed();
        let what = what.into();
        eprintln!("[profile] {:>9.1} ms  {what}", at.as_secs_f64() * 1e3);
        profile.marks.lock().unwrap().push((at, what));
    }
}

/// Prints count, total, median, 95th percentile and max of every span, and
/// forgets them.
pub fn report(title: &str) {
    let Some(profile) = profile() else {
        return;
    };
    let spans = std::mem::take(&mut *profile.spans.lock().unwrap());
    eprintln!("[profile] ---- {title} ----");
    eprintln!(
        "[profile] {:<28} {:>6} {:>10} {:>9} {:>9} {:>9}",
        "span", "count", "total ms", "p50 ms", "p95 ms", "max ms"
    );
    for (name, mut took) in spans {
        took.sort_unstable();
        let ms = |d: Duration| d.as_secs_f64() * 1e3;
        let at = |q: f64| ms(took[((took.len() - 1) as f64 * q).round() as usize]);
        let total: Duration = took.iter().sum();
        eprintln!(
            "[profile] {name:<28} {:>6} {:>10.1} {:>9.2} {:>9.2} {:>9.2}",
            took.len(),
            ms(total),
            at(0.5),
            at(0.95),
            ms(*took.last().unwrap()),
        );
    }
}

/// A line per frame of the preview, to `ONEIROI_FRAME_LOG`: when the
/// redraw started, when the preview prepared, and the wheel events since
/// the frame before. Microseconds since the first frame.
pub mod frames {
    use std::io::Write;
    use std::sync::Mutex;
    use std::time::Instant;

    struct Log {
        file: std::io::BufWriter<std::fs::File>,
        origin: Instant,
        redraw: Option<Instant>,
        wheels: u32,
        last_wheel: Option<Instant>,
    }

    static LOG: Mutex<Option<Log>> = Mutex::new(None);
    static OPENED: std::sync::Once = std::sync::Once::new();

    fn with(f: impl FnOnce(&mut Log)) {
        OPENED.call_once(|| {
            if let Some(path) = std::env::var_os("ONEIROI_FRAME_LOG") {
                let mut file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
                writeln!(
                    file,
                    "redraw_us,prepare_us,prepared_us,wheels,last_wheel_us"
                )
                .unwrap();
                *LOG.lock().unwrap() = Some(Log {
                    file,
                    origin: Instant::now(),
                    redraw: None,
                    wheels: 0,
                    last_wheel: None,
                });
            }
        });
        if let Some(log) = LOG.lock().unwrap().as_mut() {
            f(log);
        }
    }

    pub fn redraw(at: Instant) {
        with(|log| log.redraw = Some(at));
    }

    pub fn wheel() {
        with(|log| {
            log.wheels += 1;
            log.last_wheel = Some(Instant::now());
        });
    }

    pub fn prepared(start: Instant, end: Instant) {
        with(|log| {
            let us = |at: Option<Instant>| {
                at.map_or(-1, |at| {
                    at.saturating_duration_since(log.origin).as_micros() as i64
                })
            };
            let line = format!(
                "{},{},{},{},{}",
                us(log.redraw),
                us(Some(start)),
                us(Some(end)),
                log.wheels,
                us(log.last_wheel)
            );
            writeln!(log.file, "{line}").unwrap();
            log.file.flush().unwrap();
            log.wheels = 0;
        });
    }
}
