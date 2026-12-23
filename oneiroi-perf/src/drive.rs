//! Runs a benchmark and captures it with the command line of the Radeon
//! Developer Panel, unattended.
//!
//! First the benchmark alone, a few times, for its timestamps ([`time`]).
//! Then once for every capture, with counters, and a last time with
//! instruction tracing ([`capture`]). [`Held`] keeps the clocks stable for
//! all of it and hands them back in the end.

use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

use crate::{
    run::Clocks,
    times::{self, HOLD, STATE, TIMES},
};

#[derive(Clone)]
pub struct Job {
    /// The benchmark and its arguments.
    pub benchmark: PathBuf,
    pub args: Vec<String>,
    /// `RadeonDeveloperPanelCLI`.
    pub panel: PathBuf,
    /// Where captures and timestamps go.
    pub out: PathBuf,
    /// How often to start the benchmark for its timestamps.
    pub starts: u32,
    /// Captures with counters. One with instruction tracing comes on top.
    pub captures: u32,
    /// The dispatches a capture covers.
    pub dispatches: u32,
    /// How long the benchmark draws before it is captured, until its
    /// shaders are compiled. Without one, twice as long as it took to
    /// measure: it had compiled them by then. Longer if it says that it had
    /// not settled.
    pub warm: Option<Duration>,
    /// How long to wait for a capture after that.
    pub patience: Duration,
}

/// What a capture records besides waves.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detail {
    Counters = 0,
    Instructions = 1,
}

/// What [`time`] leaves behind.
#[derive(Default)]
pub struct Timed {
    /// Empty on devices without timestamps.
    pub times: Vec<PathBuf>,
    /// How long the slowest start took, from end to end.
    pub took: Duration,
}

/// The shortest time a benchmark draws before it is captured.
const LEAST_WARM: Duration = Duration::from_secs(3);
/// How often a capture is taken again: with twice the dispatches if it does
/// not hold a whole frame, and later if the benchmark had not settled.
const AGAIN: u32 = 3;
/// How often to look whether a capture is there.
const LOOK: Duration = Duration::from_millis(200);
/// A capture which has not grown for this long is complete.
const SETTLED: Duration = Duration::from_secs(2);
/// How long the panel gets to change the clocks.
const CLOCKS: Duration = Duration::from_secs(3);
/// What the panel says once it can find programs, about a second after it
/// started. It can not capture one which started before.
const READY: &str = "Capture API initialized";
/// How long it gets for that. A panel which words it another way was ready
/// by then as well.
const START: Duration = Duration::from_secs(5);
/// How long after that the benchmark starts, to be on the safe side.
const MARGIN: Duration = Duration::from_secs(1);

/// Kills its process when dropped, so none is left when a step fails.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // It may have exited on its own, which is fine too.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Holds the clocks of all GPUs until dropped: the panel only takes one at
/// a time, and the one which draws need not be the first.
pub struct Held {
    panel: PathBuf,
    panels: Vec<Running>,
}

impl Held {
    /// The panel may set them and exit, or have to stay for as long as
    /// they should hold: both work. `None` if it can not set them.
    pub fn stable(panel: &Path) -> Result<Option<Self>, String> {
        // Dropped on every way out, which frees the clocks held so far.
        let mut held = Self {
            panel: panel.into(),
            panels: Vec::new(),
        };
        for gpu in 0..gpus(panel)? {
            let mut running = Running(start(
                Command::new(panel).args(clock_args(Clocks::Stable, gpu)),
            )?);
            let given = wait(&mut running, CLOCKS);
            held.panels.push(running);
            if given == Some(false) {
                eprintln!("the panel did not hold the clocks: numbers will vary more");
                return Ok(None);
            }
        }
        Ok(Some(held))
    }

    /// How they are while `held` lives.
    pub fn clocks(held: &Option<Self>) -> Clocks {
        match held {
            Some(_) => Clocks::Stable,
            None => Clocks::Normal,
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        for gpu in 0..std::mem::take(&mut self.panels).len() {
            let args = clock_args(Clocks::Normal, gpu);
            match start(Command::new(&self.panel).args(args)).map(Running) {
                Ok(mut panel) => {
                    wait(&mut panel, CLOCKS);
                }
                Err(why) => eprintln!("the clocks may still be held stable: {why}"),
            }
        }
    }
}

/// Waits for `panel` to exit, at most as long as `most`, and says whether
/// it did well if it did.
fn wait(panel: &mut Running, most: Duration) -> Option<bool> {
    let from = Instant::now();
    loop {
        if let Ok(Some(status)) = panel.0.try_wait() {
            return Some(status.success());
        }
        if from.elapsed() >= most {
            return None;
        }
        std::thread::sleep(LOOK);
    }
}

/// How many GPUs the panel knows.
fn gpus(panel: &Path) -> Result<usize, String> {
    let info = Command::new(panel)
        .arg("--system-info")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|error| format!("{}: {error}", panel.display()))?;
    Ok(gpus_in(&String::from_utf8_lossy(&info.stdout)))
}

