use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() != 2 {
        eprintln!("usage: omnia-e03-encode-guest <input.wat> <output.wasm>");
        std::process::exit(2);
    }
    let input = PathBuf::from(&args[0]);
    let output = PathBuf::from(&args[1]);
    let bytes = wat::parse_file(&input).unwrap_or_else(|e| {
        eprintln!("failed to parse {}: {e}", input.display());
        std::process::exit(1);
    });
    fs::write(&output, &bytes).unwrap_or_else(|e| {
        eprintln!("failed to write {}: {e}", output.display());
        std::process::exit(1);
    });
    println!("encoded {} -> {} ({} bytes)", input.display(), output.display(), bytes.len());
}
