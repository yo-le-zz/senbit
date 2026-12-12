pub mod apt;
pub mod busybox;
pub mod commands;
pub mod image;
pub mod initramfs;
pub mod iso;
pub mod kernel;
pub mod package;
pub mod parted;
pub mod rootfs;
pub mod rust_build;
pub mod systemd;
pub mod tools;
pub mod util_linux;

use std::time::Instant;

use anyhow::Result;
use clap::ValueEnum;

use crate::cache::Cache;
use crate::get::{self, Component};
use crate::paths::Paths;
use crate::proc::nproc;
use crate::ui::{self, format_time, run_step};

/// Targets of `devtool build`, identical to those of build.sh, plus `fast`
/// (devtool addition: only rebuilds the Rust userspace, the commands, the
/// tools, the rootfs and the ISO - without touching the kernel/BusyBox/
/// util-linux/Parted/GRUB).
#[derive(Debug, Clone, Copy, ValueEnum, PartialEq, Eq)]
#[value(rename_all = "kebab-case")]
pub enum Target {
    All,
    Fast,
    Kernel,
    Busybox,
    UtilLinux,
    Parted,
    Systemd,
    /// apt + dpkg from the remote Debian repository.
    Apt,
    Rust,
    /// Native Senbit commands (commands/<name>/): detected automatically.
    Commands,
    Tools,
    Rootfs,
    Iso,
    /// Update packages (senbit-kernel, senbit-userspace) and their signed APT repository
    /// (build/repo). Not part of `all`: `devtool build package`, after a build.
    Package,
    /// A ready-to-boot disk image (qcow2) installed from an answers file: `devtool build image
    /// --answers FILE`, after a build. Not part of `all`.
    Image,
}

/// Resolves the number of make/cargo jobs to use: the value given by the
/// user (`--jobs`), otherwise the detected CPU count (like the `nproc()`
/// of the original scripts).
pub fn resolve_jobs(jobs: Option<usize>) -> usize {
    jobs.filter(|j| *j > 0).unwrap_or_else(nproc)
}

pub fn run(p: &Paths, target: Target, jobs: Option<usize>, force: bool) -> Result<()> {
    let jobs = resolve_jobs(jobs);

    if force {
        ui::warn("--force: clearing the build cache, everything will be recompiled.");
        Cache::clear(&p.state_file())?;
    }

    let total_start = Instant::now();
    let mut cache = Cache::open(p.state_file());

    use Target::*;
    let result = (|| -> Result<()> {
        match target {
            Kernel => run_step("Linux Kernel", || {
                get::ensure(p, Component::Linux)?;
                kernel::build(p, &mut cache, jobs)?;
                crate::secureboot::sign_kernel(p)
            }),
            Busybox => run_step("BusyBox", || {
                get::ensure(p, Component::Busybox)?;
                busybox::build(p, &mut cache, jobs)
            }),
            UtilLinux => run_step("util-linux", || {
                get::ensure(p, Component::UtilLinux)?;
                util_linux::build(p, &mut cache, jobs)
            }),
            Parted => run_step("GNU Parted", || {
                get::ensure(p, Component::Parted)?;
                parted::build(p, &mut cache, jobs)
            }),
            Systemd => run_step("systemd", || {
                get::ensure(p, Component::Systemd)?;
                systemd::build(p, &mut cache, jobs)
            }),
            Apt => run_step("apt / dpkg", || apt::build(p, &mut cache)),
            Rust => run_step("Senbit Rust Userspace", || {
                rust_build::build(p, &mut cache, jobs)
            }),
            Commands => run_step("Senbit Commands", || commands::build(p, &mut cache, jobs)),
            Tools => run_step("Senbit Build Tools", || tools::build(p, jobs)),
            Rootfs => run_step("Senbit Root Filesystem", || rootfs::build(p)),
            Iso => {
                // The answers file is part of the root filesystem: a new one means a new rootfs.
                if crate::answers::from_env().is_some() {
                    run_step("Senbit Root Filesystem", || rootfs::build(p))?;
                }
                run_step("Senbit ISO", || iso::build(p))
            }
            Image => run_step("Senbit disk image", || image::build(p)),
            Package => run_step("Senbit update packages", || package::build(p)),
            All => {
                run_step("Linux Kernel", || {
                get::ensure(p, Component::Linux)?;
                kernel::build(p, &mut cache, jobs)?;
                crate::secureboot::sign_kernel(p)
            })?;
                run_step("BusyBox", || {
                get::ensure(p, Component::Busybox)?;
                busybox::build(p, &mut cache, jobs)
            })?;
                run_step("util-linux", || {
                get::ensure(p, Component::UtilLinux)?;
                util_linux::build(p, &mut cache, jobs)
            })?;
                run_step("GNU Parted", || {
                get::ensure(p, Component::Parted)?;
                parted::build(p, &mut cache, jobs)
            })?;
                run_step("systemd", || {
                get::ensure(p, Component::Systemd)?;
                systemd::build(p, &mut cache, jobs)
            })?;
                run_step("apt / dpkg", || apt::build(p, &mut cache))?;
                run_step("Senbit Rust Userspace", || {
                    rust_build::build(p, &mut cache, jobs)
                })?;
                run_step("Senbit Commands", || {
                    commands::build(p, &mut cache, jobs)
                })?;
                run_step("Senbit Build Tools", || tools::build(p, jobs))?;
                run_step("Senbit Root Filesystem", || rootfs::build(p))?;
                run_step("Senbit ISO", || iso::build(p))?;
                Ok(())
            }
            Fast => {
                ui::banner("Fast build: userspace + commands + tools + rootfs + ISO only");
                ui::warn("Skipping kernel/BusyBox/util-linux/Parted/GRUB checks and rebuilds.");
                run_step("Senbit Rust Userspace", || {
                    rust_build::build(p, &mut cache, jobs)
                })?;
                run_step("Senbit Commands", || {
                    commands::build(p, &mut cache, jobs)
                })?;
                run_step("Senbit Build Tools", || tools::build(p, jobs))?;
                run_step("Senbit Root Filesystem", || rootfs::build(p))?;
                run_step("Senbit ISO", || iso::build(p))?;
                Ok(())
            }
        }
    })();

    let total = total_start.elapsed().as_secs();
    ui::banner("Senbit Build Complete");
    println!();
    println!("Total time: {}", format_time(total));
    println!();

    result
}
