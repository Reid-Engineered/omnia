//! `bench`: the unattended benchmark harness. Run `bench help` for usage.

use omnia_bench::compare::compare;
use omnia_bench::driver::Script;
use omnia_bench::harness::{self, IdleConfig, RunConfig};
use omnia_bench::scene::Sheet;
use omnia_bench::sim::{self, SimConfig, SimEngineArg, SimTarget};
use omnia_bench::spike::SpikeError;
use omnia_bench::start::{self, StartConfig};
use omnia_bench::ui::{self, SHELL_WINDOW, ShellIdleConfig, ShellRunConfig, UiConfig, UiScript};
use omnia_bench::{CountingAlloc, stats::round};
use omnia_sim::EngineKind;
use serde_json::Value;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

const USAGE: &str = "\
usage: bench <command> [options]

  run     [--sheet S] [--script pan|zoom|hover|drag-part|drag-segment|drag-wire] [--frames 600] [--warmup 60]
          [--size 1280x800] [--instrument [--instrument-hz 60|30]] [--agent-load] [--wired] [--headless] [--json FILE]
  run     --shell [--sheet empty|1k|...] [--script pan|zoom|hover] [--frames 600] [--warmup 60]
          [--size 1440x900] [--instrument [--instrument-hz 60|30]] [--json FILE]
  spike   s1..s6|s8 [--count N] [--mode fixed|sweep|square|rounded|sprite|direct|direct-sweep|cached|repaint|quality|monitors|displays]\n          [--frames 600] [--warmup 60] [--size 3072x1728] [--json FILE]\n  start   [--sheet empty|t01|placeholder] [--shell | --home [--recent 20] [--projects 0]] [--runs 10] [--size 960x640] [--json FILE]

  idle    [--sheet empty|t01|placeholder|100|1k|10k|embedded-10k|dense|text] [--shell]
          [--docs N] [--modified] [--sim-idle [--engine ngspice|risc]] [--seconds 10] [--settle-ms 1000] [--size 960x640] [--json FILE]
  ui      --script open|save|autosave|tabs|menus|panels|chrome-hover|resize|theme|popovers|dialogs|instrument-drag|instrument-anim|sim-live
          [--sheet 1k|10k|embedded-10k|empty|...] [--engine ngspice|risc]
          [--docs N] [--iterations N] [--warmup N] [--size 1440x900] [--json FILE]
  hit     [--sheet 10k|1k|100|dense|text] [--samples 20000] [--seed 42] [--snap] [--json FILE]
  follow  [--sheet 10k|1k|100|dense|text|embedded-10k|modelled-1k|modelled-10k]
          (--parts N | --refusals) [--moves 1000] [--seed 42] [--json FILE]
  sim     --circuit wien --engine ngspice|risc [--iterations 20] [--warmup 2]
          [--worker PATH] [--lib PATH] [--csv FILE] [--json FILE]
  sim     --script cancel [--engine ngspice|risc|both] [--iterations 10] [--warmup 1]
          [--worker PATH] [--lib PATH] [--csv FILE] [--json FILE]
  compare BASE.json NEW.json [--max-regression 10] [--metrics PREFIX[,PREFIX..]]
          [--json FILE]
  spike   s7 [--seconds 60] [--out FILE] | s7 --summarise FILE
  spike   chrome [--seconds 60] [--png FILE]
  spike   shell-cache [--hover-frames 300] [--pan-frames 600] [--warmup 60] [--size 1440x900] [--json FILE]
  spike   sim-scope [--hz 30|60] [--frames 600] [--warmup 600] [--size 1536x864] [--json FILE]
  spike   plugin-surface [--mode stream|soak|idle|baseline] [--atlas-mode keeper|recreate]
          [--frames 600] [--warmup 60] [--seconds 60|10] [--surface 1280x800] [--size 1536x864] [--json FILE]

Sheets: empty, t01, placeholder, 100, 1k, 10k, embedded-10k, modelled-1k, modelled-10k, dense, text.
Headless runs report deterministic costs for real sheets (requires --features headless).
Every command exits by itself. Exit codes: 0 ok; 1 compare found a regression or a missing
metric; 2 usage or input error, including reports that cannot be compared or a --metrics
prefix that selects no base metric; 3 the run failed or timed out. compare --json writes
the per-metric result and the verdict whether it passes or finds a regression.";

