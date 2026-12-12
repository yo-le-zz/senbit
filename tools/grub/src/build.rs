
use anyhow::{Context, Result};
use colored::Colorize;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::config::Config;

/*
 * The Senbit rootfs has no libc and no shared libraries, so every
 * GRUB host tool (grub-install, grub-mkimage, grub-probe, ...) must
 * be fully static. Optional features that pull extra shared
 * libraries are disabled.
 */
const STATIC_HOST_ARGS: &[&str] = &[
    "--disable-nls",
    "--disable-grub-mkfont",
    "--disable-grub-themes",
    "--disable-device-mapper",
    "--disable-liblzma",
];

/// The machine builds the GRUB of its own architecture: x86_64 gets BIOS (i386-pc) + UEFI
/// (x86_64-efi), arm64 gets UEFI (arm64-efi) only: there is no BIOS on arm64. Native builds only
/// (GitHub's arm runner, a Raspberry Pi, an arm64 VM), which is what the root filesystem needs anyway.
fn is_arm64() -> bool {
    cfg!(target_arch = "aarch64")
}

/// (configure --target, directory of the build, name for `make install` messages, GRUB platform directory)
fn efi_platform() -> (&'static str, &'static str, &'static str, &'static str) {
    if is_arm64() {
        ("aarch64", "build-arm64-efi", "arm64/efi", "arm64-efi")
    } else {
        ("x86_64", "build-x86_64-efi", "x86_64/efi", "x86_64-efi")
    }
}

pub fn build(
    config: &Config,
    source: &Path,
    output: &Path,
) -> Result<()> {
    println!("{}", "Building GRUB targets...".cyan().bold());

    let (efi_target, efi_dir_name, _, _) = efi_platform();
    let build_dir_efi = output.join(efi_dir_name);
    std::fs::create_dir_all(&build_dir_efi)?;

    let build_dir_legacy = if is_arm64() {
        None
    } else {
        let dir = output.join("build-i386-pc");
        std::fs::create_dir_all(&dir)?;
        Some(dir.canonicalize()?)
    };

    let source = source.canonicalize()?;
    let build_dir_efi = build_dir_efi.canonicalize()?;
    let output = output.canonicalize()?;

    prepare_source(&source)?;

    if let Some(legacy) = &build_dir_legacy {
        configure_legacy(config, &source, legacy)?;
        build_legacy(config, legacy)?;
    }

    configure_target(config, &source, &build_dir_efi, efi_target, "efi", "GRUB UEFI")?;
    build_target(config, &build_dir_efi, efi_platform().2)?;

    install_grub(build_dir_legacy.as_deref(), &build_dir_efi, &output)?;

    println!(
        "{}",
        if is_arm64() {
            "GRUB arm64-efi build completed successfully!"
        } else {
            "GRUB i386-pc + x86_64-efi builds completed successfully!"
        }
        .green()
        .bold()
    );

    Ok(())
}

fn prepare_source(source: &Path) -> Result<()> {
    let autogen = source.join("autogen.sh");
    let configure = source.join("configure");

    if !autogen.exists() {
        anyhow::bail!("GRUB autogen.sh not found: {}", autogen.display());
    }

    if configure.exists() {
        println!("{} {}", "GRUB source already prepared:".cyan(), source.display());
        return Ok(());
    }

    println!("{}", "Preparing GRUB source...".cyan());

    let status = Command::new("sh")
        .arg(&autogen)
        .current_dir(source)
        .status()
        .context("Failed to execute GRUB autogen.sh")?;

    if !status.success() {
        anyhow::bail!("GRUB autogen.sh failed with status {}", status);
    }

    Ok(())
}

fn configure_legacy(
    config: &Config,
    source: &Path,
    build_dir: &Path,
) -> Result<()> {
    configure_target(
        config,
        source,
        build_dir,
        "i386",
        "pc",
        "GRUB Legacy",
    )
}

fn configure_target(
    _config: &Config,
    source: &Path,
    build_dir: &Path,
    target: &str,
    platform: &str,
    name: &str,
) -> Result<()> {
    if build_dir.join("Makefile").exists() {
        println!(
            "{} {}",
            format!("{name} already configured:").cyan(),
            build_dir.display()
        );
        return Ok(());
    }

    println!("{}", format!("Configuring {name}...").cyan());

    let configure = source.join("configure");

    let status = Command::new("sh")
        .arg(&configure)
        .arg(format!("--target={target}"))
        .arg(format!("--with-platform={platform}"))
        .arg("--prefix=/usr")
        .arg("--disable-werror")
        .args(STATIC_HOST_ARGS)
        .env("LDFLAGS", "-static")
        .current_dir(build_dir)
        .status()
        .with_context(|| format!("Failed to configure {name}"))?;

    if !status.success() {
        anyhow::bail!("Configuring {name} failed with status {}", status);
    }

    Ok(())
}

fn build_legacy(config: &Config, build_dir: &Path) -> Result<()> {
    build_target(config, build_dir, "i386/pc")
}

fn build_target(
    config: &Config,
    build_dir: &Path,
    name: &str,
) -> Result<()> {
    let kernel_img = build_dir.join("grub-core/kernel.img");
    let grub_install = build_dir.join("grub-install");

    if kernel_img.exists() && grub_install.exists() {
        println!(
            "{}",
            format!("GRUB {name} already compiled - skipping compilation.").cyan()
        );
        return Ok(());
    }

    println!("{}", format!("Compiling GRUB {name}...").cyan());

    let mut command = Command::new("make");
    command.current_dir(build_dir);
    add_jobs(&mut command, config);

    let status = command
        .status()
        .context("Failed to execute GRUB make")?;

    if !status.success() {
        anyhow::bail!("Building GRUB {name} failed with status {}", status);
    }

    Ok(())
}

