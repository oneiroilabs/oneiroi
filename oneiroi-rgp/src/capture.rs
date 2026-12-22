//! A capture turned into events with GPU times, the way RGP's event timing
//! pane shows them: an event lasts from the start of its first wave to the
//! end of its last one, on any shader engine.
//!
//! Which waves belong to which event:
//! - Compute: the command processor records each dispatch it issues
//!   (`REG_INIT` with a dispatch initiator), after the driver's marker of
//!   its API event, so the k-th dispatch belongs to the last event marked
//!   before it. Each shader engine logs the write of the dispatch
//!   initiator as its waves launch, so a compute wave belongs to the
//!   dispatch whose initiator came last before it on its engine.
//! - Graphics: no token says which draw a wave is from. A graphics wave is
//!   given to the last graphics event the command processor reached before
//!   the wave started. Exact when only one draw is in flight at a time,
//!   which barriers between passes make so; approximate for draws issued
//!   back to back.
//!
//! The approach follows rgp-reader (<https://github.com/Williscool13/rgp-reader>,
//! MIT) and rocprof-trace-decoder.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;

use crate::{
    counters::Counters,
    isa::{self, Class},
    marker::{self, Api, Caches, Kind, Reason, Waits},
    pipeline::{self, Limits, Pipeline},
    rdf,
    sqtt::{self, Issued, Token, field},
};

/// The hardware stage of compute waves on the graphics micro engine.
const STAGE_COMPUTE: u32 = 6;
/// `COMPUTE_DISPATCH_INITIATOR`, counted from the compute registers.
const DISPATCH_INITIATOR: u32 = 0;

type Queue = (u8, u8);

#[derive(Debug, Serialize)]
pub struct Capture {
    pub device: String,
    /// Shader engines with a thread trace.
    pub shader_engines: usize,
    /// API events in the order the command processor reached them.
    pub events: Vec<Event>,
    /// The debug label stacks events were recorded under (wgpu's passes
    /// and debug groups), outermost first. `Event::label` indexes this.
    pub labels: Vec<Vec<String>>,
    /// When any wave ran, merged, in µs.
    pub busy: Vec<(f64, f64)>,
    /// The pipelines bound for events. `Event::pipeline` indexes this.
    pub pipelines: Vec<Pipeline>,
    pub limits: Limits,
    pub checks: Checks,
    /// The hardware counters, if the capture collected them.
    pub counters: Option<Counters>,
    /// In the order the command processor reached them.
    pub barriers: Vec<Barrier>,
    /// Every wave, for how many run at once. Too many to print.
    #[serde(skip)]
    pub waves: Waves,
    /// The shader clock, on average over the capture, in MHz. 0 where the
    /// trace has too few timestamps to tell.
    pub clock_mhz: f64,
}

/// Waves as columns: a capture has hundreds of thousands.
#[derive(Debug, Default)]
pub struct Waves {
    /// In µs. `f32` tells less than a ns apart over a frame.
    pub start: Vec<f32>,
    pub end: Vec<f32>,
    /// Index into [`Capture::events`], or [`Waves::NO_EVENT`].
    pub event: Vec<u32>,
    pub engine: Vec<u8>,
}

impl Waves {
    pub const NO_EVENT: u32 = u32::MAX;

    pub fn len(&self) -> usize {
        self.start.len()
    }