/// Command-line options after the subcommand: `--name value` pairs, `--flag` switches, and positionals.
struct Args {
    positional: Vec<String>,
    options: Vec<(String, String)>,
    flags: Vec<String>,
}

impl Args {
    fn parse(args: impl IntoIterator<Item = String>, allowed: &[&str]) -> Result<Self, String> {
        Self::parse_with_flags(args, allowed, &[])
    }

    fn parse_with_flags(
        args: impl IntoIterator<Item = String>,
        allowed: &[&str],
        allowed_flags: &[&str],
    ) -> Result<Self, String> {
        let mut positional = Vec::new();
        let mut options = Vec::new();
        let mut flags = Vec::new();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            if let Some(name) = arg.strip_prefix("--") {
                if allowed_flags.contains(&name) {
                    if flags.iter().any(|n| n == name) {
                        return Err(format!("--{name} given twice"));
                    }
                    flags.push(name.to_string());
                } else if allowed.contains(&name) {
                    if options.iter().any(|(n, _)| n == name) {
                        return Err(format!("--{name} given twice"));
                    }
                    let value = args.next().ok_or(format!("--{name} needs a value"))?;
                    options.push((name.to_string(), value));
                } else {
                    return Err(format!("unknown option --{name}"));
                }
            } else {
                positional.push(arg);
            }
        }
        Ok(Self {
            positional,
            options,
            flags,
        })
    }

    fn flag(&self, name: &str) -> bool {
        self.flags.iter().any(|n| n == name)
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.options
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn number<T: std::str::FromStr>(&self, name: &str, default: T) -> Result<T, String> {
        self.get(name).map_or(Ok(default), |v| {
            v.parse()
                .map_err(|_| format!("--{name}: `{v}` is not a valid number"))
        })
    }

    fn no_positionals(&self) -> Result<(), String> {
        match self.positional.first() {
            Some(extra) => Err(format!("unexpected argument `{extra}`")),
            None => Ok(()),
        }
    }
}

enum Failure {
    Usage(String),
    Run(String),
    Regression,
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_default();
    let result = match command.as_str() {
        "run" => cmd_run(args),
        "spike" => cmd_spike(args),
        "start" => cmd_start(args),
        "idle" => cmd_idle(args),
        "ui" => cmd_ui(args),
        "compare" => cmd_compare(args),
        "hit" => cmd_hit(args),
        "follow" => cmd_follow(args),
        "sim" => cmd_sim(args),
        "start-child" => cmd_start_child(args),
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            Ok(())
        }
        other => Err(Failure::Usage(format!("unknown command `{other}`"))),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Regression) => ExitCode::from(1),
        Err(Failure::Usage(message)) => {
            eprintln!("bench: {message}\n\n{USAGE}");
            ExitCode::from(2)
        }
        Err(Failure::Run(message)) => {
            eprintln!("bench: {message}");
            ExitCode::from(3)
        }
    }
}

fn usage<T>(result: Result<T, String>) -> Result<T, Failure> {
    result.map_err(Failure::Usage)
}

fn positive(name: &str, value: u32) -> Result<u32, Failure> {
    if value == 0 {
        return Err(Failure::Usage(format!("--{name} must be at least 1")));
    }
    Ok(value)
}

fn parse_instrument_flag(args: &Args) -> Result<Option<omnia_canvas::InstrumentRate>, Failure> {
    if args.flag("instrument") {
        let hz = usage(args.number("instrument-hz", 60u32))?;
        let rate = omnia_canvas::InstrumentRate::from_hz(hz)
            .ok_or_else(|| Failure::Usage("--instrument-hz must be 30 or 60".into()))?;
        Ok(Some(rate))
    } else if args.get("instrument-hz").is_some() {
        Err(Failure::Usage(
            "--instrument-hz requires --instrument".into(),
        ))
    } else {
        Ok(None)
    }
}

