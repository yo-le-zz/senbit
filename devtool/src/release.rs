//! `devtool build --release`: everything a GitHub release needs, in one folder (docs/RELEASING.md).
//!
//!   release/<version>/
//!     senbit-<version>-x86_64.iso (+ .sha256)
//!     senbit-<version>-aarch64.iso (+ .sha256)         UEFI, for arm64 machines and VMs
//!     senbit-<version>-pi5.img.xz (+ .sha256)           Raspberry Pi 5 image, xz (if the firmware is there)
//!     packages/<arch>/*.deb                             senbit-kernel, senbit-userspace
//!     SHA256SUMS
//!     RELEASE_NOTES.md                                  docs/releases/<version>.md
//!
//! Each architecture is built by a child `devtool --arch <a> build all`:
//!   * the host's own architecture: natively, on this machine;
//!   * another one: natively inside a Docker container of that platform (QEMU user emulation on a
//!     foreign host: slow, but systemd and the root filesystem can only be built natively);
//!   * neither possible (no Docker): the architecture is skipped and said so.
//! The Rust targets are installed with `rustup target add` when rustup is there. One architecture
//! failing does not stop the others. Nothing is pushed anywhere: the commands to publish are printed.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

use crate::arch::{self, Arch};
use crate::checksum;
use crate::host;
use crate::paths::{arch_path, Paths};
use crate::proc;
use crate::ui;

const DOCKERFILE: &str = "docker/Dockerfile.build";
const FIRMWARE_ENV: &str = "SENBIT_RPI_FIRMWARE";

/// How an architecture gets built here.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Method {
    Native,
    Docker,
    Unavailable,
}

/// Pure: native when the target is the host, Docker when it is not and Docker works, else nothing.
pub fn choose_method(target: Arch, host: Arch, docker_works: bool) -> Method {
    if target == host {
        Method::Native
    } else if docker_works {
        Method::Docker
    } else {
        Method::Unavailable
    }
}

/// `--platform` of Docker.
pub fn docker_platform(arch: Arch) -> &'static str {
    match arch {
        Arch::X86_64 => "linux/amd64",
        Arch::Aarch64 => "linux/arm64",
    }
}

pub fn iso_name(version: &str, arch: Arch) -> String {
    format!("senbit-{version}-{}.iso", arch.name())
}

pub fn pi_image_name(version: &str) -> String {
    format!("senbit-{version}-pi5.img")
}

/// `xz` adds `.xz` and removes the original.
pub fn compressed_name(name: &str) -> String {
    format!("{name}.xz")
}

/// Pure: the `sh -c` script run inside the container. devtool is built there (its own target
/// directory, so that it never mixes with the host's), then runs natively.
pub fn docker_script(arch: Arch, jobs: Option<usize>, force: bool, pi_image: bool) -> String {
    let flags = format!("{}{}", jobs.map(|j| format!(" -j {j}")).unwrap_or_default(), if force { " --force" } else { "" });
    let devtool = format!("/senbit/build-docker/devtool-{}/release/devtool", arch.name());
    let a = arch.name();
    let mut script = format!(
        "set -e; mkdir -p \"$HOME\"; cargo build --release --manifest-path devtool/Cargo.toml; \
         {devtool} --root /senbit --arch {a} build all{flags}; \
         {devtool} --root /senbit --arch {a} build package || echo 'package step failed: the debs are skipped'"
    );
    if pi_image {
        script.push_str(&format!("; {devtool} --root /senbit --arch {a} pi-image || echo 'pi-image failed: skipped'"));
    }
    script
}

/// Pure: the content of SHA256SUMS, sorted, one `sum  relative/path` per line.
pub fn sums_text(entries: &[(String, String)]) -> String {
    let mut sorted: Vec<&(String, String)> = entries.iter().collect();
    sorted.sort_by(|a, b| a.1.cmp(&b.1));
    sorted.iter().map(|(sum, name)| format!("{sum}  {name}\n")).collect()
}

fn docker_works() -> bool {
    host::has_tool("docker") && Command::new("docker").arg("info").output().map(|o| o.status.success()).unwrap_or(false)
}

