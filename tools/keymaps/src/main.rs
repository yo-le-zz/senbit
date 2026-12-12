// tools/keymaps/src/main.rs

mod keymaps;
mod web;

use keymaps::keymap;
use web::downloader;

use colored::Colorize;

const CONFIG_PATH: &str = "tools/keymaps/config.toml";

/// `build/` for x86_64, `build-aarch64/` for arm64: devtool sets SENBIT_BUILD_DIR so that two
/// architectures built in the same checkout never share a generated directory.
fn output_path() -> String {
    let build = std::env::var("SENBIT_BUILD_DIR").unwrap_or_else(|_| "build".to_string());
    format!("{build}/tools/generated/keymaps")
}

fn main() {
    let output_path = output_path();

    if let Err(error) = std::fs::create_dir_all(&output_path) {
        eprintln!("{}: {}", "Failed to create output directory".red(), error);
        return;
    }

    if let Err(error) = downloader::download_all(CONFIG_PATH, &output_path) {
        eprintln!("{}: {}", "Failed to download keymaps".red(), error);
        std::process::exit(1);
    }

    if let Err(error) = keymap::compile(CONFIG_PATH, &output_path) {
        eprintln!("{}: {}", "Failed to compile keymaps".red(), error);
        std::process::exit(1);
    }

    println!("{}", "Keymaps compiled successfully!".green());
}