    pub fn is_empty(&self) -> bool {
        self.start.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Barrier {
    pub queue: Queue,
    /// When the command processor began and ended it, in µs.
    pub start: f64,
    pub end: f64,
    pub label: usize,
    pub reason: Reason,
    pub waits: Waits,
    pub caches: Caches,
    pub transitions: u32,
    /// The transitions which rewrote their image.
    pub rewrites: u32,
}

#[derive(Debug, Serialize)]
pub struct Event {
    pub queue: Queue,
    pub api: &'static str,
    #[serde(skip)]
    pub kind: Api,
    /// When the command processor reached the event, in µs.
    pub issued: f64,
    pub label: usize,
    /// Threads per group of a dispatch, when the driver recorded them.
    pub threads: Option<[u32; 3]>,
    /// The pipeline it ran, if the capture has its code object.
    pub pipeline: Option<usize>,
    pub dispatches: u32,
    pub waves: u64,
    /// The first wave's start and the last wave's end, in µs.
    pub span: Option<(f64, f64)>,
    /// The lifetimes of all its waves, summed, in µs.
    pub wave_time: f64,
    /// Whether its waves were given to it by time alone (graphics).
    pub approximate: bool,
    /// Waves of it whose instructions the trace followed.
    pub traced_waves: u32,
    /// Where those waves spent their time, by instruction, most first.
    /// Only read when asked for ([`Options::instructions`]).
    pub instructions: Vec<Instruction>,
}

/// One instruction of an event's pipeline, over its traced waves.
#[derive(Debug, Serialize)]
pub struct Instruction {
    /// The hardware stage whose code it is in (`cs`, `gs`, `ps`...).
    pub stage: &'static str,
    /// Its byte offset in the pipeline's code.
    pub offset: u64,
    /// How often a traced wave issued it.
    pub hits: u64,
    /// Shader clocks from the wave's previous instruction (or its start)
    /// to this one being issued, summed: the time waiting for it.
    pub cycles: u64,
}

/// What to read besides event times.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// Follow the instructions of traced waves through their code, for
    /// [`Event::instructions`]. Needs a capture with instruction tracing.
    pub instructions: bool,
}

impl Event {
    /// How long it ran, in µs: from its first wave's start to its last
    /// wave's end. Events overlapping each count the overlap.
    pub fn duration(&self) -> f64 {
        self.span.map_or(0.0, |(start, end)| end - start)
    }
}

/// How far the reading can be trusted.
#[derive(Debug, Default, Serialize)]
pub struct Checks {
    /// Packets the trace lost because its buffer overflowed.
    pub lost_packets: u64,
    /// Shader engines whose stream has a token this reader doesn't know,
    /// with the byte it stopped at: their waves after it are missing.
    pub cut_streams: Vec<(usize, usize)>,
    /// Markers with an identifier this reader doesn't know.
    pub unknown_markers: u64,
    /// Shader engines whose count of launched dispatches differs from the
    /// dispatches the command processor issued: (engine, launched, issued).
    pub dispatch_mismatches: Vec<(usize, u32, u32)>,
    pub wave_ends_without_start: u64,
    pub waves_running_at_end: u64,
    /// Waves of work issued before the first marker of the capture.
    pub waves_before_first_event: u64,
    /// Traced waves whose walk through their code lost step with the
    /// trace: a wait or conditional branch without its token, or a jump
    /// to an address in registers. Their instructions up to there count.
    pub lost_waves: u64,
}

impl Checks {
    pub fn clean(&self) -> bool {
        self.lost_packets == 0
            && self.cut_streams.is_empty()
            && self.unknown_markers == 0
            && self.dispatch_mismatches.is_empty()
            && self.wave_ends_without_start == 0
    }
}

#[derive(Debug)]
pub enum Error {
    Rdf(rdf::Error),
    NoThreadTrace,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Rdf(error) => error.fmt(f),
            Error::NoThreadTrace => write!(f, "the capture has no thread trace (SqttData)"),
        }
    }
}

/// Maps the clock of a shader engine to µs of the GPU timestamp, through
/// the samples of the timestamp in its stream.
struct Clock {
    /// (shader clock, µs), increasing in both.
    samples: Vec<(f64, f64)>,
}

