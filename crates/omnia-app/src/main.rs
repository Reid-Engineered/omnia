use gpui::App;
use std::{num::NonZeroU64, path::PathBuf, process::ExitCode, time::Duration};

#[derive(Debug, Default, PartialEq, Eq)]
struct CliArgs {
    frames: Option<NonZeroU64>,
    home: bool,
    paths: Vec<PathBuf>,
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
        if !after_double_dash && arg.starts_with('-') {
            return Err("usage: omnia-app [--frames N] [--home] [paths...]".into());
        }
        parsed.paths.push(PathBuf::from(arg));
    }
    Ok(parsed)
}

fn main() -> ExitCode {
    let cli = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    let frames_remaining = cli.frames;
    let paths = if cli.home && cli.paths.is_empty() {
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
        omnia_app::open_workspace_with_paths(cx, frames_remaining, paths)
            .expect("open Omnia workspace window");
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
                home: false,
                paths: Vec::new(),
            })
        );
        assert_eq!(
            parse(&["--home", "--frames", "10", "a.omnia", "b.omnia"]),
            Ok(CliArgs {
                frames: NonZeroU64::new(10),
                home: true,
                paths: vec![PathBuf::from("a.omnia"), PathBuf::from("b.omnia")],
            })
        );
        assert_eq!(
            parse(&["--", "-weird.omnia"]),
            Ok(CliArgs {
                frames: None,
                home: false,
                paths: vec![PathBuf::from("-weird.omnia")],
            })
        );
        assert!(parse(&["--frames", "0"]).is_err());
        assert!(parse(&["--frames"]).is_err());
        assert!(parse(&["--unknown"]).is_err());
    }
}