fn cmd_run(args: impl Iterator<Item = String>) -> Result<(), Failure> {
    let args = usage(Args::parse_with_flags(
        args,
        &[
            "sheet",
            "script",
            "frames",
            "warmup",
            "size",
            "instrument-hz",
            "json",
        ],
        &["headless", "instrument", "agent-load", "shell", "wired"],
    ))?;
    usage(args.no_positionals())?;
    let agent_load = args.flag("agent-load");
    if args.flag("shell") {
        if args.flag("headless") || agent_load || args.flag("wired") {
            return Err(Failure::Usage(
                "--shell cannot be combined with --headless, --wired, or --agent-load".into(),
            ));
        }
        let instrument = parse_instrument_flag(&args)?;
        let size = match args.get("size") {
            Some(text) => usage(parse_size(text))?,
            None => SHELL_WINDOW,
        };
        let config = ShellRunConfig {
            sheet: usage(Sheet::parse(args.get("sheet").unwrap_or("empty")))?,
            script: usage(Script::parse(args.get("script").unwrap_or("pan")))?,
            frames: positive("frames", usage(args.number("frames", 600))?)?,
            warmup: positive("warmup", usage(args.number("warmup", 60))?)?,
            size,
            instrument,
        };
        let config = usage(config.validate())?;
        let json_path = args.get("json");
        harness::arm_macos_quit_flush(json_path);
        let result = ui::run_shell(config);
        harness::disarm_macos_quit_flush();
        let report = result.map_err(Failure::Run)?;
        return finish(&report, json_path);
    }
    let size = usage(parse_size(args.get("size").unwrap_or("1280x800")))?;
    let instrument = parse_instrument_flag(&args)?;
    let wired = args.flag("wired");
    let config = RunConfig {
        sheet: usage(Sheet::parse(args.get("sheet").unwrap_or("placeholder")))?,
        script: usage(Script::parse(args.get("script").unwrap_or("pan")))?,
        frames: positive("frames", usage(args.number("frames", 600))?)?,
        // Warmup 1 is the minimum: the baseline is taken after the last warm-up frame.
        warmup: positive("warmup", usage(args.number("warmup", 60))?)?,
        size,
        instrument,
        agent_load,
    };
    if config.agent_load {
        if config.instrument.is_some() || wired || args.flag("headless") {
            return Err(Failure::Usage(
                "--agent-load cannot be combined with --instrument, --wired, or --headless".into(),
            ));
        }
        if !matches!(config.script, Script::Pan | Script::Zoom) {
            return Err(Failure::Usage(
                "--agent-load supports --script pan or --script zoom".into(),
            ));
        }
        if !matches!(config.sheet, Sheet::Stress(_)) {
            return Err(Failure::Usage(
                "--agent-load needs a generated document (100, 1k, 10k, dense, or text)".into(),
            ));
        }
    }
    if config.instrument.is_some() && config.script != Script::Pan {
        return Err(Failure::Usage("--instrument requires --script pan".into()));
    }
    if wired && config.script != Script::DragPart {
        return Err(Failure::Usage("--wired requires --script drag-part".into()));
    }
    if config.script == Script::Zoom && !config.sheet.supports_zoom() {
        return Err(Failure::Usage(
            "--script zoom needs the empty sheet or a generated document".into(),
        ));
    }
    if matches!(
        config.script,
        Script::Hover | Script::DragPart | Script::DragSegment | Script::DragWire
    ) && !matches!(config.sheet, Sheet::Stress(_))
    {
        return Err(Failure::Usage(format!(
            "--script {} needs a generated document (100, 1k, 10k, dense, or text)",
            config.script.name()
        )));
    }
    if args.flag("headless") {
        #[cfg(feature = "headless")]
        {
            let report = if wired {
                omnia_bench::scripts::run_headless_drag_part_wired(config).map_err(Failure::Run)?
            } else {
                omnia_bench::scripts::run_headless(config).map_err(Failure::Run)?
            };
            return finish(&report, args.get("json"));
        }
        #[cfg(not(feature = "headless"))]
        return Err(Failure::Usage(
            "--headless requires a build with --features headless".into(),
        ));
    }
    let json_path = args.get("json");
    harness::arm_macos_quit_flush(json_path);
    let result = if wired {
        omnia_bench::drag_part::run_drag_part_wired(config)
    } else {
        harness::run(config)
    };
    harness::disarm_macos_quit_flush();
    let report = result.map_err(Failure::Run)?;
    finish(&report, json_path)
}