/// How many GPUs `info` lists, below a line like `GPUs (2):`. One if it
/// does not say.
fn gpus_in(info: &str) -> usize {
    info.lines()
        .find_map(|line| {
            let count = line.trim().strip_prefix("GPUs (")?;
            count.strip_suffix("):")?.parse().ok()
        })
        .unwrap_or(1)
}

fn clock_args(clocks: Clocks, gpu: usize) -> [String; 6] {
    let mode = match clocks {
        Clocks::Normal => "normal",
        Clocks::Stable => "stable",
    };
    let gpu = gpu.to_string();
    ["-m", "clocks", "--clock-mode", mode, "--gpu-index", &gpu].map(String::from)
}

/// How much a capture covers, and after how long.
#[derive(Clone, Copy)]
struct Span {
    dispatches: u32,
    warm: Duration,
}

/// The arguments of the panel for one capture of `job` into `target`.
fn capture_args(job: &Job, detail: Detail, span: Span, target: &Path) -> Vec<String> {
    let process = job.benchmark.file_stem().unwrap_or_default();
    let mut args: Vec<String> = [
        "-m",
        "profiling",
        "-p",
        &process.to_string_lossy(),
        "-o",
        &target.to_string_lossy(),
        "--rgp-capture-mode",
        "dispatch",
        &format!("--rgp-auto-capture=dispatch:1:{}", span.dispatches),
        "--rgp-auto-capture-delay",
        &span.warm.as_millis().to_string(),
    ]
    .map(String::from)
    .to_vec();
    args.push(
        match detail {
            Detail::Counters => "--rgp-counter-collection",
            Detail::Instructions => "--rgp-instruction-tracing",
        }
        .to_string(),
    );
    args
}

/// Measures each of `jobs`. Their starts take turns, there and back again,
/// so that a GPU which warms up slows all of them alike.
pub fn time(jobs: &[Job]) -> Result<Vec<Timed>, String> {
    for job in jobs {
        std::fs::create_dir_all(&job.out)
            .map_err(|error| format!("{}: {error}", job.out.display()))?;
    }
    let mut timed: Vec<Timed> = jobs.iter().map(|_| Timed::default()).collect();
    for start in 0..jobs.iter().map(|job| job.starts).max().unwrap_or(0) {
        let there = 0..jobs.len();
        let order: Vec<usize> = match start % 2 {
            0 => there.collect(),
            _ => there.rev().collect(),
        };
        for at in order.into_iter().filter(|&at| start < jobs[at].starts) {
            let from = Instant::now();
            let times = time_once(&jobs[at], start)?;
            timed[at].times.extend(times);
            timed[at].took = timed[at].took.max(from.elapsed());
        }
    }
    Ok(timed)
}

/// Runs the benchmark on its own for its timestamps, if the device has any.
fn time_once(job: &Job, start: u32) -> Result<Option<PathBuf>, String> {
    let times = job.out.join(format!("times-{start}.json"));
    remove(&times)?;
    let status = Command::new(&job.benchmark)
        .args(&job.args)
        .env(TIMES, &times)
        .env_remove(HOLD)
        .stdout(Stdio::null())
        .status()
        .map_err(|error| format!("{}: {error}", job.benchmark.display()))?;
    match status.success() {
        true => Ok(times.exists().then_some(times)),
        false => Err(format!("{} failed: {status}", job.benchmark.display())),
    }
}

