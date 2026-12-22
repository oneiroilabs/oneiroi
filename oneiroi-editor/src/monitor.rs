//! The performance monitor over the preview: how long frames take, and
//! what the preview drew and ran for them.
//!
//! Frame times are measured on the CPU, and the triangles are the counts
//! the preview reads back a few frames late for its budget anyway. While
//! the monitor is shown, the graph and the draw also put timestamps around
//! their passes on the device, which arrive a frame or two late without
//! anybody waiting for them: a few hundred bytes a frame, the only
//! readback the monitor adds. Hidden, nothing is measured at all.
//!
//! It is a canvas on top of the preview which draws whatever the session
//! holds every time the window is drawn, so it stays current while the
//! preview redraws without the rest of the interface being rebuilt. It
//! takes no input, so orbiting and gizmos work through it.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use iced::{
    Color, Font, Point, Rectangle, Renderer, Size, Theme, mouse,
    widget::canvas::{self, Frame, Geometry, Path, Text},
};

use oneiroi_wgpu::{LevelStats, PassKind, PassTime};

use crate::document::{Compute, Counts, Session};

/// How many frames the monitor keeps.
pub const SAMPLES: usize = 128;

/// Frames further apart than this were not drawn back to back. The editor
/// only draws when something changes, so the time in between is idle,
/// not a slow frame.
pub const IDLE: Duration = Duration::from_millis(250);

/// How many of the latest frames averages are taken over.
const AVERAGE: usize = 32;

/// How long a frame may take at 60 frames a second, in milliseconds.
const BUDGET_MS: f32 = 1000.0 / 60.0;

/// How long the last [`SAMPLES`] frames took, oldest first from `next`.
/// Each frame is a slot in arrays of their own, which the monitor reads
/// straight through.
///
/// What a frame took is the time from when the window started to redraw
/// until the preview recorded its draw, not the time since the frame
/// before: the editor only draws when something happens, so while the
/// wheel zooms the time between frames is the time between its notches.
/// Waiting for an image of the window to draw into is part of a frame, so
/// a frame drawn right after another takes at least the refresh interval
/// of the display.
#[derive(Debug, Clone)]
pub struct FrameTimes {
    /// Milliseconds since the frame before, NaN after an idle pause.
    interval: [f32; SAMPLES],
    /// Milliseconds from the start of the redraw until the preview's draw
    /// was recorded, NaN until it is.
    took: [f32; SAMPLES],
    /// Milliseconds of CPU the preview took to prepare the frame, without
    /// running the graph.
    views: [f32; SAMPLES],
    /// The slot the next frame goes to.
    next: usize,
    /// How many slots hold a frame.
    len: usize,
    /// When the last frame started.
    last: Option<Instant>,
    /// When the window started the redraw the next frame belongs to.
    redraw: Option<Instant>,
    /// When the last frame's redraw started, until its draw is recorded.
    drawing: Option<Instant>,
    /// How long the graph ran since the last frame, wherever it ran: the
    /// interface runs it too when it asks what happened.
    graph: Duration,
    /// How long the graph ran for the last frame it ran for.
    last_graph: Option<Duration>,
}

impl Default for FrameTimes {
    fn default() -> Self {
        Self {
            interval: [f32::NAN; SAMPLES],
            took: [f32::NAN; SAMPLES],
            views: [0.0; SAMPLES],
            next: 0,
            len: 0,
            last: None,
            redraw: None,
            drawing: None,
            graph: Duration::ZERO,
            last_graph: None,
        }
    }
}

/// Where a frame started, see [`FrameTimes::begin`].
#[derive(Debug, Clone, Copy)]
pub struct FrameStart {
    at: Instant,
    /// How long the graph ran before the frame started.
    graph: Duration,
}

/// What the monitor says about the latest frames.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Summary {
    /// The average time a frame took, in ms.
    pub took: Option<f32>,
    /// The longest of those of all frames kept, in ms.
    pub worst: Option<f32>,
    /// The average time between frames drawn back to back, in ms.
    pub interval: Option<f32>,
    /// The average CPU time the preview took to prepare a frame, in ms.
    pub views: Option<f32>,
    /// How long the graph ran the last time it ran, in ms.
    pub graph: Option<f32>,
    /// Whether nothing was drawn for a while.
    pub idle: bool,
}

