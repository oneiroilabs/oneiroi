//! Runs a benchmark and captures it with the command line of the Radeon
//! Developer Panel, unattended.
//!
//! First the benchmark alone, for its timestamps. Then once for every
//! capture, with counters, and a last time with instruction tracing. The
//! clocks are held stable for all of it and handed back in the end.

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
    pub times: Option<PathBuf>,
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

pub fn drive(job: &Job) -> Result<Files, String> {
    std::fs::create_dir_all(&job.out).map_err(|error| format!("{}: {error}", job.out.display()))?;
    let stable = Stable::hold(job)?;
    let clocks = match &stable {
        Some(_) => Clocks::Stable,
        None => {
            eprintln!("the panel did not hold the clocks: numbers will vary more");
            Clocks::Normal
        }
    };
    let times = job.out.join("times.json");
    remove(&times)?;
    let status = Command::new(&job.benchmark)
        .args(&job.args)
        .env(TIMES, &times)
        .env_remove(HOLD)
        .status()
        .map_err(|error| format!("{}: {error}", job.benchmark.display()))?;
    if !status.success() {
        return Err(format!("{} failed: {status}", job.benchmark.display()));
    }
    let details = std::iter::repeat_n(Detail::Counters, job.captures as usize);
    let captures = details
        .chain([Detail::Instructions])
        .enumerate()
        .map(|(index, detail)| {
            let target = job.out.join(format!("capture-{index}.rgp"));
            eprintln!("capturing {}", target.display());
            capture(job, detail, &target).map(|()| target)
        })
        .collect::<Result<_, _>>()?;
    Ok(Files {
        // Devices without timestamps write none.
        times: times.exists().then_some(times),
        captures,
        clocks,
    })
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