fn cmd_start(args: impl Iterator<Item = String>) -> Result<(), Failure> {
    let args = usage(Args::parse_with_flags(
        args,
        &["sheet", "runs", "size", "json", "recent", "projects"],
        &["shell", "home"],
    ))?;
    usage(args.no_positionals())?;
    let shell = args.flag("shell");
    let home = args.flag("home");
    if args.get("recent").is_some() && !home {
        return Err(Failure::Usage("--recent requires --home".into()));
    }
    if args.get("projects").is_some() && !home {
        return Err(Failure::Usage("--projects requires --home".into()));
    }
    if home && shell {
        return Err(Failure::Usage(
            "start --home and --shell are separate cases (UB1)".into(),
        ));
    }
    let sheet = usage(Sheet::parse(args.get("sheet").unwrap_or("empty")))?;
    if home && sheet != Sheet::Empty {
        return Err(Failure::Usage(
            "start --home opens Home, not a sheet (UB1)".into(),
        ));
    }
    if shell && sheet != Sheet::Empty {
        return Err(Failure::Usage(
            "start --shell measures the shell on the empty sheet (UB1)".into(),
        ));
    }
    let config = StartConfig {
        size: usage(parse_size(args.get("size").unwrap_or("960x640")))?,
        sheet,
        runs: positive("runs", usage(args.number("runs", 10))?)?,
        shell,
        home_recent: if home {
            Some(usage(args.number("recent", 20))?)
        } else {
            None
        },
        home_projects: usage(args.number("projects", 0))?,
    };
    let report = start::start(config).map_err(Failure::Run)?;
    finish(&report, args.get("json"))
}

fn cmd_start_child(args: impl Iterator<Item = String>) -> Result<(), Failure> {
    let args = usage(Args::parse_with_flags(
        args,
        &["sheet", "size", "recent", "projects", "state"],
        &["shell", "home"],
    ))?;
    usage(args.no_positionals())?;
    if args.flag("home") {
        let state = args
            .get("state")
            .ok_or_else(|| Failure::Usage("start-child --home requires --state DIR".into()))?;
        return ui::start_child_home(
            usage(parse_size(args.get("size").unwrap_or("960x640")))?,
            state.into(),
            usage(args.number("recent", 20))?,
            usage(args.number("projects", 0))?,
        )
        .map_err(Failure::Run);
    }
    let sheet = usage(Sheet::parse(args.get("sheet").unwrap_or("empty")))?;
    if args.flag("shell") {
        return ui::start_child_shell(usage(parse_size(args.get("size").unwrap_or("960x640")))?)
            .map_err(Failure::Run);
    }
    harness::start_child(
        sheet,
        usage(parse_size(args.get("size").unwrap_or("960x640")))?,
    )
    .map_err(Failure::Run)
}

fn parse_sim_engine(raw: Option<&str>) -> Result<Option<EngineKind>, Failure> {
    match raw {
        Some("ngspice") => Ok(Some(EngineKind::Ngspice)),
        Some("risc") => Ok(Some(EngineKind::RisC)),
        Some(other) => Err(Failure::Usage(format!(
            "unknown --engine '{other}' (expected ngspice|risc)"
        ))),
        None => Ok(None),
    }
}