fn ms(duration: Duration) -> f32 {
    duration.as_secs_f32() * 1e3
}

impl FrameTimes {
    /// The graph ran for `took`.
    pub fn ran_graph(&mut self, took: Duration) {
        self.graph += took;
    }

    /// The window started to redraw at `at`.
    pub fn redraw(&mut self, at: Instant) {
        self.redraw = Some(at);
    }

    /// A frame starts preparing now.
    pub fn begin(&self) -> FrameStart {
        self.begin_at(Instant::now())
    }

    /// The frame which started at `start` is prepared.
    pub fn end(&mut self, start: FrameStart) {
        self.end_at(start, Instant::now());
    }

    /// The draw of the last frame is recorded.
    pub fn drawn(&mut self) {
        self.drawn_at(Instant::now());
    }

    fn drawn_at(&mut self, at: Instant) {
        if let Some(redraw) = self.drawing.take() {
            let slot = (self.next + SAMPLES - 1) % SAMPLES;
            self.took[slot] = ms(at.saturating_duration_since(redraw));
        }
    }

    fn begin_at(&self, at: Instant) -> FrameStart {
        FrameStart {
            at,
            graph: self.graph,
        }
    }

    fn end_at(&mut self, start: FrameStart, at: Instant) {
        // The graph may have run while the frame was prepared; that is
        // counted as the graph, not as preparing the views.
        let in_frame = self.graph.saturating_sub(start.graph);
        let views = (at - start.at).saturating_sub(in_frame);
        let interval = self
            .last
            .map(|last| start.at.saturating_duration_since(last))
            .filter(|interval| *interval <= IDLE);
        // A redraw which started before the frame before was prepared, or
        // after this one, is not this frame's.
        let previous = self.last;
        self.drawing = Some(
            self.redraw
                .take()
                .filter(|redraw| *redraw <= start.at && previous.is_none_or(|last| *redraw >= last))
                .unwrap_or(start.at),
        );
        self.last = Some(start.at);
        if !self.graph.is_zero() {
            self.last_graph = Some(self.graph);
        }
        self.graph = Duration::ZERO;

        self.interval[self.next] = interval.map_or(f32::NAN, ms);
        self.took[self.next] = f32::NAN;
        self.views[self.next] = ms(views);
        self.next = (self.next + 1) % SAMPLES;
        self.len = (self.len + 1).min(SAMPLES);
    }

    /// The slots of the frames kept, oldest first.
    fn slots(&self) -> impl DoubleEndedIterator<Item = usize> + ExactSizeIterator + '_ {
        let first = (self.next + SAMPLES - self.len) % SAMPLES;
        (0..self.len).map(move |i| (first + i) % SAMPLES)
    }

    /// What the frames kept took and the CPU time of their views, oldest
    /// first, in ms.
    pub fn recent(&self) -> impl Iterator<Item = (f32, f32)> + '_ {
        self.slots().map(|i| (self.took[i], self.views[i]))
    }

    /// What the latest frames took, as of `now`.
    pub fn summary(&self, now: Instant) -> Summary {
        let average = |values: &mut dyn Iterator<Item = f32>| {
            let (sum, count) = values
                .filter(|value| !value.is_nan())
                .fold((0.0, 0u32), |(sum, count), value| (sum + value, count + 1));
            (count > 0).then(|| sum / count as f32)
        };
        let latest = || self.slots().rev().take(AVERAGE);
        Summary {
            took: average(&mut latest().map(|i| self.took[i])),
            worst: self
                .slots()
                .map(|i| self.took[i])
                .filter(|value| !value.is_nan())
                .reduce(f32::max),
            interval: average(&mut latest().map(|i| self.interval[i])),
            views: average(&mut latest().map(|i| self.views[i])),
            graph: self.last_graph.map(ms),
            idle: self.last.is_none_or(|last| now - last > IDLE),
        }
    }
}

