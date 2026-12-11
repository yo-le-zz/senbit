mod answers;
mod arch;
mod build;
mod cache;
mod checksum;
mod config;
mod deps;
mod get;
mod gitutil;
mod host;
mod ovmf;
mod patches;
mod paths;
mod proc;
mod run_vm;
mod pi_image;
mod release;
mod secureboot;
mod smoke;
mod ui;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use colored::Colorize;

use build::Target;
use get::Component;
use paths::Paths;

/// Senbit development tool: one executable to check the machine, download the
/// pinned sources, build everything and boot it. Works on Fedora, Ubuntu /
/// Debian and Arch; every path is relative to the project root.
#[derive(Parser)]
#[command(name = "devtool", version, about, long_about = None)]
struct Cli {
    /// Project root (default: found by walking up from the `devtool`
    /// executable, then from the current directory; or $SENBIT_ROOT).
    #[arg(long, global = true)]
    root: Option<PathBuf>,

    /// Target architecture: x86_64 (default) or aarch64 (docs/ARCH.md). Also $SENBIT_ARCH.
    #[arg(long, global = true, value_name = "ARCH")]
    arch: Option<String>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Check the build machine (distribution, tools, libraries) without
    /// changing anything, and print the exact install command.
    Doctor,

    /// Install the missing build dependencies with the distribution's package
    /// manager (apt, dnf or pacman) and the Rust musl target.
    Install,

    /// Download the sources at their PINNED versions (config/<name>/version).
    Get {
        #[arg(value_enum, default_value_t = Component::All)]
        component: Component,
    },

    /// Build Senbit (kernel, BusyBox, util-linux, Parted, systemd, apt, Rust,
    /// commands, tools, rootfs, ISO).
    Build {
        #[arg(value_enum, default_value_t = Target::All)]
        target: Target,

        /// Number of make/cargo jobs (default: detected CPU count).
        #[arg(short = 'j', long)]
        jobs: Option<usize>,

        /// Clear the smart-rebuild cache first: everything is rebuilt.
        #[arg(long)]
        force: bool,

        /// Answers file for an unattended installation (docs/INSTALLER.md): with `iso`, the ISO
        /// installs by itself; with `image`, it makes the disk image.
        #[arg(long, value_name = "FILE")]
        answers: Option<PathBuf>,

        /// Size of the disk image (`build image`).
        #[arg(long, value_name = "SIZE", default_value = "10G")]
        image_size: String,

        /// Build the image with UEFI firmware instead of BIOS (`build image`).
        #[arg(long)]
        uefi: bool,

        /// Everything a release needs, in release/<version>/: the ISO of every architecture that
        /// can be built (this machine's own; the others in Docker), the .deb packages, a Raspberry
        /// Pi image when the firmware is there, SHA256SUMS and the notes. Installs the Rust targets.
        /// `--arch` restricts it to one architecture. Nothing is pushed (docs/RELEASING.md).
        #[arg(long)]
        release: bool,
    },

    /// The acceptance test of a release, in QEMU and with nobody at the keyboard: unattended
    /// installation, first boot, the self-test of the installed system, and the power button.
    /// Needs the ISO (`devtool build`). See docs/RELEASING.md.
    Test {
        /// Test with UEFI firmware (OVMF) instead of BIOS.
        #[arg(long)]
        uefi: bool,
        /// Install on a RAID 5 of three disks (tests/smoke/install-raid.toml) and check that the
        /// installed system boots from the arrays (docs/SERVER.md).
        #[arg(long)]
        raid: bool,
    },

    /// Make the Secure Boot signing key (keys/, not committed). Once it exists, the kernel and a
    /// standalone GRUB are signed by the next build and the installer supports Secure Boot
    /// (docs/SECUREBOOT.md).
    #[command(name = "secureboot-keys")]
    SecurebootKeys,

    /// A bootable disk image of an installed Senbit for a Raspberry Pi 5 (SD card or USB drive):
    /// dist/senbit-pi.img. Needs the arm64 build and Raspberry Pi's firmware files (docs/ARCH.md).
    #[command(name = "pi-image")]
    PiImage,

    /// List the Senbit native commands (commands/<name>/) or regenerate
    /// commands/INDEX.md. Add a command with ./newcmds.sh <name>.
    #[command(name = "commands")]
    Cmd {
        #[command(subcommand)]
        action: Option<CmdAction>,
    },