/// Captures `job`, whose slowest start took as long as `took`. `missing`
/// counts the passes of a frame which are not in a capture. It is taken
/// again with more dispatches then, as the panel counts those and knows
/// nothing of frames, until none is missing or more brought nothing new: a
/// pass without any work is in no capture. One of a benchmark which had not
/// settled is taken again later.
pub fn capture(
    job: &Job,
    took: Duration,
    missing: &dyn Fn(&Path) -> Result<usize, String>,
) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(&job.out).map_err(|error| format!("{}: {error}", job.out.display()))?;
    let mut span = Span {
        dispatches: job.dispatches,
        warm: job.warm.unwrap_or((2 * took).max(LEAST_WARM)),
    };
    let details = std::iter::repeat_n(Detail::Counters, job.captures as usize);
    let mut captures = Vec::new();
    // How many passes captures lack for good.
    let mut never = 0;
    for (index, detail) in details.chain([Detail::Instructions]).enumerate() {
        let target = job.out.join(format!("capture-{index}.rgp"));
        let mut before = None;
        for left in (0..=AGAIN).rev() {
            eprintln!("capturing {}", target.display());
            let settled = capture_once(job, detail, span, &target)?;
            if let Some(after) = settled.filter(|&after| after > span.warm) {
                if left == 0 {
                    let warm = span.warm.as_secs_f64();
                    return Err(format!("it has not settled after {warm:.0} s"));
                }
                // How long it takes varies.
                span.warm = after * 3 / 2;
                let after = after.as_secs_f64();
                eprintln!("it only settled after {after:.0} s, capturing it again later");
                continue;
            }
            let lacks = missing(&target)?;
            if lacks <= never {
                break;
            }
            if before == Some(lacks) || left == 0 {
                eprintln!("{lacks} passes of a frame are not in {}", target.display());
                never = lacks;
                break;
            }
            before = Some(lacks);
            eprintln!("it lacks {lacks} passes of a frame, capturing more");
            // Those after it start with what was enough.
            span.dispatches *= 2;
        }
        captures.push(target);
    }
    Ok(captures)
}

/// Takes one capture into `target`, and after how long the benchmark had
/// settled, if it says so.
fn capture_once(
    job: &Job,
    detail: Detail,
    span: Span,
    target: &Path,
) -> Result<Option<Duration>, String> {
    // Those of an earlier run would pass for this one.
    let state = target.with_extension("state");
    remove(target)?;
    remove(&state)?;
    // The panel first: it has to be there when the driver looks for it.
    let mut panel = Running(spawn(
        Command::new(&job.panel)
            .args(capture_args(job, detail, span, target))
            .stdout(Stdio::piped()),
    )?);
    if ready(&mut panel) {
        std::thread::sleep(MARGIN);
    }
    let hold = span.warm + job.patience;
    let _benchmark = Running(start(
        Command::new(&job.benchmark)
            .args(&job.args)
            .env(HOLD, hold.as_secs().max(1).to_string())
            .env(STATE, &state)
            // Labels its passes, which is all a capture knows them by.
            .env("WGPU_DEBUG", "1")
            .env_remove(TIMES),
    )?);
    let from = Instant::now();
    let mut size = 0;
    let mut grown = Instant::now();
    let mut captured = false;
    let mut settled = None;
    while from.elapsed() < hold {
        std::thread::sleep(LOOK);
        let said = std::fs::read_to_string(&state);
        if settled.is_none() && said.as_deref().is_ok_and(|said| said == times::SETTLED) {
            settled = Some(from.elapsed());
        }
        if captured {
            // Still there only to say when it settles.
            match settled {
                Some(_) => return Ok(settled),
                None => continue,
            }
        }
        let now = std::fs::metadata(target).map_or(0, |file| file.len());
        if now != size {
            size = now;
            grown = Instant::now();
        } else if size > 0 && grown.elapsed() >= SETTLED {
            captured = true;
        }
        if let Ok(Some(status)) = panel.0.try_wait() {
            // Done, or it gave up, which waiting would not change. It may
            // have written the file just now.
            let written = std::fs::metadata(target).is_ok_and(|file| file.len() > 0);
            if !written || !status.success() {
                return Err(format!(
                    "the panel stopped without a capture ({status}); what it says is above. A RadeonDeveloperService left over from before has to be ended first"
                ));
            }
            captured = true;
        }
        // Not every benchmark says how far it is.
        if captured && (settled.is_some() || said.is_err()) {
            return Ok(settled);
        }
    }
    let hold = hold.as_secs();
    Err(match captured {
        true => format!("it has not settled after {hold} s"),
        false => format!("no capture after {hold} s"),
    })
}

/// Waits until `panel` says that it is ready, or for as long as it may
/// take, and whether it said so. What it prints is read until it exits, so
/// that it never waits for that.
fn ready(panel: &mut Running) -> bool {
    let Some(printed) = panel.0.stdout.take() else {
        return false;
    };
    let (send, said) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(printed).split(b'\n').map_while(Result::ok) {
            if String::from_utf8_lossy(&line).contains(READY) {
                let _ = send.send(());
            }
        }
    });
    // Gone without a word is an error as well, and nothing to wait for.
    said.recv_timeout(START).is_ok()
}

fn remove(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{}: {error}", path.display()))
        }
        _ => Ok(()),
    }
}

fn start(command: &mut Command) -> Result<Child, String> {
    spawn(command.stdout(Stdio::null()))
}

fn spawn(command: &mut Command) -> Result<Child, String> {
    command
        .stdin(Stdio::null())
        .spawn()
        .map_err(|error| format!("{}: {error}", command.get_program().display()))
}
