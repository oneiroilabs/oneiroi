//! Runs a benchmark and captures it with the command line of the Radeon
//! Developer Panel, unattended.
//!
//! First the benchmark alone, a few times, for its timestamps. Then once
//! for every capture, with counters, and a last time with instruction
//! tracing. The clocks are held stable for all of it and handed back in
//! the end.

use std::{
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use crate::{
    run::Clocks,
    times::{HOLD, TIMES},
};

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
    /// How long the benchmark draws before it is captured: until its
    /// shaders are compiled.
    pub warm: Duration,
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

pub struct Files {
    /// Empty on devices without timestamps.
    pub times: Vec<PathBuf>,
    pub captures: Vec<PathBuf>,
    pub clocks: Clocks,
}

/// How often to look whether a capture is there.
const LOOK: Duration = Duration::from_millis(200);
/// A capture which has not grown for this long is complete.
const SETTLED: Duration = Duration::from_secs(2);
/// How long the panel gets to change the clocks.
const CLOCKS: Duration = Duration::from_secs(3);

/// Kills its process when dropped, so none is left when a step fails.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // It may have exited on its own, which is fine too.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Holds the clocks until dropped.
struct Stable<'a> {
    job: &'a Job,
    panel: Option<Running>,
}

impl<'a> Stable<'a> {
    /// The panel may set them and exit, or have to stay for as long as
    /// they should hold: both work.
    fn hold(job: &'a Job) -> Result<Option<Self>, String> {
        let mut panel = Running(start(
            Command::new(&job.panel).args(clock_args(Clocks::Stable)),
        )?);
        let from = Instant::now();
        while from.elapsed() < CLOCKS {
            match panel.0.try_wait() {
                Ok(Some(status)) if !status.success() => return Ok(None),
                Ok(Some(_)) => break,
                _ => std::thread::sleep(LOOK),
            }
        }
        Ok(Some(Self {
            job,
            panel: Some(panel),
        }))
    }
}

impl Drop for Stable<'_> {
    fn drop(&mut self) {
        self.panel = None;
        let normal = start(Command::new(&self.job.panel).args(clock_args(Clocks::Normal)));
        match normal.map(Running) {
            Ok(mut panel) => {
                let from = Instant::now();
                while from.elapsed() < CLOCKS && matches!(panel.0.try_wait(), Ok(None)) {
                    std::thread::sleep(LOOK);
                }
            }
            Err(why) => eprintln!("the clocks may still be held stable: {why}"),
        }
    }
}

fn clock_args(clocks: Clocks) -> [&'static str; 4] {
    let mode = match clocks {
        Clocks::Normal => "normal",
        Clocks::Stable => "stable",
    };
    ["-m", "clocks", "--clock-mode", mode]
}

/// The arguments of the panel for one capture of `job` into `target`.
fn capture_args(job: &Job, detail: Detail, target: &Path) -> Vec<String> {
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
        &format!("--rgp-auto-capture=dispatch:1:{}", job.dispatches),
        "--rgp-auto-capture-delay",
        &job.warm.as_millis().to_string(),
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

/// Measures and captures each of `jobs`. Their starts take turns, there and
/// back again, so that a GPU which warms up slows all of them alike.
pub fn drive(jobs: &[Job]) -> Result<Vec<Files>, String> {
    let Some(first) = jobs.first() else {
        return Ok(Vec::new());
    };
    for job in jobs {
        std::fs::create_dir_all(&job.out)
            .map_err(|error| format!("{}: {error}", job.out.display()))?;
    }
    let stable = Stable::hold(first)?;
    let clocks = match &stable {
        Some(_) => Clocks::Stable,
        None => {
            eprintln!("the panel did not hold the clocks: numbers will vary more");
            Clocks::Normal
        }
    };
    let mut files: Vec<Files> = jobs
        .iter()
        .map(|_| Files {
            times: Vec::new(),
            captures: Vec::new(),
            clocks,
        })
        .collect();
    for start in 0..jobs.iter().map(|job| job.starts).max().unwrap_or(0) {
        let there = 0..jobs.len();
        let order: Vec<usize> = match start % 2 {
            0 => there.collect(),
            _ => there.rev().collect(),
        };
        for at in order.into_iter().filter(|&at| start < jobs[at].starts) {
            files[at].times.extend(time(&jobs[at], start)?);
        }
    }
    for (job, files) in jobs.iter().zip(&mut files) {
        let details = std::iter::repeat_n(Detail::Counters, job.captures as usize);
        for (index, detail) in details.chain([Detail::Instructions]).enumerate() {
            let target = job.out.join(format!("capture-{index}.rgp"));
            eprintln!("capturing {}", target.display());
            capture(job, detail, &target)?;
            files.captures.push(target);
        }
    }
    Ok(files)
}

/// Runs the benchmark on its own for its timestamps, if the device has any.
fn time(job: &Job, start: u32) -> Result<Option<PathBuf>, String> {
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

fn capture(job: &Job, detail: Detail, target: &Path) -> Result<(), String> {
    // One of an earlier run would pass for this one.
    remove(target)?;
    // The panel first: it has to be there when the driver looks for it.
    let mut panel = Running(start(
        Command::new(&job.panel).args(capture_args(job, detail, target)),
    )?);
    let hold = job.warm + job.patience;
    let _benchmark = Running(start(
        Command::new(&job.benchmark)
            .args(&job.args)
            .env(HOLD, hold.as_secs().max(1).to_string())
            .env_remove(TIMES),
    )?);
    let from = Instant::now();
    let mut size = 0;
    let mut grown = Instant::now();
    while from.elapsed() < hold {
        std::thread::sleep(LOOK);
        let now = std::fs::metadata(target).map_or(0, |file| file.len());
        if now != size {
            size = now;
            grown = Instant::now();
        } else if size > 0 && grown.elapsed() >= SETTLED {
            return Ok(());
        }
        if let Ok(Some(status)) = panel.0.try_wait() {
            // Done, or it gave up, which waiting would not change. It may
            // have written the file just now.
            let written = std::fs::metadata(target).is_ok_and(|file| file.len() > 0);
            return match (written, status.success()) {
                (true, true) => Ok(()),
                _ => Err(format!(
                    "the panel stopped without a capture ({status}); a RadeonDeveloperService left over from before has to be ended first"
                )),
            };
        }
    }
    Err(format!("no capture after {} s", hold.as_secs()))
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
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|error| format!("{}: {error}", command.get_program().display()))
}