/// Groups the digits of `n` in threes, like `20,480`.
fn grouped(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// How long the device worked on the levels of the last run, once the
/// timestamps of every level which dispatched anything arrived. `None`
/// until then, and when no level ran on the device.
pub fn levels_gpu(levels: &[LevelStats]) -> Option<Duration> {
    let mut dispatched = levels.iter().filter(|level| level.dispatches > 0);
    dispatched.clone().next()?;
    dispatched.try_fold(Duration::ZERO, |sum, level| Some(sum + level.gpu?))
}

/// The line over the levels of the last run of the graph.
pub fn levels_line(levels: &[LevelStats]) -> String {
    if levels.is_empty() {
        return "levels -".into();
    }
    let batches = levels.last().map_or(0, |level| level.batch + 1);
    let cpu: Duration = levels.iter().map(|level| level.cpu).sum();
    let downloads: u32 = levels.iter().map(|level| level.downloads).sum();
    let mut line = format!("levels {}", levels.len());
    if batches > 1 {
        line += &format!(" in {batches} batches");
    }
    line += &format!("  cpu {:.2} ms", ms(cpu));
    if downloads > 0 {
        line += &format!("  {downloads} read back");
    }
    line
}

/// How long the device worked on the passes of the draw of one frame.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DrawGpu {
    /// From where the first pass began to where the last ended, in ms:
    /// the gaps between them included.
    pub span: f32,
    /// Culling, copies on points and the LOD prepass, in ms.
    pub prepare: f32,
    /// Drawing into the shadow map, in ms.
    pub shadow: f32,
    /// Drawing what is seen, in ms.
    pub draw: f32,
}

impl DrawGpu {
    /// Adds up `passes`, the passes of one frame in order. `None` without.
    pub fn of(passes: &[PassTime]) -> Option<Self> {
        let first = passes.first()?;
        let last = passes.iter().map(|pass| pass.end).max()?;
        let mut gpu = DrawGpu {
            span: ms(last.saturating_sub(first.start)),
            ..DrawGpu::default()
        };
        for pass in passes {
            let length = ms(pass.length());
            match pass.kind {
                PassKind::Cull | PassKind::Scatter | PassKind::Prepass => gpu.prepare += length,
                PassKind::Shadow => gpu.shadow += length,
                PassKind::Draw => gpu.draw += length,
            }
        }
        Some(gpu)
    }
}

/// What the device was measured for, see [`gpu_lines`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Measured {
    /// The device can not put timestamps around passes.
    No,
    /// The latest of what arrived: the draw of a frame, and the levels of
    /// the last run of the graph.
    Yes {
        draw: Option<DrawGpu>,
        graph: Option<Duration>,
    },
}

/// The lines on what the device worked on: the draw and the graph in
/// total, like the line on the CPU, and the passes of the draw.
pub fn gpu_lines(measured: Measured) -> [String; 2] {
    let Measured::Yes { draw, graph } = measured else {
        return [
            "gpu    not measured, no timestamps".into(),
            "passes -".into(),
        ];
    };
    let graph = graph.map_or("-".into(), |graph| format!("{:.3} ms", ms(graph)));
    let Some(draw) = draw else {
        return [format!("gpu    draw -  graph {graph}"), "passes -".into()];
    };
    // Three figures, so that the line fits even where the draw is slow.
    let short = |ms: f32| match ms < 10.0 {
        true => format!("{ms:.2}"),
        false => format!("{ms:.1}"),
    };
    let mut passes = format!("passes prep {}", short(draw.prepare));
    if draw.shadow > 0.0 {
        passes += &format!("  shadow {}", short(draw.shadow));
    }
    passes += &format!("  draw {}", short(draw.draw));
    [
        format!("gpu    draw {:.2} ms  graph {graph}", draw.span),
        passes,
    ]
}

/// The lines of the monitor, for a graph of `nodes` nodes.
pub fn lines(summary: &Summary, counts: &Counts, nodes: usize) -> [String; LINES] {
    // How often frames are drawn says how often something happened, not
    // how fast they are: the editor draws when something changes.
    let rate = match (summary.interval, summary.idle) {
        (Some(interval), false) => format!("  {:3.0}/s", 1000.0 / interval.max(0.001)),
        _ => String::new(),
    };
    let frame = match (summary.took, summary.idle) {
        (Some(took), false) => format!(
            "frame  {took:5.2} ms  worst {:.1}{rate}",
            summary.worst.unwrap_or(took)
        ),
        (Some(took), true) => format!("frame  idle, was {took:.2} ms"),
        (None, _) => "frame  idle".into(),
    };
    let graph = summary
        .graph
        .map_or("-".into(), |graph| format!("{graph:.2} ms"));
    let cpu = match summary.views {
        Some(views) => format!("cpu    views {views:.2} ms  graph {graph}"),
        None => format!("cpu    graph {graph}"),
    };
    let triangles = match counts.triangles {
        Some((drawn, 0)) => format!("tris   {}", grouped(drawn)),
        Some((drawn, away)) => format!("tris   {}  +{} facing away", grouped(drawn), grouped(away)),
        None => "tris   -".into(),
    };
    let ran = match counts.compute {
        Compute::Gpu => format!("{} ran, {} on GPU", counts.ran, counts.ran_on_gpu),
        Compute::CpuAsked => format!("{} ran on CPU (asked)", counts.ran),
        Compute::CpuOnly => format!("{} ran on CPU (no kernels)", counts.ran),
    };
    let nodes = format!("nodes  {nodes} in graph, {ran}");
    let draw = format!("draw   {}", counts.drawn_with.unwrap_or("-"));
    [frame, cpu, triangles, nodes, draw]
}