fn firmware_present(p: &Paths) -> bool {
    let dir = std::env::var_os(FIRMWARE_ENV).map(PathBuf::from).unwrap_or_else(|| p.r("third_party/rpi-firmware"));
    dir.join("boot/start4.elf").is_file()
}

/// `rustup target add`: best effort (rustup may not be how Rust was installed).
fn install_rust_target(arch: Arch) {
    if !host::has_tool("rustup") {
        ui::warn("rustup not found: the Rust target is assumed to be installed.");
        return;
    }
    ui::info(format!("Installing the Rust target {}...", arch.rust_target()));
    let _ = Command::new("rustup").args(["target", "add", arch.rust_target()]).status();
}

/// A child devtool for `arch`: its own environment and configuration, so nothing leaks between
/// the architectures.
fn child(p: &Paths, arch: Arch, args: &[&str], jobs: Option<usize>, force: bool) -> Result<()> {
    let exe = std::env::current_exe().context("cannot find the devtool executable")?;
    let mut command = Command::new(exe);
    command.arg("--root").arg(&p.root).arg("--arch").arg(arch.name());
    command.args(args);
    if args.first() == Some(&"build") && args.get(1) == Some(&"all") {
        if let Some(j) = jobs {
            command.arg("-j").arg(j.to_string());
        }
        if force {
            command.arg("--force");
        }
    }
    proc::run(&mut command)
}

fn build_native(p: &Paths, arch: Arch, jobs: Option<usize>, force: bool, pi: bool) -> Result<()> {
    install_rust_target(arch);
    child(p, arch, &["build", "all"], jobs, force)?;
    if let Err(error) = child(p, arch, &["build", "package"], None, false) {
        ui::warn(format!("The package step failed ({error}): the debs of {} are skipped.", arch.name()));
    }
    if pi {
        if let Err(error) = child(p, arch, &["pi-image"], None, false) {
            ui::warn(format!("pi-image failed ({error}): no Raspberry Pi image."));
        }
    }
    Ok(())
}

fn build_docker(p: &Paths, arch: Arch, jobs: Option<usize>, force: bool, pi: bool) -> Result<()> {
    let platform = docker_platform(arch);
    let tag = format!("senbit-build:{}", arch.name());

    // QEMU user emulation for a foreign platform (a no-op when it is already installed).
    if arch != arch::host() {
        ui::info("Making sure Docker can run foreign platforms (binfmt)...");
        let _ = Command::new("docker")
            .args(["run", "--privileged", "--rm", "tonistiigi/binfmt", "--install", "all"])
            .status();
    }

    ui::info(format!("Building the build image {tag} ({platform})..."));
    proc::run(
        Command::new("docker")
            .args(["build", "--platform", platform, "-t", &tag, "-f"])
            .arg(p.r(DOCKERFILE))
            .arg(p.r("docker")),
    )?;

    let id = |flag: &str| {
        Command::new("id").arg(flag).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|s| !s.is_empty())
    };
    let user = format!("{}:{}", id("-u").unwrap_or_else(|| "1000".into()), id("-g").unwrap_or_else(|| "1000".into()));

    let cache = format!("/senbit/build-docker/cargo-home-{}", arch.name());
    let target = format!("/senbit/build-docker/devtool-{}", arch.name());
    let script = docker_script(arch, jobs, force, pi);

    ui::info(format!("Building {} in the container (this takes hours under emulation)...", arch.name()));
    proc::run(
        Command::new("docker")
            .args(["run", "--rm", "--platform", platform, "--user", &user])
            .args(["-e", "HOME=/tmp/senbit-home", "-e", &format!("CARGO_HOME={cache}"), "-e", &format!("CARGO_TARGET_DIR={target}")])
            .arg("-v")
            .arg(format!("{}:/senbit", p.root.display()))
            .args(["-w", "/senbit", &tag, "sh", "-c", &script]),
    )
}

fn copy_into(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(from, to).with_context(|| format!("cannot copy {} to {}", from.display(), to.display()))?;
    Ok(())
}