impl Clock {
    fn new(samples: &[(u64, u64)], timestamp_hz: f64) -> Self {
        let mut out: Vec<(f64, f64)> = Vec::with_capacity(samples.len());
        // The timestamp has 36 bits in the token: unwrap it.
        let mut wraps = 0u64;
        let mut last = 0u64;
        for &(clock, stamp) in samples {
            if stamp < last && last - stamp > 1 << 35 {
                wraps += 1 << 36;
            }
            last = stamp;
            let us = (stamp + wraps) as f64 * 1e6 / timestamp_hz;
            match out.last_mut() {
                // Two samples at one clock, or out of order: average them,
                // as rocprof-trace-decoder does.
                Some(back) if back.0 >= clock as f64 || back.1 >= us => {
                    back.0 = (back.0 + clock as f64) / 2.0;
                    back.1 = (back.1 + us) / 2.0;
                }
                _ => out.push((clock as f64, us)),
            }
        }
        Self { samples: out }
    }

    /// Shader clocks per µs from the first sample to the last.
    fn mhz(&self) -> f64 {
        match self.samples.as_slice() {
            [first, .., last] => (last.0 - first.0) / (last.1 - first.1),
            _ => 0.0,
        }
    }

    fn us(&self, clock: u64) -> f64 {
        let clock = clock as f64;
        let s = &self.samples;
        match s.len() {
            0 => clock,
            1 => s[0].1 + (clock - s[0].0) / 1e3,
            n => {
                let i = s.partition_point(|&(c, _)| c <= clock).clamp(1, n - 1);
                let (c0, t0) = s[i - 1];
                let (c1, t1) = s[i];
                t0 + (clock - c0) * (t1 - t0) / (c1 - c0)
            }
        }
    }
}

/// Who a wave worked for.
#[derive(Clone, Copy)]
enum Owner {
    /// The `index`-th dispatch launched on `queue`.
    Dispatch {
        queue: Queue,
        index: u32,
    },
    Graphics,
    /// A compute wave from before the first dispatch of the trace.
    Unknown,
}

struct Wave {
    start: u64,
    end: u64,
    owner: Owner,
}

/// A wave whose instructions the trace reports.
struct TracedWave {
    /// Index in `Engine::waves`.
    wave: usize,
    /// Its hardware stage, to find its entry point.
    stage: u32,
    steps: std::ops::Range<usize>,
}

/// One instruction a traced wave issued, and when.
#[derive(Clone, Copy)]
pub(crate) struct Step {
    pub clock: u64,
    pub issued: Issued,
}

/// What one shader engine's stream says.
#[derive(Default)]
struct Engine {
    realtime: Vec<(u64, u64)>,
    /// Marker dwords per queue, with the clock they arrived at.
    markers: BTreeMap<Queue, Vec<(u64, u32)>>,
    /// When the command processor issued each dispatch, per queue.
    issued: BTreeMap<Queue, Vec<u64>>,
    /// Dispatches launched on this engine so far, per queue.
    launched: BTreeMap<Queue, u32>,
    /// Dispatches issued so far, per queue: stands in for `launched` on
    /// queues whose launches this engine doesn't log (async compute, such
    /// as the task shaders AMD runs beside a mesh shader draw).
    issued_so_far: BTreeMap<Queue, u32>,
    waves: Vec<Wave>,
    /// Waves of the unit whose instructions were traced.
    traced: Vec<TracedWave>,
    /// The instructions of traced waves, each wave's in a run.
    steps: Vec<Step>,
    lost: u64,
    cut_at: Option<usize>,
    wave_ends_without_start: u64,
    running_at_end: u64,
}