fn cmd_idle(args: impl Iterator<Item = String>) -> Result<(), Failure> {
    let args = usage(Args::parse_with_flags(
        args,
        &[
            "sheet",
            "docs",
            "engine",
            "seconds",
            "settle-ms",
            "size",
            "json",
        ],
        &["shell", "modified", "sim-idle"],
    ))?;
    usage(args.no_positionals())?;
    let seconds: f64 = usage(args.number("seconds", 10.0))?;
    if !(seconds.is_finite() && seconds > 0.0 && seconds <= 3600.0) {
        return Err(Failure::Usage("--seconds must be in (0, 3600]".into()));
    }
    let settle_ms: u64 = usage(args.number("settle-ms", 1000))?;
    let sheet = usage(Sheet::parse(args.get("sheet").unwrap_or("empty")))?;
    let engine = parse_sim_engine(args.get("engine"))?;
    if args.flag("shell") {
        let docs: usize = usage(args.number("docs", 1usize))?;
        let size = match args.get("size") {
            Some(text) => usage(parse_size(text))?,
            None => SHELL_WINDOW,
        };
        let config = ShellIdleConfig {
            sheet,
            docs,
            modified: args.flag("modified"),
            sim_idle: args.flag("sim-idle"),
            engine,
            size,
            seconds,
            settle: Duration::from_millis(settle_ms),
        };
        usage(config.validate())?;
        let json_path = args.get("json");
        harness::arm_macos_quit_flush(json_path);
        let result = ui::idle_shell(config);
        harness::disarm_macos_quit_flush();
        let report = result.map_err(Failure::Run)?;
        return finish(&report, json_path);
    }
    if args.get("docs").is_some()
        || args.get("engine").is_some()
        || args.flag("modified")
        || args.flag("sim-idle")
    {
        return Err(Failure::Usage(
            "--docs, --modified, --sim-idle, and --engine require --shell".into(),
        ));
    }
    let config = IdleConfig {
        sheet,
        size: usage(parse_size(args.get("size").unwrap_or("960x640")))?,
        seconds,
        settle: Duration::from_millis(settle_ms),
    };
    let json_path = args.get("json");
    harness::arm_macos_quit_flush(json_path);
    let result = harness::idle(config);
    harness::disarm_macos_quit_flush();
    let report = result.map_err(Failure::Run)?;
    finish(&report, json_path)
}

fn cmd_ui(args: impl Iterator<Item = String>) -> Result<(), Failure> {
    let args = usage(Args::parse(
        args,
        &[
            "sheet",
            "script",
            "engine",
            "docs",
            "iterations",
            "warmup",
            "size",
            "json",
        ],
    ))?;
    usage(args.no_positionals())?;
    let script_name = args.get("script").ok_or_else(|| {
        Failure::Usage(format!(
            "ui requires --script {}",
            UiScript::NAMES.join("|")
        ))
    })?;
    let script = usage(UiScript::parse(script_name))?;
    let engine = parse_sim_engine(args.get("engine"))?;
    let sheet = usage(Sheet::parse(args.get("sheet").unwrap_or("1k")))?;
    let docs: usize = usage(args.number("docs", script.default_docs()))?;
    let iterations: u32 = usage(args.number("iterations", script.default_iterations()))?;
    let warmup: u32 = usage(args.number("warmup", script.default_warmup()))?;
    let size = match args.get("size") {
        Some(text) => usage(parse_size(text))?,
        None => SHELL_WINDOW,
    };
    let config = UiConfig {
        sheet,
        script,
        docs,
        iterations,
        warmup,
        size,
        engine,
    };
    usage(config.validate())?;
    let json_path = args.get("json");
    harness::arm_macos_quit_flush(json_path);
    let result = ui::run_ui(config);
    harness::disarm_macos_quit_flush();
    let report = result.map_err(Failure::Run)?;
    finish(&report, json_path)
}

fn cmd_hit(args: impl Iterator<Item = String>) -> Result<(), Failure> {
    let args = usage(Args::parse_with_flags(
        args,
        &["sheet", "samples", "seed", "json"],
        &["snap"],
    ))?;
    usage(args.no_positionals())?;
    let sheet = args.get("sheet").unwrap_or("10k");
    let samples = positive("samples", usage(args.number("samples", 20_000))?)?;
    let seed = usage(args.number("seed", 42u64))?;
    let report = if args.flag("snap") {
        usage(omnia_bench::hit::run_snap(sheet, samples, seed))?
    } else {
        usage(omnia_bench::hit::run(sheet, samples, seed))?
    };
    finish(&report, args.get("json"))
}