    /// Build Senbit, then boot it in QEMU.
    Run {
        /// Recreate the VM from scratch (deletes the disk and its state).
        #[arg(long)]
        new: bool,
        /// Write the whole boot (kernel, init, systemd) to build/vm/qemu.log.
        #[arg(long)]
        debug: bool,
        /// Only rebuild the Rust userspace, tools, rootfs and ISO.
        #[arg(long)]
        fast: bool,
        /// Clear the smart-rebuild cache before building.
        #[arg(long)]
        force: bool,
        /// Number of make/cargo jobs (default: detected CPU count).
        #[arg(short = 'j', long)]
        jobs: Option<usize>,
        /// Give an answers file to the VM (QEMU fw_cfg): the installation runs with no question.
        /// With --new, a quick way to test an answers file.
        #[arg(long, value_name = "FILE")]
        answers: Option<PathBuf>,
        /// Boot the ISO that is already built, rebuilding NOTHING. `--iso FILE` boots another ISO.
        #[arg(long, num_args = 0..=1, value_name = "FILE", conflicts_with_all = ["fast", "force", "jobs"])]
        iso: Option<Option<PathBuf>>,
    },
}

#[derive(Subcommand)]
enum CmdAction {
    /// List every detected command (default).
    List,
    /// Regenerate commands/INDEX.md without building.
    Index,
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    if let Some(arch) = &cli.arch {
        // The steps read it through arch::current(): one source, whatever the way it was given.
        unsafe { std::env::set_var(arch::ENV_ARCH, arch) };
    }
    if let Err(message) = arch::check_env() {
        eprintln!("{} {message}", "Error:".red().bold());
        return ExitCode::FAILURE;
    }

    let paths = match Paths::resolve(cli.root) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{} {e}", "Error:".red().bold());
            return ExitCode::FAILURE;
        }
    };

    let result = match cli.command {
        Commands::Build {
            target,
            jobs,
            force,
            answers,
            image_size,
            uefi,
            release,
        } => {
            if release {
                if target != build::Target::All {
                    eprintln!("{} --release builds everything: the target '{target:?}' is ignored.", "Warning:".yellow().bold());
                }
                return match release::run(&paths, jobs, force) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(error) => {
                        eprintln!("{} {error:#}", "Error:".red().bold());
                        ExitCode::FAILURE
                    }
                };
            }
            // The build steps read these (see answers.rs).
            if let Some(file) = answers {
                match std::fs::canonicalize(&file) {
                    Ok(absolute) => std::env::set_var(answers::ENV_ANSWERS, absolute),
                    Err(error) => {
                        eprintln!("{} {}: {error}", "Error:".red().bold(), file.display());
                        return ExitCode::FAILURE;
                    }
                }
            }
            std::env::set_var(answers::ENV_IMAGE_SIZE, image_size);
            if uefi {
                std::env::set_var(answers::ENV_IMAGE_UEFI, "1");
            }
            build::run(&paths, target, jobs, force)
        }
        Commands::Doctor => deps::doctor(&paths),
        Commands::SecurebootKeys => secureboot::generate_keys(&paths),
        Commands::PiImage => pi_image::build(&paths),
        Commands::Test { uefi, raid } => smoke::run(&paths, uefi, raid),
        Commands::Install => deps::install(&paths),
        Commands::Get { component } => get::run_get(&paths, component),
        Commands::Cmd { action } => match action.unwrap_or(CmdAction::List) {
            CmdAction::List => build::commands::list(&paths),
            CmdAction::Index => build::commands::index(&paths),
        },
        Commands::Run {
            new,
            debug,
            fast,
            force,
            jobs,
            answers,
            iso,
        } => {
            if let Some(file) = answers {
                match std::fs::canonicalize(&file) {
                    Ok(absolute) => std::env::set_var(answers::ENV_RUN_ANSWERS, absolute),
                    Err(error) => {
                        eprintln!("{} {}: {error}", "Error:".red().bold(), file.display());
                        return ExitCode::FAILURE;
                    }
                }
            }
            run_vm::run(&paths, new, debug, fast, force, jobs, iso)
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!();
            eprintln!("{} {e:#}", "Error:".red().bold());
            ExitCode::FAILURE
        }
    }
}