fn read_engine(stream: &[u8], instructions: bool) -> Engine {
    let mut engine = Engine::default();
    // Waves running now, by slot: their start and owner.
    let mut running: HashMap<u32, (u64, Owner)> = HashMap::new();
    // The unit whose instructions are traced: (shader array, WGP, SIMD).
    let mut unit = None;
    // Traced waves running now, by wave slot: their stage and steps.
    let mut traced: HashMap<u32, (u32, Vec<Step>)> = HashMap::new();
    let mut tokens = sqtt::Tokens::new(stream);
    while let Some(packet) = tokens.next() {
        let bits = packet.bits;
        let mut step = |wave: u32, issued: Issued| {
            if let Some((_, steps)) = traced.get_mut(&wave) {
                steps.push(Step {
                    clock: packet.clock,
                    issued,
                });
            }
        };
        match packet.token {
            Token::Header => unit = Some(field::traced_unit(bits)),
            Token::Timestamp => {
                if let Some(stamp) = packet.realtime() {
                    engine.realtime.push((packet.clock, stamp));
                }
                engine.lost += packet.lost() as u64;
            }
            Token::Reg => {
                let (queue, compute, register, value) = field::reg(bits);
                if compute {
                    if register == DISPATCH_INITIATOR && value & 1 == 1 {
                        *engine.launched.entry(queue).or_default() += 1;
                    }
                } else if register == marker::USERDATA_2 || register == marker::USERDATA_3 {
                    engine
                        .markers
                        .entry(queue)
                        .or_default()
                        .push((packet.clock, value));
                }
            }
            Token::RegInit => {
                if let Some((queue, _)) = field::dispatch_initiator(bits) {
                    engine.issued.entry(queue).or_default().push(packet.clock);
                    *engine.issued_so_far.entry(queue).or_default() += 1;
                }
            }
            Token::WaveStart => {
                let owner = if field::wave_start_async(bits) {
                    let pipe = field::wave_start_pipe(bits);
                    dispatch(&engine, (1, pipe))
                } else if field::wave_start_stage(bits) == STAGE_COMPUTE {
                    dispatch(&engine, (0, 0))
                } else {
                    Owner::Graphics
                };
                let slot = field::wave_start_slot(bits);
                running.insert(slot, (packet.clock, owner));
                if instructions && unit == Some(field::slot_unit(slot)) {
                    // Async compute waves, such as task shaders, run the
                    // compute stage of their pipeline.
                    let stage = if field::wave_start_async(bits) {
                        STAGE_COMPUTE
                    } else {
                        field::wave_start_stage(bits)
                    };
                    traced.insert(slot >> 6, (stage, Vec::new()));
                }
            }
            Token::WaveEnd => {
                let slot = field::wave_end_slot(bits);
                match running.remove(&slot) {
                    Some((start, owner)) => {
                        if unit == Some(field::slot_unit(slot))
                            && let Some((stage, steps)) = traced.remove(&(slot >> 6))
                        {
                            let first = engine.steps.len();
                            engine.steps.extend(steps);
                            engine.traced.push(TracedWave {
                                wave: engine.waves.len(),
                                stage,
                                steps: first..engine.steps.len(),
                            });
                        }
                        engine.waves.push(Wave {
                            start,
                            end: packet.clock,
                            owner,
                        });
                    }
                    None => engine.wave_ends_without_start += 1,
                }
            }
            Token::Inst => {
                let (wave, op) = field::inst(bits);
                if let Some(issued) = Issued::of_inst(op) {
                    step(wave, issued);
                }
            }
            Token::ValuInst => step(field::inst_wave(bits), Issued::Valu),
            Token::ImmOne => step(field::inst_wave(bits), Issued::Immediate),
            Token::Immediate => {
                let mask = field::immediate_mask(bits);
                for wave in (0..16).filter(|w| mask >> w & 1 == 1) {
                    step(wave, Issued::Immediate);
                }
            }
            Token::Unknown => engine.cut_at = Some(tokens.position() / 8),
            _ => {}
        }
    }
    // Every engine names a unit in its header, but only those chosen for
    // instruction tracing report instructions.
    if engine.steps.is_empty() {
        engine.traced.clear();
    }
    engine.running_at_end = running.len() as u64;
    engine
}

/// The dispatch a compute wave starting now on `queue` belongs to: the
/// last one launched, or issued where launches aren't logged.
fn dispatch(engine: &Engine, queue: Queue) -> Owner {
    let count = engine
        .launched
        .get(&queue)
        .or_else(|| engine.issued_so_far.get(&queue));
    match count {
        Some(&n) if n > 0 => Owner::Dispatch {
            queue,
            index: n - 1,
        },
        _ => Owner::Unknown,
    }
}