fn cmd_follow(args: impl Iterator<Item = String>) -> Result<(), Failure> {
    let args = usage(Args::parse_with_flags(
        args,
        &["sheet", "parts", "moves", "seed", "json"],
        &["refusals"],
    ))?;
    usage(args.no_positionals())?;
    let sheet = args.get("sheet").unwrap_or("10k");
    let moves = positive("moves", usage(args.number("moves", 1_000))?)?;
    let seed = usage(args.number("seed", 42u64))?;
    let refusals = args.flag("refusals");
    let report = match (refusals, args.get("parts")) {
        (true, Some(_)) => {
            return Err(Failure::Usage(
                "--parts and --refusals cannot be combined".into(),
            ));
        }
        (true, None) => usage(omnia_bench::follow::run_refusals(sheet, moves, seed))?,
        (false, Some(_)) => {
            let parts = usage(args.number("parts", 1usize))?;
            if parts == 0 {
                return Err(Failure::Usage("--parts must be at least 1".into()));
            }
            usage(omnia_bench::follow::run_parts(sheet, parts, moves, seed))?
        }
        (false, None) => {
            return Err(Failure::Usage(
                "follow requires either --parts N or --refusals".into(),
            ));
        }
    };
    finish(&report, args.get("json"))
}

fn cmd_sim(args: impl Iterator<Item = String>) -> Result<(), Failure> {
    let args = usage(Args::parse(
        args,
        &[
            "circuit",
            "engine",
            "script",
            "iterations",
            "warmup",
            "json",
            "csv",
            "worker",
            "lib",
        ],
    ))?;
    usage(args.no_positionals())?;

    let target = match (args.get("circuit"), args.get("script")) {
        (Some("wien"), None) => {
            let engine_name = args.get("engine").ok_or_else(|| {
                Failure::Usage("--circuit wien requires --engine ngspice|risc".into())
            })?;
            let kind = match usage(SimEngineArg::parse(engine_name))? {
                SimEngineArg::Ngspice => EngineKind::Ngspice,
                SimEngineArg::RisC => EngineKind::RisC,
                SimEngineArg::Both => {
                    return Err(Failure::Usage(
                        "--circuit wien requires --engine ngspice or --engine risc".into(),
                    ));
                }
            };
            SimTarget::Wien(kind)
        }
        (Some(other), None) => {
            return Err(Failure::Usage(format!(
                "unknown --circuit `{other}` (expected `wien`)"
            )));
        }
        (None, Some("cancel")) => {
            let engine = match args.get("engine") {
                Some(name) => usage(SimEngineArg::parse(name))?,
                None => SimEngineArg::Both,
            };
            SimTarget::Cancel(engine)
        }
        (None, Some(other)) => {
            return Err(Failure::Usage(format!(
                "unknown --script `{other}` (expected `cancel`)"
            )));
        }
        (Some(_), Some(_)) => {
            return Err(Failure::Usage(
                "--circuit and --script cannot be combined".into(),
            ));
        }
        (None, None) => {
            return Err(Failure::Usage(
                "sim requires either --circuit wien --engine ngspice|risc or --script cancel"
                    .into(),
            ));
        }
    };

    let default_iters = match target {
        SimTarget::Wien(_) => 20,
        SimTarget::Cancel(_) => 10,
    };
    let default_warmup = match target {
        SimTarget::Wien(_) => 2,
        SimTarget::Cancel(_) => 1,
    };
    let config = SimConfig {
        target,
        iterations: positive(
            "iterations",
            usage(args.number("iterations", default_iters))?,
        )?,
        warmup: usage(args.number("warmup", default_warmup))?,
        csv: args.get("csv").map(PathBuf::from),
        worker_bin: args.get("worker").map(PathBuf::from),
        lib_path: args.get("lib").map(PathBuf::from),
    };
    let report = sim::run(config).map_err(Failure::Run)?;
    finish(&report, args.get("json"))
}

