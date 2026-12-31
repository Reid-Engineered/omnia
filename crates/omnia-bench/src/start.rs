//! `bench start`: process start to first presented frame (B1, B2).
//!
//! Each run spawns this executable as `start-child`, which opens the window and prints
//! [`READY_LINE`] once its first frame has been drawn and presented. The time is measured
//! in the parent from just before `spawn` to reading that line, so it includes process
//! creation, loading, GPUI and DirectX start-up and the first frame.

use crate::compare::SCHEMA;
use crate::harness::{READY_LINE, WINDOW_LINE};
use crate::scene::Sheet;
use crate::stats::round;
use crate::ui;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const CHILD_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug)]
pub struct StartConfig {
    pub size: (f32, f32),
    pub sheet: Sheet,
    pub runs: u32,
    /// UB1: the child mounts the full shell (`Shell` + `Workspace`) on an empty sheet.
    pub shell: bool,
    /// U3.8 (UB1): the child opens Home over this many seeded recent files.
    pub home_recent: Option<usize>,
    /// U9.5 (UB1): saved projects at the UK19 scan limits; only with `home_recent`.
    pub home_projects: usize,
}

pub fn start(config: StartConfig) -> Result<Value, String> {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let mut samples_ms = Vec::with_capacity(config.runs as usize);
    let seed = config
        .home_recent
        .map(|recent| ui::HomeSeed::new(recent, config.home_projects))
        .transpose()?;
    let mut windows = Vec::new();
    for run in 0..config.runs {
        let size = format!("{}x{}", config.size.0, config.size.1);
        let mut args = vec![
            "start-child",
            "--sheet",
            config.sheet.name(),
            "--size",
            &size,
        ];
        if config.shell {
            args.push("--shell");
        }
        // A fresh state directory per run, written before the timed spawn.
        let state_dir = seed.as_ref().map(ui::HomeSeed::materialize).transpose()?;
        let recent_text = config.home_recent.map(|n| n.to_string());
        let projects_text = config.home_projects.to_string();
        if let (Some(dir), Some(recent)) = (&state_dir, &recent_text) {
            args.extend(["--home", "--recent", recent]);
            args.extend(["--projects", &projects_text, "--state"]);
            args.push(dir.root().to_str().ok_or("state directory is not UTF-8")?);
        }
        let begin = Instant::now();
        let mut child = Command::new(&exe)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("spawn start-child: {e}"))?;
        let stdout = child.stdout.take().ok_or("child has no stdout")?;
        let (tx, rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut facts = None;
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if line.trim() == READY_LINE {
                    let _ = tx.send(Instant::now());
                } else if let Some(json) = line.strip_prefix(WINDOW_LINE) {
                    facts = serde_json::from_str::<Value>(json).ok();
                }
            }
            facts
        });
        let ready = match rx.recv_timeout(CHILD_TIMEOUT) {
            Ok(at) => at,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "run {run}: no first frame within {CHILD_TIMEOUT:?}"
                ));
            }
        };
        samples_ms.push(ready.duration_since(begin).as_secs_f64() * 1000.0);
        wait_for_exit(&mut child, run)?;
        let facts = reader.join().map_err(|_| "the stdout reader panicked")?;
        if config.shell || config.home_recent.is_some() {
            windows.push(facts.ok_or(format!("run {run}: start-child described no window"))?);
        }
    }

    let mut sorted = samples_ms.clone();
    sorted.sort_by(f64::total_cmp);
    let median = median(&sorted).ok_or("no runs")?;
    Ok(json!({
        "schema": SCHEMA,
        "kind": "start",
        "config": {
            "sheet": config.sheet.name(),
            "shell": config.shell,
            "home": config.home_recent.is_some(),
            "recent": config.home_recent,
            "projects": config.home_projects,
            "designs_per_project": ui::PROJECT_LIMITS.designs,
            "entries_per_project": ui::PROJECT_LIMITS.entries,
            "preview_primitives": seed.as_ref().map(ui::HomeSeed::preview_primitives),
            "runs": config.runs,
            "window_logical": [config.size.0, config.size.1],
        },
        "environment": {
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "logical_cpus": std::thread::available_parallelism().map_or(0, |n| n.get()),
        },
        // One entry per run, as the child saw its window; empty for a plain sheet.
        "windows": windows,
        "samples_ms": samples_ms.iter().map(|&s| round(s)).collect::<Vec<_>>(),
        "metrics": {
            "start_ms": {
                "median": round(median),
                "max": round(*sorted.last().unwrap_or(&median)),
            },
        },
    }))
}

fn wait_for_exit(child: &mut Child, run: u32) -> Result<(), String> {
    let deadline = Instant::now() + CHILD_TIMEOUT;
    loop {
        match child.try_wait().map_err(|e| format!("wait: {e}"))? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => return Err(format!("run {run}: start-child exited with {status}")),
            None if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("run {run}: start-child did not quit"));
            }
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// Median of sorted samples; the mean of the middle two for an even count.
pub fn median(sorted: &[f64]) -> Option<f64> {
    let n = sorted.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(sorted[n / 2]),
        _ => Some((sorted[n / 2 - 1] + sorted[n / 2]) / 2.0),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn median() {
        assert_eq!(super::median(&[]), None);
        assert_eq!(super::median(&[1.0, 2.0, 9.0]), Some(2.0));
        assert_eq!(super::median(&[1.0, 2.0, 4.0, 9.0]), Some(3.0));
    }
}