/// Reads the capture in `file`, the bytes of an `.rgp`.
pub fn read(file: &[u8]) -> Result<Capture, Error> {
    read_with(file, Options::default())
}

pub fn read_with(file: &[u8], options: Options) -> Result<Capture, Error> {
    let chunks = rdf::chunks(file).map_err(Error::Rdf)?;
    let asic = chunks
        .iter()
        .find(|c| c.id == "AsicInfo" && c.data.len() >= 32);
    let timestamp_hz = asic
        .map(|c| rdf::u64_at(file, c.data.start + 24))
        .filter(|&hz| hz != 0)
        .unwrap_or(100_000_000) as f64;
    let device = asic.map_or_else(String::new, |c| printable_run(&file[c.data.clone()]));
    let limits = asic.map_or_else(Limits::default, |c| Limits::read(&file[c.data.clone()]));
    let pipelines = pipeline::read_all(file, &chunks);

    let engines: Vec<Engine> = chunks
        .iter()
        .filter(|c| c.id == "SqttData")
        .map(|c| read_engine(&file[c.data.clone()], options.instructions))
        .collect();
    if engines.is_empty() {
        return Err(Error::NoThreadTrace);
    }
    let clocks: Vec<Clock> = engines
        .iter()
        .map(|e| Clock::new(&e.realtime, timestamp_hz))
        .collect();
    let mut checks = Checks::default();
    for (index, engine) in engines.iter().enumerate() {
        checks.lost_packets += engine.lost;
        if let Some(at) = engine.cut_at {
            checks.cut_streams.push((index, at));
        }
        checks.wave_ends_without_start += engine.wave_ends_without_start;
        checks.waves_running_at_end += engine.running_at_end;
    }

    // Markers come from the engine which got the most of them (all of them
    // see the command processor's writes, unless a stream was cut short).
    let (marker_engine, main) = engines
        .iter()
        .enumerate()
        .max_by_key(|(_, e)| e.markers.values().map(Vec::len).sum::<usize>())
        .unwrap();
    let main_clock = &clocks[marker_engine];

    let mut events = Vec::new();
    let mut barriers: Vec<Barrier> = Vec::new();
    let mut labels: Vec<Vec<String>> = Vec::new();
    let mut label_index: HashMap<Vec<String>, usize> = HashMap::new();
    for (&queue, dwords) in &main.markers {
        let mut stack: Vec<String> = Vec::new();
        let mut label_of = |stack: &Vec<String>| {
            *label_index.entry(stack.clone()).or_insert_with(|| {
                labels.push(stack.clone());
                labels.len() - 1
            })
        };
        // The barrier the markers are in, whose end is still to come.
        let mut open: Option<Barrier> = None;
        // The API hash of the bound graphics and compute pipeline.
        let mut bound = [0u64; 2];
        for m in marker::parse(dwords) {
            match m.kind {
                Kind::Push(name) => stack.push(name),
                Kind::Pop => {
                    stack.pop();
                }
                Kind::Unknown(_) => checks.unknown_markers += 1,
                Kind::Bind { compute, hash } => bound[compute as usize] = hash,
                Kind::Event { api, threads, .. } => {
                    let label = label_of(&stack);
                    let compute = api.is_dispatch() || threads.is_some();
                    let hash = bound[compute as usize];
                    events.push(Event {
                        pipeline: pipelines.iter().position(|p| p.api_hash == hash),
                        queue,
                        api: api.name(),
                        kind: api,
                        issued: main_clock.us(m.clock),
                        label,
                        threads,
                        dispatches: 0,
                        waves: 0,
                        span: None,
                        wave_time: 0.0,
                        approximate: false,
                        traced_waves: 0,
                        instructions: Vec::new(),
                    });
                }
                Kind::BarrierStart { reason } => {
                    let start = main_clock.us(m.clock);
                    open = Some(Barrier {
                        queue,
                        start,
                        end: start,
                        label: label_of(&stack),
                        reason,
                        waits: Waits::default(),
                        caches: Caches::default(),
                        transitions: 0,
                        rewrites: 0,
                    });
                }
                Kind::LayoutTransition { rewrites } => {
                    if let Some(barrier) = &mut open {
                        barrier.rewrites += rewrites as u32;
                    }
                }
                Kind::BarrierEnd {
                    waits,
                    caches,
                    transitions,
                } => {
                    // Without a start, it began before the capture.
                    if let Some(barrier) = open.take() {
                        barriers.push(Barrier {
                            end: main_clock.us(m.clock),
                            waits,
                            caches,
                            transitions,
                            ..barrier
                        });
                    }
                }
                Kind::CommandBufferStart
                | Kind::CommandBufferEnd
                | Kind::Trigger(_)
                | Kind::ObjectName(_)
                | Kind::GeneralApi => {}
            }
        }
    }
    barriers.sort_by(|a, b| a.start.total_cmp(&b.start));
    events.sort_by(|a, b| a.issued.total_cmp(&b.issued));
    // The events of each queue, in order.
    let mut queue_events: BTreeMap<Queue, Vec<(f64, usize)>> = BTreeMap::new();
    for (index, event) in events.iter().enumerate() {
        queue_events
            .entry(event.queue)
            .or_default()
            .push((event.issued, index));
    }

    // The event each dispatch belongs to, per queue.
    let mut owners: BTreeMap<Queue, Vec<Option<usize>>> = BTreeMap::new();
    // Mesh shader draws whose task shaders AMD runs on an async compute
    // queue of their own, which has no markers.
    let task_draws: Vec<(f64, usize)> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| e.queue == (0, 0) && e.kind.is_mesh_draw())
        .map(|(i, e)| (e.issued, i))
        .collect();
    for (&queue, issued) in &main.issued {
        let own = owners.entry(queue).or_default();
        for &clock in issued {
            let at = main_clock.us(clock);
            let owner = match queue_events.get(&queue) {
                // The last event marked before the dispatch was issued.
                Some(list) => {
                    let k = list.partition_point(|&(t, _)| t <= at);
                    k.checked_sub(1).map(|k| list[k].1)
                }
                // The task shaders of the mesh draw issued closest to it:
                // the compute queue may run ahead of the graphics one.
                None => task_draws
                    .iter()
                    .min_by(|a, b| (a.0 - at).abs().total_cmp(&(b.0 - at).abs()))
                    .map(|&(_, i)| i),
            };
            if let Some(i) = owner {
                events[i].dispatches += 1;
                events[i].approximate |= !queue_events.contains_key(&queue);
            }
            own.push(owner);
        }
    }
    for (index, engine) in engines.iter().enumerate() {
        for (&queue, issued) in &main.issued {
            let Some(&launched) = engine.launched.get(&queue) else {
                continue;
            };
            if launched != issued.len() as u32 && engine.cut_at.is_none() {
                checks
                    .dispatch_mismatches
                    .push((index, launched, issued.len() as u32));
            }
        }
    }

    // Graphics waves go to the last graphics event issued before them.
    let graphics: Vec<(f64, usize)> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            e.queue == (0, 0)
                && !e.kind.is_bookkeeping()
                && (e.kind.is_draw() || (e.dispatches == 0 && !e.kind.is_dispatch()))
        })
        .map(|(i, e)| (e.issued, i))
        .collect();

    let mut intervals: Vec<(f64, f64, u32, u8)> = Vec::new();
    // The event of each wave, per engine.
    let mut wave_events: Vec<Vec<Option<usize>>> = Vec::with_capacity(engines.len());
    for (index, (engine, clock)) in engines.iter().zip(&clocks).enumerate() {
        let mut of_waves = Vec::with_capacity(engine.waves.len());
        for wave in &engine.waves {
            let (start, end) = (clock.us(wave.start), clock.us(wave.end));
            let owner = match wave.owner {
                Owner::Dispatch { queue, index } => owners
                    .get(&queue)
                    .and_then(|own| own.get(index as usize).copied().flatten()),
                Owner::Graphics => {
                    let k = graphics.partition_point(|&(t, _)| t <= start);
                    k.checked_sub(1).map(|k| graphics[k].1)
                }
                Owner::Unknown => None,
            };
            of_waves.push(owner);
            let event = owner.map_or(Waves::NO_EVENT, |owner| owner as u32);
            intervals.push((start, end, event, index as u8));
            let Some(owner) = owner else {
                checks.waves_before_first_event += 1;
                continue;
            };
            let event = &mut events[owner];
            event.waves += 1;
            event.wave_time += end - start;
            event.approximate |= matches!(wave.owner, Owner::Graphics);
            event.span = Some(match event.span {
                None => (start, end),
                Some((s, e)) => (s.min(start), e.max(end)),
            });
        }
        wave_events.push(of_waves);
    }
    if options.instructions {
        follow_instructions(&engines, &wave_events, &mut events, &pipelines, &mut checks);
    }
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut busy: Vec<(f64, f64)> = Vec::new();
    for &(start, end, ..) in &intervals {
        match busy.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => busy.push((start, end)),
        }
    }

    // Times from the first wave of the capture.
    let origin = busy.first().map_or(0.0, |b| b.0);
    for event in &mut events {
        event.issued -= origin;
        event.span = event.span.map(|(s, e)| (s - origin, e - origin));
    }
    for b in &mut busy {
        b.0 -= origin;
        b.1 -= origin;
    }
    for barrier in &mut barriers {
        barrier.start -= origin;
        barrier.end -= origin;
    }
    let waves = Waves {
        start: intervals.iter().map(|w| (w.0 - origin) as f32).collect(),
        end: intervals.iter().map(|w| (w.1 - origin) as f32).collect(),
        event: intervals.iter().map(|w| w.2).collect(),
        engine: intervals.iter().map(|w| w.3).collect(),
    };
    // The first timestamp of the trace sits where its clock starts: the
    // counters' samples are placed against it.
    let counters = engines[marker_engine]
        .realtime
        .first()
        .and_then(|&(_, stamp)| {
            let stamp_us = stamp as f64 * 1e6 / timestamp_hz;
            Counters::read(file, &chunks, timestamp_hz, (stamp, stamp_us))
        })
        .map(|mut counters| {
            counters.shift(origin);
            counters
        });

    Ok(Capture {
        device,
        shader_engines: engines.len(),
        events,
        labels,
        busy,
        pipelines,
        limits,
        checks,
        counters,
        barriers,
        waves,
        clock_mhz: main_clock.mhz(),
    })
}