fn cmd_compare(args: impl Iterator<Item = String>) -> Result<(), Failure> {
    let args = usage(Args::parse(args, &["max-regression", "metrics", "json"]))?;
    let [base_path, new_path] = args.positional.as_slice() else {
        return Err(Failure::Usage(
            "compare needs exactly two report files".into(),
        ));
    };
    let max_regression: f64 = usage(args.number("max-regression", 10.0))?;
    let only: Vec<String> = args
        .get("metrics")
        .map(|list| {
            list.split(',')
                .filter(|p| !p.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let base = usage(read_report(base_path))?;
    let new = usage(read_report(new_path))?;
    let outcome = usage(compare(&base, &new, max_regression, &only))?;

    for warning in &outcome.warnings {
        println!("warning: {warning}");
    }
    for change in &outcome.compared {
        println!(
            "ok          {:<40} {:>12} -> {:>12} ({:+.1}%)",
            change.metric,
            round(change.base),
            round(change.new),
            change.percent()
        );
    }
    for change in &outcome.regressions {
        println!(
            "REGRESSION  {:<40} {:>12} -> {:>12} ({:+.1}% > {max_regression}%)",
            change.metric,
            round(change.base),
            round(change.new),
            change.percent()
        );
    }
    for (metric, _) in &outcome.missing {
        println!("MISSING     {metric}: in the base report, not in the new one");
    }
    if let Some(path) = args.get("json") {
        write_json(path, &outcome.to_json(max_regression, &only))?;
    }
    let checked = outcome.compared.len() + outcome.regressions.len() + outcome.missing.len();
    if outcome.passed() {
        println!("compare: {checked} metrics within {max_regression}%");
        Ok(())
    } else {
        println!(
            "compare: {} regressions, {} missing, of {checked} metrics",
            outcome.regressions.len(),
            outcome.missing.len()
        );
        Err(Failure::Regression)
    }
}

fn read_report(path: &str) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))
}

fn parse_size(text: &str) -> Result<(f32, f32), String> {
    let (w, h) = text
        .split_once('x')
        .ok_or("--size must look like 1280x800")?;
    let parse = |v: &str| {
        v.parse::<u32>()
            .ok()
            .filter(|n| (64..=16_384).contains(n))
            .map(|n| n as f32)
            .ok_or(format!("--size: `{v}` is not a size in 64..=16384"))
    };
    Ok((parse(w)?, parse(h)?))
}

/// Prints the report and writes it to `--json FILE` when given.
fn finish(report: &Value, json_path: Option<&str>) -> Result<(), Failure> {
    harness::write_report_files(report, json_path.map(std::path::Path::new)).map_err(Failure::Run)
}

fn write_json(path: &str, value: &Value) -> Result<(), Failure> {
    let text = serde_json::to_string_pretty(value).expect("reports serialise");
    std::fs::write(path, format!("{text}\n"))
        .map_err(|e| Failure::Run(format!("write {path}: {e}")))?;
    eprintln!("bench: wrote {path}");
    Ok(())
}

fn cmd_spike(args: impl Iterator<Item = String>) -> Result<(), Failure> {
    let args: Vec<String> = args.collect();
    if args.first().is_some_and(|scene| {
        matches!(
            scene.as_str(),
            "s7" | "chrome" | "shell-cache" | "plugin-surface"
        )
    }) {
        return omnia_bench::spike::run(args).map_err(|e| match e {
            SpikeError::Usage(message) => Failure::Usage(message),
            SpikeError::Run(message) => Failure::Run(message),
        });
    }
    if args.first().is_some_and(|scene| scene == "sim-scope") {
        let args = usage(Args::parse(
            args.into_iter().skip(1),
            &["hz", "frames", "warmup", "size", "json"],
        ))?;
        usage(args.no_positionals())?;
        let hz = usage(args.number("hz", 30))?;
        if !matches!(hz, 30 | 60) {
            return Err(Failure::Usage("--hz must be 30 or 60".into()));
        }
        let report = omnia_bench::spike::sim_scope::run(
            hz,
            positive("frames", usage(args.number("frames", 600))?)?,
            positive("warmup", usage(args.number("warmup", 600))?)?,
            usage(parse_size(args.get("size").unwrap_or("1536x864")))?,
        )
        .map_err(Failure::Run)?;
        return finish(&report, args.get("json"));
    }
    let args = usage(Args::parse(
        args,
        &["count", "mode", "frames", "warmup", "size", "json"],
    ))?;
    let [scene] = args.positional.as_slice() else {
        return Err(Failure::Usage("spike needs s1..s8".into()));
    };
    let config = usage(omnia_bench::spike::Config::parse(
        scene,
        usage(args.number("count", 0))?,
        args.get("mode").unwrap_or("fixed"),
    ))?;
    let report = omnia_bench::spike::run_scene(
        config,
        positive("frames", usage(args.number("frames", 600))?)?,
        positive("warmup", usage(args.number("warmup", 60))?)?,
        usage(parse_size(args.get("size").unwrap_or("3072x1728")))?,
    )
    .map_err(Failure::Run)?;
    finish(&report, args.get("json"))
}
