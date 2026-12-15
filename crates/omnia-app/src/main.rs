// Build as a Windows GUI-subsystem program so launching Omnia from the Start menu, a shortcut
// or Explorer does not open a console window next to the app. `attach_parent_console` keeps
// `--version`, `--help` and error output visible when it is started from a terminal.
#![cfg_attr(windows, windows_subsystem = "windows")]

use gpui::App;
use std::{num::NonZeroU64, path::PathBuf, process::ExitCode, time::Duration};

const USAGE: &str = "usage: omnia-app [--frames N] [--home] [paths...] | --version | --help";

#[derive(Debug, Default, PartialEq, Eq)]
struct CliArgs {
    frames: Option<NonZeroU64>,
    home: bool,
    paths: Vec<PathBuf>,
    /// `--version`: print `omnia-app <version>` and exit without opening a window, so a release
    /// smoke test can identify the binary on a machine with no display (`docs/release-plan.md`).
    version: bool,
    /// `--help`: print the usage and exit without opening a window.
    help: bool,
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<CliArgs, String> {
    let mut parsed = CliArgs::default();
    let mut iter = args.into_iter();
    let mut after_double_dash = false;
    while let Some(arg) = iter.next() {
        if !after_double_dash && arg == "--" {
            after_double_dash = true;
            continue;
        }
        if !after_double_dash && arg == "--frames" {
            let frames = iter
                .next()
                .and_then(|n| n.parse::<NonZeroU64>().ok())
                .ok_or("--frames requires a positive integer")?;
            parsed.frames = Some(frames);
            continue;
        }
        if !after_double_dash && arg == "--home" {
            parsed.home = true;
            continue;
        }
        if !after_double_dash && (arg == "--version" || arg == "-V") {
            parsed.version = true;
            continue;
        }
        if !after_double_dash && (arg == "--help" || arg == "-h") {
            parsed.help = true;
            continue;
        }
        #[cfg(target_os = "macos")]
        if !after_double_dash && arg.starts_with("-psn_") {
            // macOS LaunchServices may pass a Process Serial Number flag when opening Omnia.app.
            continue;
        }
        if !after_double_dash && arg.starts_with('-') {
            return Err(USAGE.into());
        }
        parsed.paths.push(PathBuf::from(arg));
    }
    Ok(parsed)
}

/// A GUI-subsystem process starts with no console, so text written to stdout or stderr is lost
/// unless the handle was redirected (a pipe or file, as the release smoke test uses). If either
/// stream has no usable handle (null or `INVALID_HANDLE_VALUE`), attach to the console of the
/// process that started us, if there is one, so a terminal user still sees the output. Handles
/// that were redirected are put back afterwards, so attaching never steals a pipe or file.
/// Started from Explorer there is no parent console, the call fails, and nothing is shown.
#[cfg(windows)]
fn attach_parent_console() {
    use std::ffi::c_void;
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const STD_ERROR_HANDLE: u32 = -12i32 as u32;
    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
        fn GetStdHandle(std_handle: u32) -> *mut c_void;
        fn SetStdHandle(std_handle: u32, handle: *mut c_void) -> i32;
    }
    let usable = |h: *mut c_void| !h.is_null() && h != INVALID_HANDLE_VALUE;
    // SAFETY: these functions take plain integers or handles the process already owns and have
    // no other preconditions; a failed `AttachConsole` leaves the process unchanged.
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        let err = GetStdHandle(STD_ERROR_HANDLE);
        if usable(out) && usable(err) {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return;
        }
        if usable(out) {
            SetStdHandle(STD_OUTPUT_HANDLE, out);
        }
        if usable(err) {
            SetStdHandle(STD_ERROR_HANDLE, err);
        }
    }
}

fn main() -> ExitCode {
    #[cfg(windows)]
    attach_parent_console();
    let cli = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    if cli.help {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if cli.version {
        println!("omnia-app {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let frames_remaining = cli.frames;
    let home = cli.home;
    let paths = if home && cli.paths.is_empty() {
        Vec::new()
    } else {
        cli.paths
    };
    if let Some(frames) = frames_remaining {
        // Rule 9: a bounded run must end even if the window is never drawn (GPUI skips
        // drawing hidden or minimized windows), so a stalled run exits non-zero.
        let per_frame_ms = frames.get().saturating_mul(50);
        let limit = Duration::from_secs(30) + Duration::from_millis(per_frame_ms);
        std::thread::spawn(move || {
            std::thread::sleep(limit);
            eprintln!("omnia-app: --frames {frames} did not finish within {limit:?}");
            std::process::exit(3);
        });
    }
    omnia_app::application().run(move |cx: &mut App| {
        omnia_app::open_app(cx, frames_remaining, home, paths).expect("open Omnia window");
    });
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<CliArgs, String> {
        parse_args(args.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn parses_frames_home_and_paths() {
        assert_eq!(parse(&[]), Ok(CliArgs::default()));
        assert_eq!(
            parse(&["--frames", "60"]),
            Ok(CliArgs {
                frames: NonZeroU64::new(60),
                ..CliArgs::default()
            })
        );
        assert_eq!(
            parse(&["--home", "--frames", "10", "a.omnia", "b.omnia"]),
            Ok(CliArgs {
                frames: NonZeroU64::new(10),
                home: true,
                paths: vec![PathBuf::from("a.omnia"), PathBuf::from("b.omnia")],
                ..CliArgs::default()
            })
        );
        assert_eq!(
            parse(&["--", "-weird.omnia"]),
            Ok(CliArgs {
                paths: vec![PathBuf::from("-weird.omnia")],
                ..CliArgs::default()
            })
        );
        assert!(parse(&["--frames", "0"]).is_err());
        assert!(parse(&["--frames"]).is_err());
        assert!(parse(&["--unknown"]).is_err());
    }

    #[test]
    fn parses_version_and_help_flags() {
        for flag in ["--version", "-V"] {
            assert_eq!(
                parse(&[flag]),
                Ok(CliArgs {
                    version: true,
                    ..CliArgs::default()
                })
            );
        }
        for flag in ["--help", "-h"] {
            assert_eq!(
                parse(&[flag]),
                Ok(CliArgs {
                    help: true,
                    ..CliArgs::default()
                })
            );
        }
        assert_eq!(
            parse(&["--", "--version"]),
            Ok(CliArgs {
                paths: vec![PathBuf::from("--version")],
                ..CliArgs::default()
            })
        );
        assert_eq!(parse(&["--unknown"]), Err(USAGE.to_owned()));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn ignores_macos_launchservices_psn_flag() {
        assert_eq!(parse(&["-psn_0_123456"]), Ok(CliArgs::default()));
        assert_eq!(
            parse(&["-psn_0_123456", "circuit.omnia"]),
            Ok(CliArgs {
                paths: vec![PathBuf::from("circuit.omnia")],
                ..CliArgs::default()
            })
        );
    }
}