fn add_jobs(command: &mut Command, config: &Config) {
    match config.build.jobs.as_str() {
        "auto" => {
            let jobs = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1);

            command.arg(format!("-j{jobs}"));
        }
        jobs => {
            command.arg(format!("-j{jobs}"));
        }
    }
}

/// Find the GRUB platform directory regardless of whether the
/// installation uses lib or lib64.
fn find_grub_platform_dir(
    staging: &Path,
    platform: &str,
) -> Result<PathBuf> {
    let candidates = [
        staging.join("usr/lib/grub").join(platform),
        staging.join("usr/lib64/grub").join(platform),
    ];

    for candidate in &candidates {
        if candidate.join("kernel.img").is_file() {
            return Ok(candidate.clone());
        }
    }

    anyhow::bail!(
        "GRUB platform '{}' kernel.img is missing. Checked:\n  {}",
        platform,
        candidates
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join("\n  ")
    )
}

fn validate_installation(staging: &Path) -> Result<()> {
    let grub_install = staging.join("usr/sbin/grub-install");

    if !grub_install.is_file() {
        anyhow::bail!(
            "GRUB grub-install is missing:\n  {}",
            grub_install.display()
        );
    }

    if !is_arm64() {
        find_grub_platform_dir(staging, "i386-pc")?;
    }
    find_grub_platform_dir(staging, efi_platform().3)?;

    for tool in ["grub-install", "grub-mkimage", "grub-probe"] {
        let mut bin = staging.join("usr/sbin").join(tool);

        if !bin.is_file() {
            bin = staging.join("usr/bin").join(tool);
        }

        if bin.is_file() {
            ensure_static(&bin)?;
        }
    }

    Ok(())
}

fn install_grub(
    build_dir_legacy: Option<&Path>,
    build_dir_efi: &Path,
    output: &Path,
) -> Result<()> {
    let staging = output.join("stage");

    if staging.exists()
        && validate_installation(&staging).is_ok()
    {
        println!(
            "{}",
            "GRUB staging is already complete - skipping install."
                .cyan()
        );

        stage_rootfs(&staging, output)?;
        return Ok(());
    }

    println!(
        "{}",
        "Installing GRUB into the staging directory...".cyan()
    );

    if staging.exists() {
        std::fs::remove_dir_all(&staging)
            .context("Failed to clean incomplete GRUB staging directory")?;
    }

    std::fs::create_dir_all(&staging)?;

    let staging = staging.canonicalize()?;

    let mut targets: Vec<(&str, &Path)> = Vec::new();
    if let Some(legacy) = build_dir_legacy {
        targets.push(("i386/pc", legacy));
    }
    targets.push((efi_platform().2, build_dir_efi));

    for (name, build_dir) in targets {
        println!("{}", format!("Installing GRUB {name}...").cyan());

        let status = Command::new("make")
            .arg("install")
            .arg(format!("DESTDIR={}", staging.display()))
            .current_dir(build_dir)
            .status()
            .context("Failed to execute GRUB make install")?;

        if !status.success() {
            anyhow::bail!("Installing GRUB {name} failed with status {}", status);
        }
    }

    validate_installation(&staging)?;

    println!(
        "{} {}",
        "GRUB installed into".green(),
        staging.display()
    );

    stage_rootfs(&staging, output)?;

    Ok(())
}

fn stage_rootfs(staging: &Path, output: &Path) -> Result<()> {
    validate_installation(staging)?;

    let generated_rootfs = output.join("rootfs");

    if generated_rootfs.exists() {
        std::fs::remove_dir_all(&generated_rootfs)
            .context("Failed to clean previous GRUB rootfs staging")?;
    }

    std::fs::create_dir_all(&generated_rootfs)?;

    copy_recursive(staging, &generated_rootfs)?;

    println!(
        "{} {}",
        "GRUB resources staged in".green(),
        generated_rootfs.display()
    );

    Ok(())
}

fn copy_recursive(source: &Path, destination: &Path) -> Result<()> {
    std::fs::create_dir_all(destination)?;

    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let source_path = entry.path();
        let destination_path = destination.join(entry.file_name());

        if source_path.is_dir() {
            copy_recursive(&source_path, &destination_path)?;
        } else {
            std::fs::copy(&source_path, &destination_path)
                .with_context(|| {
                    format!(
                        "Failed to copy {} to {}",
                        source_path.display(),
                        destination_path.display()
                    )
                })?;
        }
    }

    Ok(())
}

/// Fails if the ELF binary is dynamically linked (has a PT_INTERP header).
fn ensure_static(bin: &Path) -> Result<()> {
    let out = Command::new("file")
        .arg("-L")
        .arg(bin)
        .output()
        .context("Failed to execute `file`")?;

    if !out.status.success() {
        anyhow::bail!("`file` failed for {}", bin.display());
    }

    let text = String::from_utf8_lossy(&out.stdout);

    if text.contains("dynamically linked") {
        anyhow::bail!(
            "{} is dynamically linked but the rootfs has no libc:\n  {}",
            bin.display(),
            text.trim()
        );
    }

    Ok(())
}