/// The first run of 8 or more printable characters: the ASIC's name.
fn printable_run(bytes: &[u8]) -> String {
    let mut start = 0;
    for (i, &b) in bytes.iter().chain([0u8].iter()).enumerate() {
        if !(b' '..=b'~').contains(&b) {
            if i - start >= 8 {
                return String::from_utf8_lossy(&bytes[start..i]).into_owned();
            }
            start = i + 1;
        }
    }
    String::new()
}

/// Walks the code of each traced wave along its instruction tokens, and
/// sums per instruction how often it was issued and how long it waited.
fn follow_instructions(
    engines: &[Engine],
    wave_events: &[Vec<Option<usize>>],
    events: &mut [Event],
    pipelines: &[Pipeline],
    checks: &mut Checks,
) {
    // Per event: (stage, offset) -> (hits, cycles).
    let mut sums: HashMap<usize, HashMap<(&'static str, u64), (u64, u64)>> = HashMap::new();
    for (engine, of_waves) in engines.iter().zip(wave_events) {
        for traced in &engine.traced {
            let Some(event) = of_waves[traced.wave] else {
                continue;
            };
            let stage = stage_name(traced.stage);
            let code = events[event]
                .pipeline
                .map(|p| &pipelines[p])
                .and_then(|p| Some((p, p.entry(stage)?)));
            // Driver work such as render pass clears binds no pipeline.
            let Some((pipeline, entry)) = code else {
                continue;
            };
            let sum = sums.entry(event).or_default();
            let start = engine.waves[traced.wave].start;
            let steps = &engine.steps[traced.steps.clone()];
            let lost = walk(&pipeline.text, entry, start, steps, |offset, cycles| {
                let entry = sum.entry((stage, offset)).or_default();
                entry.0 += 1;
                entry.1 += cycles;
            });
            if lost {
                checks.lost_waves += 1;
            } else {
                events[event].traced_waves += 1;
            }
        }
    }
    for (event, sum) in sums {
        let mut list: Vec<Instruction> = sum
            .into_iter()
            .map(|((stage, offset), (hits, cycles))| Instruction {
                stage,
                offset,
                hits,
                cycles,
            })
            .collect();
        list.sort_by(|a, b| b.cycles.cmp(&a.cycles).then(a.offset.cmp(&b.offset)));
        events[event].instructions = list;
    }
}

/// Walks a traced wave through `code` from `entry`, matching each of its
/// `steps` to the instruction that reported it, as rocprof-trace-decoder
/// stitches waves (`source/stitch/stitch.cpp`). Calls `found` with each
/// matched instruction's offset and the clocks since the wave's previous
/// step (or its `start`): the time it waited to issue. Returns whether the
/// walk lost step with the trace before its end.
pub(crate) fn walk(
    code: &[u8],
    entry: u64,
    start: u64,
    steps: &[Step],
    mut found: impl FnMut(u64, u64),
) -> bool {
    /// Instructions passed without a token in a row before giving up.
    const MOST_UNMATCHED: u32 = 1000;
    let mut pc = entry;
    let mut last = start;
    let mut steps = steps.iter().peekable();
    // Immediates taken by other instructions: an `s_waitcnt` later takes
    // that instruction's token in turn.
    let mut owed = 0u32;
    let mut unmatched = 0;
    while let Some(step) = steps.peek() {
        let Some(length) = code.get(pc as usize..).and_then(isa::length) else {
            return true;
        };
        let after = pc + length as u64;
        let (next, matched) = match (isa::class(&code[pc as usize..], pc, length), step.issued) {
            (Class::Silent, _) => (after, false),
            // Where to is in registers, which the trace doesn't say.
            (Class::Indirect, _) => return true,
            (Class::Branch { target, .. }, Issued::Taken) => (target, true),
            (Class::Branch { .. }, Issued::NotTaken) => (after, true),
            // `s_branch` reports as a scalar instruction.
            (
                Class::Branch {
                    target,
                    conditional: false,
                },
                _,
            ) => (target, true),
            (
                Class::Branch {
                    conditional: true, ..
                },
                _,
            ) => return true,
            (Class::Salu, Issued::Salu)
            | (Class::Smem, Issued::Smem)
            | (Class::Vmem, Issued::Vmem)
            | (Class::Lds, Issued::Lds)
            | (Class::Valu, Issued::Valu)
            | (Class::Immediate | Class::Wait, Issued::Immediate) => (after, true),
            (Class::Smem | Class::Vmem | Class::Lds | Class::Valu, Issued::Immediate) => {
                owed += 1;
                (after, true)
            }
            (Class::Wait, _) if owed > 0 => {
                owed -= 1;
                (after, true)
            }
            // A wait always reports: the walk is out of step.
            (Class::Wait, _) => return true,
            // The instruction reported nothing.
            _ => (after, false),
        };
        if matched {
            found(pc, step.clock.saturating_sub(last));
            last = step.clock;
            steps.next();
            unmatched = 0;
        } else {
            unmatched += 1;
            if unmatched > MOST_UNMATCHED {
                return true;
            }
        }
        pc = next;
    }
    false
}

/// The name PAL gives the hardware stage a wave ran on.
fn stage_name(stage: u32) -> &'static str {
    match stage {
        STAGE_COMPUTE => "cs",
        2 => "gs",
        3 => "es",
        4 => "hs",
        5 => "ls",
        // Pixel shader waves show 0 and 7, by their wave counts.
        _ => "ps",
    }
}