/// Every `.deb` under `dir`.
fn debs_under(dir: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            debs_under(&path, found);
        } else if path.extension().is_some_and(|e| e == "deb") {
            found.push(path);
        }
    }
}

/// Puts what an architecture built in the release folder. Returns the files that were found.
fn collect(p: &Paths, arch: Arch, version: &str, out: &Path) -> Result<Vec<String>> {
    let mut got = Vec::new();

    let iso = p.root.join(arch_path("iso/senbit.iso", arch));
    if !iso.is_file() {
        bail!("no ISO at {}", iso.display());
    }
    let target = out.join(iso_name(version, arch));
    copy_into(&iso, &target)?;
    checksum::write_sidecar(&target)?;
    got.push(iso_name(version, arch));

    let mut debs = Vec::new();
    debs_under(&p.root.join(arch_path("build/repo", arch)), &mut debs);
    debs.sort();
    for deb in debs {
        if let Some(name) = deb.file_name() {
            copy_into(&deb, &out.join("packages").join(arch.name()).join(name))?;
            got.push(format!("packages/{}/{}", arch.name(), name.to_string_lossy()));
        }
    }

    let image = p.root.join(arch_path("dist/senbit-pi.img", arch));
    if arch == Arch::Aarch64 && image.is_file() {
        let target = out.join(pi_image_name(version));
        copy_into(&image, &target)?;
        // A GitHub release file is limited to 2 GiB: the image (4 GiB, mostly empty) is compressed.
        if host::has_tool("xz") {
            proc::run(Command::new("xz").args(["-T0", "-6", "-f"]).arg(&target))?;
            let compressed = out.join(compressed_name(&pi_image_name(version)));
            checksum::write_sidecar(&compressed)?;
            got.push(compressed_name(&pi_image_name(version)));
        } else {
            ui::warn("xz not found: the Raspberry Pi image stays uncompressed (a GitHub release file is limited to 2 GiB).");
            checksum::write_sidecar(&target)?;
            got.push(pi_image_name(version));
        }
    }
    Ok(got)
}

fn all_files(dir: &Path, base: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            all_files(&path, base, files);
        } else {
            files.push(path);
        }
    }
}

fn write_sums(out: &Path) -> Result<usize> {
    let mut files = Vec::new();
    all_files(out, out, &mut files);
    let mut entries = Vec::new();
    for file in files {
        let relative = file.strip_prefix(out).unwrap_or(&file).to_string_lossy().to_string();
        if relative == "SHA256SUMS" || relative.ends_with(".sha256") || relative == "RELEASE_NOTES.md" {
            continue;
        }
        entries.push((checksum::sha256_file(&file)?, relative));
    }
    fs::write(out.join("SHA256SUMS"), sums_text(&entries))?;
    Ok(entries.len())
}