/// The performance monitor, on top of the preview.
pub struct Monitor {
    pub session: Arc<Mutex<Session>>,
    /// How many nodes the graph on screen has.
    pub nodes: usize,
}

const FONT_SIZE: f32 = 11.0;
const LINE: f32 = 14.0;
const PAD: f32 = 6.0;
const WIDTH: f32 = 280.0;
const LINES: usize = 5;
/// The lines on the device, after the others.
const GPU_LINES: usize = 2;
/// How tall the levels of the last run are drawn, under their line.
const LEVELS: f32 = 20.0;
/// How tall the CPU's and the device's time of each level are drawn,
/// each in a row of its own under the levels.
const LEVEL_TIMES: f32 = 10.0;
/// How many levels are drawn at most; more are left out.
const MOST_LEVELS: usize = 64;
/// How wide a level is drawn at most.
const LEVEL: f32 = 10.0;
/// The space between the levels of two batches, where joins ran.
const JOIN: f32 = 4.0;
/// How wide a frame is in the graph of frame times.
const BAR: f32 = 2.0;
/// How tall the graph of frame times is.
const CHART: f32 = 28.0;

const GOOD: Color = Color::from_rgb(0.35, 0.8, 0.45);
const SLOW: Color = Color::from_rgb(0.95, 0.75, 0.25);
const BAD: Color = Color::from_rgb(0.95, 0.35, 0.3);
const CPU: Color = Color::from_rgba(0.45, 0.65, 1.0, 0.9);
const ON_GPU: Color = Color::from_rgb(0.75, 0.55, 0.95);

impl<Message> canvas::Program<Message> for Monitor {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut levels = [LevelStats::default(); MOST_LEVELS];
        let (summary, counts, recent, shown, measured) = {
            let session = self.session.lock().unwrap();
            let shown = session.levels.len().min(MOST_LEVELS);
            let measured = match session.measures_gpu {
                true => Measured::Yes {
                    draw: DrawGpu::of(&session.draw_times),
                    graph: levels_gpu(&session.levels),
                },
                false => Measured::No,
            };
            levels[..shown].copy_from_slice(&session.levels[..shown]);
            let mut recent = [(f32::NAN, 0.0); SAMPLES];
            let mut len = 0;
            for (slot, frame) in recent.iter_mut().zip(session.times.recent()) {
                *slot = frame;
                len += 1;
            }
            (
                session.times.summary(Instant::now()),
                session.counts(),
                (recent, len),
                shown,
                measured,
            )
        };
        let levels = &levels[..shown];
        let [frame_line, cpu_line, rest @ ..] = lines(&summary, &counts, self.nodes);
        let [gpu_line, passes_line] = gpu_lines(measured);
        let lines = [frame_line, cpu_line, gpu_line, passes_line]
            .into_iter()
            .chain(rest);
        let text_lines = (LINES + GPU_LINES) as f32;

        let height = 2.0 * PAD
            + text_lines * LINE
            + 4.0
            + CHART
            + 4.0
            + LINE
            + LEVELS
            + 2.0 * (2.0 + LEVEL_TIMES);
        let mut frame = Frame::new(renderer, bounds.size());
        frame.fill(
            &Path::rectangle(Point::new(PAD, PAD), Size::new(WIDTH, height)),
            Color::from_rgba(0.08, 0.08, 0.1, 0.75),
        );
        let left = 2.0 * PAD;
        for (i, line) in lines.enumerate() {
            frame.fill_text(Text {
                content: line,
                position: Point::new(left, 2.0 * PAD + i as f32 * LINE),
                color: Color::from_rgb(0.85, 0.87, 0.9),
                size: FONT_SIZE.into(),
                font: Font::MONOSPACE,
                ..Text::default()
            });
        }