/// `devtool build --release`.
pub fn run(p: &Paths, jobs: Option<usize>, force: bool) -> Result<()> {
    let version = env!("CARGO_PKG_VERSION");

    // An explicit --arch (or SENBIT_ARCH) restricts the release to that architecture.
    let wanted: Vec<Arch> = if std::env::var_os(arch::ENV_ARCH).is_some() {
        vec![arch::current()]
    } else {
        vec![Arch::X86_64, Arch::Aarch64]
    };

    let host_arch = arch::host();
    let docker = docker_works();
    let out = p.root.join("release").join(version);
    let _ = fs::remove_dir_all(&out);
    fs::create_dir_all(&out)?;

    ui::info(format!("Release {version}: {}", wanted.iter().map(|a| a.name()).collect::<Vec<_>>().join(", ")));
    if !docker && wanted.iter().any(|a| *a != host_arch) {
        ui::warn("Docker is not available: only the architecture of this machine can be built.");
    }

    // (architecture, outcome)
    let mut report: Vec<(Arch, std::result::Result<Vec<String>, String>)> = Vec::new();

    for arch in wanted {
        let method = choose_method(arch, host_arch, docker);
        ui::info(format!("=== {} ({}) ===", arch.name(), match method {
            Method::Native => "native",
            Method::Docker => "Docker",
            Method::Unavailable => "unavailable",
        }));

        let pi = arch == Arch::Aarch64 && firmware_present(p);
        if arch == Arch::Aarch64 && !pi {
            ui::skip(format!("No Raspberry Pi image: the firmware is missing (git clone --depth 1 https://github.com/raspberrypi/firmware third_party/rpi-firmware, or ${FIRMWARE_ENV})."));
        }

        let built = match method {
            Method::Native => build_native(p, arch, jobs, force, pi),
            Method::Docker => build_docker(p, arch, jobs, force, pi),
            Method::Unavailable => Err(anyhow::anyhow!("needs an {} machine or Docker", arch.name())),
        };

        let outcome = built.and_then(|_| collect(p, arch, version, &out)).map_err(|e| format!("{e:#}"));
        if let Err(message) = &outcome {
            ui::warn(format!("{} failed: {message}", arch.name()));
        }
        report.push((arch, outcome));
    }

    let notes = p.r(&format!("docs/releases/{version}.md"));
    if notes.is_file() {
        copy_into(&notes, &out.join("RELEASE_NOTES.md"))?;
    } else {
        ui::warn(format!("No release notes at {}.", notes.display()));
    }

    let counted = write_sums(&out)?;

    println!();
    println!("Release {version}: {}", out.display());
    let mut any = false;
    for (arch, outcome) in &report {
        match outcome {
            Ok(files) => {
                any = true;
                println!("  {:8} ok      {} file(s)", arch.name(), files.len());
            }
            Err(message) => println!("  {:8} FAILED  {message}", arch.name()),
        }
    }
    println!("  SHA256SUMS lists {counted} file(s).");

    if !any {
        bail!("nothing was built: see the messages above");
    }

    println!();
    println!("To publish (nothing was pushed):");
    println!("  git tag v{version} && git push origin v{version}   # the tag triggers the update repository workflow");
    println!(
        "  gh release create v{version} release/{version}/* release/{version}/packages/*/* --draft \\\n      --title \"Senbit {version}\" --notes-file release/{version}/RELEASE_NOTES.md"
    );
    println!("  (or drag the files of release/{version}/ onto the release page on GitHub)");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_method_follows_the_host_and_docker() {
        assert_eq!(choose_method(Arch::X86_64, Arch::X86_64, false), Method::Native);
        assert_eq!(choose_method(Arch::Aarch64, Arch::X86_64, true), Method::Docker);
        assert_eq!(choose_method(Arch::Aarch64, Arch::X86_64, false), Method::Unavailable);
        assert_eq!(choose_method(Arch::X86_64, Arch::Aarch64, true), Method::Docker);
        assert_eq!(choose_method(Arch::Aarch64, Arch::Aarch64, false), Method::Native);
    }

    #[test]
    fn names_and_platforms() {
        assert_eq!(iso_name("1.1.0", Arch::Aarch64), "senbit-1.1.0-aarch64.iso");
        assert_eq!(pi_image_name("1.1.0"), "senbit-1.1.0-pi5.img");
        assert_eq!(compressed_name(&pi_image_name("1.1.0")), "senbit-1.1.0-pi5.img.xz");
        assert_eq!(docker_platform(Arch::X86_64), "linux/amd64");
        assert_eq!(docker_platform(Arch::Aarch64), "linux/arm64");
    }

    #[test]
    fn the_container_script_builds_then_packages() {
        let script = docker_script(Arch::Aarch64, Some(8), true, true);
        assert!(script.starts_with("set -e;"));
        assert!(script.contains("cargo build --release --manifest-path devtool/Cargo.toml"));
        assert!(script.contains("--arch aarch64 build all -j 8 --force"));
        assert!(script.contains("build package || echo"));
        assert!(script.contains("pi-image || echo"));
        assert!(!docker_script(Arch::X86_64, None, false, false).contains("pi-image"));
    }

    #[test]
    fn the_sums_are_sorted_by_name() {
        let text = sums_text(&[("bb".into(), "b.iso".into()), ("aa".into(), "a.iso".into())]);
        assert_eq!(text, "aa  a.iso\nbb  b.iso\n");
    }
}