        // What frames took as bars, newest on the right, coloured by
        // whether they keep 60 and 30 frames a second; the CPU time of the
        // views of each in front of them. Twice the budget fills the
        // height, longer frames are cut.
        let bottom = 2.0 * PAD + text_lines * LINE + 4.0 + CHART;
        let scale = CHART / (2.0 * BUDGET_MS);
        let (recent, len) = recent;
        let start = WIDTH - (len as f32 * BAR);
        let mut bars = [
            canvas::path::Builder::new(),
            canvas::path::Builder::new(),
            canvas::path::Builder::new(),
            canvas::path::Builder::new(),
        ];
        for (i, (took, views)) in recent[..len].iter().copied().enumerate() {
            let x = start + i as f32 * BAR;
            if !took.is_nan() {
                let bar = match took {
                    t if t <= BUDGET_MS * 1.05 => 0,
                    t if t <= BUDGET_MS * 2.1 => 1,
                    _ => 2,
                };
                let h = (took * scale).min(CHART);
                bars[bar].rectangle(Point::new(x, bottom - h), Size::new(BAR - 0.5, h));
            }
            let h = (views * scale).min(CHART);
            bars[3].rectangle(Point::new(x, bottom - h), Size::new(BAR - 0.5, h));
        }
        for (bar, color) in bars.into_iter().zip([GOOD, SLOW, BAD, CPU]) {
            frame.fill(&bar.build(), color);
        }
        // Where a frame takes as long as 60 frames a second allow.
        let budget = bottom - BUDGET_MS * scale;
        frame.fill(
            &Path::rectangle(
                Point::new(left - PAD / 2.0, budget),
                Size::new(WIDTH - PAD, 1.0),
            ),
            Color::from_rgba(1.0, 1.0, 1.0, 0.35),
        );
        // The levels of the last run of the graph, in the order they ran,
        // as tall as the most nodes of any: on the GPU at the bottom, on
        // the CPU above, and a mark where the CPU had to wait for values
        // from the GPU. Batches are apart where joins ran between them.
        let top = bottom + 4.0;
        frame.fill_text(Text {
            content: levels_line(levels),
            position: Point::new(left, top),
            color: Color::from_rgb(0.85, 0.87, 0.9),
            size: FONT_SIZE.into(),
            font: Font::MONOSPACE,
            ..Text::default()
        });
        let floor = top + LINE + LEVELS;
        let batches = levels.last().map_or(0, |level| level.batch) as f32;
        let width = ((WIDTH - PAD - batches * JOIN) / levels.len().max(1) as f32).min(LEVEL);
        let longest = levels
            .iter()
            .map(|level| level.nodes)
            .max()
            .unwrap_or(1)
            .max(1);
        let scale = LEVELS / longest as f32;
        let mut parts = [
            canvas::path::Builder::new(),
            canvas::path::Builder::new(),
            canvas::path::Builder::new(),
        ];
        for (i, level) in levels.iter().enumerate() {
            let x = left + i as f32 * width + level.batch as f32 * JOIN;
            let gpu = level.on_gpu as f32 * scale;
            let cpu = (level.nodes - level.on_gpu) as f32 * scale;
            let size = |h: f32| Size::new((width - 1.0).max(1.0), h);
            parts[0].rectangle(Point::new(x, floor - gpu), size(gpu));
            parts[1].rectangle(Point::new(x, floor - gpu - cpu), size(cpu));
            if level.downloads > 0 {
                parts[2].rectangle(Point::new(x, floor - LEVELS - 2.0), size(2.0));
            }
        }
        for (part, color) in parts.into_iter().zip([ON_GPU, CPU, BAD]) {
            frame.fill(&part.build(), color);
        }
        // Under each level how long the CPU took for it, and under that
        // how long the device did, each row as tall as its longest level:
        // the device takes microseconds where the CPU takes tens of them,
        // on one scale it would not show. The lines above say how long.
        // Whatever took any time at all shows.
        let rows: [fn(&LevelStats) -> Duration; 2] =
            [|level| level.cpu, |level| level.gpu.unwrap_or_default()];
        let mut times = [canvas::path::Builder::new(), canvas::path::Builder::new()];
        for (row, (times, took_of)) in times.iter_mut().zip(rows).enumerate() {
            let floor = floor + (row + 1) as f32 * (2.0 + LEVEL_TIMES);
            let longest = levels.iter().map(took_of).max().unwrap_or_default();
            let scale = LEVEL_TIMES / ms(longest).max(1e-6);
            for (i, level) in levels.iter().enumerate() {
                let took = took_of(level);
                if took.is_zero() {
                    continue;
                }
                let x = left + i as f32 * width + level.batch as f32 * JOIN;
                let h = (ms(took) * scale).max(1.0);
                times.rectangle(
                    Point::new(x, floor - h),
                    Size::new((width - 1.0).max(1.0), h),
                );
            }
        }
        for (part, color) in times.into_iter().zip([CPU, ON_GPU]) {
            frame.fill(&part.build(), color);
        }
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod test {
    use super::*;

    /// A frame whose redraw starts at `at`, which waits `wait` (for an
    /// image of the window and the rest of the interface), prepares its
    /// views and runs the graph, then records its draw at once.
    fn frame(times: &mut FrameTimes, at: Instant, views: Duration, graph: Duration) {
        waited_frame(times, at, Duration::ZERO, views, graph);
    }

    fn waited_frame(
        times: &mut FrameTimes,
        at: Instant,
        wait: Duration,
        views: Duration,
        graph: Duration,
    ) {
        times.redraw(at);
        let start = times.begin_at(at + wait);
        times.ran_graph(graph);
        let end = at + wait + views + graph;
        times.end_at(start, end);
        times.drawn_at(end);
    }

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn frames_paced_by_input_take_their_work_not_the_time_between() {
        // The wheel turns a notch every 30 ms, and each notch draws a frame
        // which spends 1 ms in the interface before 1 ms of views.
        let mut times = FrameTimes::default();
        let t0 = Instant::now();
        for notch in 0..10 {
            waited_frame(&mut times, t0 + notch * 30 * MS, MS, MS, Duration::ZERO);
        }
        let summary = times.summary(t0 + 280 * MS);
        assert!((summary.took.unwrap() - 2.0).abs() < 0.01, "{summary:?}");
        assert!((summary.worst.unwrap() - 2.0).abs() < 0.01, "{summary:?}");
        // How often they are drawn is still said, apart.
        assert!(
            (summary.interval.unwrap() - 30.0).abs() < 0.01,
            "{summary:?}"
        );
        assert_eq!(
            lines(
                &summary,
                &Counts {
                    ran: 0,
                    ran_on_gpu: 0,
                    compute: Compute::Gpu,
                    drawn_with: None,
                    triangles: None,
                },
                0
            )[0],
            "frame   2.00 ms  worst 2.0   33/s"
        );
    }

    #[test]
    fn a_frame_without_its_redraw_counts_from_where_it_prepares() {
        let mut times = FrameTimes::default();
        let t0 = Instant::now();
        // A redraw which prepared nothing, then a frame 50 ms later which
        // the window started to redraw without the preview seeing it.
        times.redraw(t0);
        frame(&mut times, t0 + 10 * MS, 4 * MS, Duration::ZERO);
        times.redraw(t0 + 5 * MS);
        let start = times.begin_at(t0 + 60 * MS);
        times.end_at(start, t0 + 63 * MS);
        times.drawn_at(t0 + 63 * MS);
        let took: Vec<f32> = times.recent().map(|(took, _)| took).collect();
        // The first frame's redraw was at 10 ms, the stale one at 5 ms is
        // before it and left out.
        assert!((took[0] - 4.0).abs() < 0.01, "{took:?}");
        assert!((took[1] - 3.0).abs() < 0.01, "{took:?}");
    }

    #[test]
    fn frames_not_drawn_yet_are_left_out() {
        let mut times = FrameTimes::default();
        let t0 = Instant::now();
        frame(&mut times, t0, 2 * MS, Duration::ZERO);
        let start = times.begin_at(t0 + 16 * MS);
        times.end_at(start, t0 + 26 * MS);
        let summary = times.summary(t0 + 26 * MS);
        assert!((summary.took.unwrap() - 2.0).abs() < 0.01, "{summary:?}");
        assert!(times.recent().last().unwrap().0.is_nan());
    }

    #[test]
    fn frames_after_a_pause_are_drawn_at_no_rate() {
        let mut times = FrameTimes::default();
        let t0 = Instant::now();
        let views = 2 * MS;
        frame(&mut times, t0, views, Duration::ZERO);
        frame(&mut times, t0 + 10 * MS, views, Duration::ZERO);
        frame(&mut times, t0 + 30 * MS, views, Duration::ZERO);
        // A second of nothing, then two frames back to back again.
        let t1 = t0 + Duration::from_secs(1);
        frame(&mut times, t1, views, Duration::ZERO);
        frame(&mut times, t1 + 16 * MS, views, Duration::ZERO);

        let intervals: Vec<f32> = times.slots().map(|i| times.interval[i]).collect();
        assert!(intervals[0].is_nan() && intervals[3].is_nan());
        let summary = times.summary(t1 + 20 * MS);
        // (10 + 20 + 16) / 3, the second of idle is left out.
        assert!((summary.interval.unwrap() - 46.0 / 3.0).abs() < 0.01);
        assert!(!summary.idle);
        assert!(times.summary(t1 + Duration::from_secs(1)).idle);
    }

    #[test]
    fn the_graph_is_counted_apart_from_the_views() {
        let mut times = FrameTimes::default();
        let t0 = Instant::now();
        // The interface ran the graph for 5 ms before the frame, and the
        // frame ran it for 3 ms more while it took 4 ms for its views.
        times.ran_graph(Duration::from_millis(5));
        frame(
            &mut times,
            t0,
            Duration::from_millis(4),
            Duration::from_millis(3),
        );
        let summary = times.summary(t0);
        assert!((summary.views.unwrap() - 4.0).abs() < 0.01);
        assert!((summary.graph.unwrap() - 8.0).abs() < 0.01);

        // Frames which run nothing keep saying how long the graph took
        // last time.
        frame(
            &mut times,
            t0 + Duration::from_millis(16),
            Duration::from_millis(1),
            Duration::ZERO,
        );
        assert!((times.summary(t0).graph.unwrap() - 8.0).abs() < 0.01);
    }

    #[test]
    fn the_latest_frames_are_kept_in_order() {
        let mut times = FrameTimes::default();
        let t0 = Instant::now();
        let frames = SAMPLES + 10;
        for i in 0..frames {
            // Each frame takes a millisecond longer than the one before.
            let at = t0 + Duration::from_millis(100 * i as u64);
            frame(
                &mut times,
                at,
                Duration::from_millis(i as u64),
                Duration::ZERO,
            );
        }
        let views: Vec<f32> = times.recent().map(|(_, views)| views).collect();
        assert_eq!(views.len(), SAMPLES);
        for (views, i) in views.into_iter().zip(frames - SAMPLES..frames) {
            assert!((views - i as f32).abs() < 0.01, "{views} for frame {i}");
        }
        // The average is over the latest frames only.
        let latest = (frames - AVERAGE..frames).sum::<usize>() as f32 / AVERAGE as f32;
        assert!((times.summary(t0).views.unwrap() - latest).abs() < 0.01);
    }

    #[test]
    fn lines_say_where_nodes_ran_and_what_was_drawn() {
        let summary = Summary {
            took: Some(3.25),
            worst: Some(21.3),
            interval: Some(BUDGET_MS),
            views: Some(1.5),
            graph: None,
            idle: false,
        };
        let counts = Counts {
            ran: 3,
            ran_on_gpu: 2,
            compute: Compute::Gpu,
            drawn_with: Some("mesh shaders"),
            triangles: Some((20_480, 8)),
        };
        assert_eq!(
            lines(&summary, &counts, 4),
            [
                "frame   3.25 ms  worst 21.3   60/s",
                "cpu    views 1.50 ms  graph -",
                "tris   20,480  +8 facing away",
                "nodes  4 in graph, 3 ran, 2 on GPU",
                "draw   mesh shaders",
            ]
        );
        let counts = Counts {
            compute: Compute::CpuOnly,
            triangles: None,
            drawn_with: None,
            ..counts
        };
        let idle = Summary {
            idle: true,
            ..summary
        };
        let [frame, _, triangles, nodes, draw] = lines(&idle, &counts, 4);
        assert_eq!(frame, "frame  idle, was 3.25 ms");
        assert_eq!(triangles, "tris   -");
        assert_eq!(nodes, "nodes  4 in graph, 3 ran on CPU (no kernels)");
        assert_eq!(draw, "draw   -");
    }

    #[test]
    fn the_levels_line_sums_up_the_run() {
        assert_eq!(levels_line(&[]), "levels -");
        let level = |batch, downloads| LevelStats {
            batch,
            nodes: 3,
            on_gpu: 2,
            dispatches: 2,
            downloads,
            cpu: Duration::from_micros(125),
            gpu: None,
        };
        assert_eq!(levels_line(&[level(0, 0)]), "levels 1  cpu 0.12 ms");
        // Two batches, a join between them, and a value brought back.
        assert_eq!(
            levels_line(&[level(0, 0), level(0, 0), level(1, 1)]),
            "levels 3 in 2 batches  cpu 0.38 ms  1 read back"
        );
    }

    fn level(dispatches: u32, gpu: Option<u64>) -> LevelStats {
        LevelStats {
            nodes: 1,
            on_gpu: dispatches.min(1),
            dispatches,
            cpu: Duration::from_micros(40),
            gpu: gpu.map(Duration::from_micros),
            ..LevelStats::default()
        }
    }

    #[test]
    fn the_graph_takes_the_device_only_once_every_level_on_it_arrived() {
        // Levels which ran on the CPU have no time on the device and do
        // not hold up the others.
        let arrived = [level(2, Some(3)), level(0, None), level(1, Some(5))];
        assert_eq!(levels_gpu(&arrived), Some(Duration::from_micros(8)));
        // One level on the device still on its way: no partial sum, which
        // would look like the graph got faster.
        let waiting = [level(2, Some(3)), level(1, None)];
        assert_eq!(levels_gpu(&waiting), None);
        // Nothing ran on the device: there is no time of it, not 0 ms.
        assert_eq!(levels_gpu(&[level(0, None)]), None);
        assert_eq!(levels_gpu(&[]), None);
    }

    fn pass(kind: PassKind, start: u64, end: u64) -> PassTime {
        PassTime {
            kind,
            label: "",
            start: Duration::from_micros(start),
            end: Duration::from_micros(end),
        }
    }

    #[test]
    fn the_draw_on_the_device_is_split_by_what_its_passes_do() {
        // Cull, two prepass steps, the shadow map, then what is seen, with
        // 10 us where the device had nothing of the draw to do.
        let passes = [
            pass(PassKind::Cull, 0, 10),
            pass(PassKind::Prepass, 10, 30),
            pass(PassKind::Prepass, 30, 60),
            pass(PassKind::Shadow, 60, 160),
            pass(PassKind::Draw, 170, 420),
        ];
        let draw = DrawGpu::of(&passes).unwrap();
        assert!((draw.span - 0.42).abs() < 1e-6, "{draw:?}");
        assert!((draw.prepare - 0.06).abs() < 1e-6, "{draw:?}");
        assert!((draw.shadow - 0.10).abs() < 1e-6, "{draw:?}");
        assert!((draw.draw - 0.25).abs() < 1e-6, "{draw:?}");
        assert_eq!(DrawGpu::of(&[]), None);

        let graph = Some(Duration::from_micros(18));
        assert_eq!(
            gpu_lines(Measured::Yes {
                draw: Some(draw),
                graph
            }),
            [
                "gpu    draw 0.42 ms  graph 0.018 ms",
                "passes prep 0.06  shadow 0.10  draw 0.25",
            ]
        );
        // Without a sun nothing goes into the shadow map, and the line
        // leaves it out.
        let unshadowed = DrawGpu::of(&[passes[0], passes[4]]).unwrap();
        assert_eq!(
            gpu_lines(Measured::Yes {
                draw: Some(unshadowed),
                graph: None
            })[1],
            "passes prep 0.01  draw 0.25"
        );
        // Measured, but nothing arrived yet; and a device without
        // timestamps, which is never measured.
        assert_eq!(
            gpu_lines(Measured::Yes {
                draw: None,
                graph: None
            }),
            ["gpu    draw -  graph -", "passes -"]
        );
        assert_eq!(
            gpu_lines(Measured::No)[0],
            "gpu    not measured, no timestamps"
        );
    }

    #[test]
    fn digits_are_grouped() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1000), "1,000");
        assert_eq!(grouped(1_234_567), "1,234,567");
    }
}
