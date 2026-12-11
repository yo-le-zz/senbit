//! `devtool build image --answers FILE`: a ready-to-boot disk image of an installed Senbit.
//!
//! No installer is re-implemented here: the real ISO is booted in QEMU with an empty disk and the
//! answers file, so the installation that makes the image is the one a real machine does.
//!
//!   1. QEMU boots the ISO; the answers file reaches the installer through QEMU's fw_cfg
//!      (src/installation/autoinstall.rs, second source). The installer erases the empty disk,
//!      installs, and powers off. A line of its output proves that it went through.
//!   2. When the answers file has first-boot tasks ([provision]: packages, services, commands),
//!      QEMU boots the disk once, with network. senbit-provision.service does the tasks and powers
//!      off; its last line proves that it went through.
//!   3. The image is compressed and its SHA-256 written next to it.
//!
//! The ISO must be built first (`devtool build`), WITHOUT `--answers`.
//!
//! Size: `--image-size 20G` (default 10G). `--uefi` builds with OVMF instead of BIOS.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};

use crate::answers::{self, ENV_IMAGE_SIZE, ENV_IMAGE_UEFI};
use crate::checksum;
use crate::host;
use crate::ovmf;
use crate::paths::Paths;
use crate::proc;
use crate::ui;

/// Printed by senbit-init when the installation went through (src/main.rs).
pub(crate) const INSTALL_DONE: &str = "Installation completed successfully";

/// Printed by /usr/lib/senbit/provision when the first-boot tasks went through.
const PROVISION_DONE: &str = "SENBIT-PROVISION-DONE";

/// A step that takes longer than this is stopped (`timeout`): nobody is watching.
const STEP_TIMEOUT_SECONDS: u32 = 3600;

const DEFAULT_SIZE: &str = "10G";
const RAM: &str = "1024M";

pub fn build(p: &Paths) -> Result<()> {
    let source = answers::from_env().context(
        "`devtool build image` needs --answers FILE (an answers file with [install] confirm = \"erase\")",
    )?;

    let iso = p.iso_dist();
    if !iso.is_file() {
        bail!("Senbit ISO not found:\n  {}\nBuild it first: devtool build", iso.display());
    }

    let size = std::env::var(ENV_IMAGE_SIZE).unwrap_or_else(|_| DEFAULT_SIZE.to_string());
    let uefi = std::env::var_os(ENV_IMAGE_UEFI).is_some();

    let work = p.r("build/image");
    fs::create_dir_all(&work)?;
    let prepared = work.join("answers.toml");
    let raw = work.join("senbit-raw.qcow2");
    let output = work.join("senbit.qcow2");

    let first_boot = answers::prepare_for_image(&source, &prepared, true)?;

    for old in [&raw, &output] {
        let _ = fs::remove_file(old);
    }

    ui::info(format!("Creating the empty disk ({size})..."));
    proc::run(host::command("qemu-img").args(["create", "-f", "qcow2"]).arg(&raw).arg(&size))?;

    let firmware = firmware(&work, uefi)?;

    // ---- 1. installation ----------------------------------------------------------------
    ui::info("Step 1/2: unattended installation in QEMU (the installer output follows)...");
    let mut install = qemu(&raw, firmware.as_ref(), None, STEP_TIMEOUT_SECONDS);
    install.args(["-cdrom"]).arg(&iso).args(["-boot", "d"]);
    install.args(["-fw_cfg"]).arg(format!("name=opt/senbit/install.toml,file={}", prepared.display()));
    if !run_watching(install, INSTALL_DONE)? {
        bail!(
            "the installation did not report success: read the installer output above \
             (is [install] disk right? is the answers file valid?)"
        );
    }

    // ---- 2. first boot ------------------------------------------------------------------
    if first_boot {
        ui::info("Step 2/2: first boot, to install the packages and run the tasks (network needed)...");
        let mut boot = qemu(&raw, firmware.as_ref(), None, STEP_TIMEOUT_SECONDS);
        boot.args(["-boot", "c"]);
        if !run_watching(boot, PROVISION_DONE)? {
            bail!(
                "the first-boot tasks did not report success: boot the image by hand and read \
                 /var/log/senbit/provision.log"
            );
        }
    } else {
        ui::skip("Step 2/2: no first-boot task in the answers file.");
    }

    // ---- 3. compress and sum ------------------------------------------------------------
    ui::info("Compressing the image...");
    proc::run(
        host::command("qemu-img")
            .args(["convert", "-c", "-O", "qcow2"])
            .arg(&raw)
            .arg(&output),
    )?;
    let _ = fs::remove_file(&raw);

    let sum = checksum::write_sidecar(&output)?;

    println!();
    println!("Image:");
    println!("  {}", output.display());
    println!("Checksum:");
    println!("  {}", sum.display());
    println!();
    println!("Boot it with:  qemu-system-x86_64 -enable-kvm -m 1G -drive file={},format=qcow2 -nic user", output.display());
    Ok(())
}

/// UEFI: one firmware and one NVRAM for the whole build, so that the boot entry written by the
/// installation is still there at the first boot. `None` for BIOS.
pub(crate) fn firmware(work: &Path, uefi: bool) -> Result<Option<(PathBuf, PathBuf)>> {
    // arm64 has no BIOS: the QEMU `virt` machine only boots from UEFI firmware.
    if crate::arch::current() == crate::arch::Arch::Aarch64 {
        return aarch64_firmware(work).map(Some);
    }
    if !uefi {
        return Ok(None);
    }
    let fw = ovmf::find_firmware()?;
    let vars = work.join("OVMF_VARS.fd");
    ovmf::prepare_nvram(&vars, &fw.vars_template)?;
    Ok(Some((fw.code, vars)))
}

/// Where Debian, Ubuntu, Fedora and Arch put the arm64 UEFI firmware of QEMU.
const AARCH64_FIRMWARE: &[&str] = &[
    "/usr/share/AAVMF/AAVMF_CODE.fd",
    "/usr/share/qemu-efi-aarch64/QEMU_EFI.fd",
    "/usr/share/edk2/aarch64/QEMU_EFI.fd",
    "/usr/share/edk2/aarch64/QEMU_EFI-pflash.raw",
    "/usr/share/edk2-armvirt/aarch64/QEMU_EFI.fd",
];

/// Size of an arm64 pflash bank: QEMU refuses anything else.
const PFLASH_SIZE: u64 = 64 * 1024 * 1024;

/// Pads a firmware file with zeros to the size of a pflash bank.
fn pad_pflash(source: &Path, target: &Path) -> Result<()> {
    let mut data = std::fs::read(source).with_context(|| format!("cannot read {}", source.display()))?;
    data.resize(PFLASH_SIZE as usize, 0);
    std::fs::write(target, data).with_context(|| format!("cannot write {}", target.display()))
}

/// The arm64 firmware as two pflash banks (code, empty NVRAM) in the work directory.
fn aarch64_firmware(work: &Path) -> Result<(PathBuf, PathBuf)> {
    let source = AARCH64_FIRMWARE
        .iter()
        .map(Path::new)
        .find(|path| path.is_file())
        .context("arm64 UEFI firmware not found: install qemu-efi-aarch64 (Debian/Ubuntu), edk2-aarch64 (Fedora) or edk2-aarch64 (Arch)")?;
    let code = work.join("AAVMF_CODE.fd");
    let vars = work.join("AAVMF_VARS.fd");
    pad_pflash(source, &code)?;
    if !vars.is_file() {
        std::fs::write(&vars, vec![0u8; PFLASH_SIZE as usize])?;
    }
    Ok((code, vars))
}

/// The QEMU command shared by the image build and `devtool test`: no window (the serial console is
/// the terminal), the guest's own output mirrored to the kernel log so that it reaches the serial
/// console, and `timeout` as a safety net.
///
/// `monitor`: a Unix socket for the QEMU monitor (to press the power button from `devtool test`).
/// Without it, `-nographic` puts the monitor on the terminal as usual.
pub(crate) fn qemu(
    disk: &Path,
    firmware: Option<&(PathBuf, PathBuf)>,
    monitor: Option<&Path>,
    timeout_seconds: u32,
) -> Command {
    let qemu = crate::arch::current().qemu_system();
    let program = host::find_tool(qemu).unwrap_or_else(|| PathBuf::from(qemu));

    let mut cmd = Command::new("timeout");
    cmd.arg(timeout_seconds.to_string()).arg(program);

    // KVM when the machine has it and runs the same architecture; otherwise QEMU emulates (slow,
    // but it works).
    cmd.args(crate::arch::current().qemu_machine());
    if crate::arch::is_cross() {
        cmd.args(["-cpu", "max"]);
    } else if Path::new("/dev/kvm").exists() {
        cmd.args(["-enable-kvm", "-cpu", "host"]);
    } else {
        cmd.args(["-cpu", "max"]);
    }

    cmd.args(["-m", RAM, "-smp", "2"])
        .arg("-drive")
        .arg(format!("file={},format=qcow2", disk.display()))
        .args(["-nic", "user", "-no-reboot"])
        // Same switch as `devtool run --debug`: the whole boot goes to the serial console.
        .args(["-fw_cfg", "name=opt/senbit/debug,string=1"]);

    match monitor {
        Some(socket) => {
            cmd.args(["-display", "none", "-serial", "stdio"])
                .arg("-monitor")
                .arg(format!("unix:{},server,nowait", socket.display()));
        }
        None => {
            cmd.arg("-nographic");
        }
    }

    if let Some((code, vars)) = firmware {
        cmd.arg("-drive")
            .arg(format!("if=pflash,format=raw,readonly=on,file={}", code.display()))
            .arg("-drive")
            .arg(format!("if=pflash,format=raw,file={}", vars.display()));
    }
    cmd
}

/// Runs QEMU, shows what the guest prints, and tells whether `marker` was printed.
pub(crate) fn run_watching(mut cmd: Command, marker: &str) -> Result<bool> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped());

    let mut child = cmd.spawn().context("cannot start QEMU (qemu-system-x86_64 and timeout are needed)")?;
    let stdout = child.stdout.take().context("cannot read the output of QEMU")?;

    let mut seen = false;
    for line in BufReader::new(stdout).split(b'\n') {
        let line = line.context("cannot read the output of QEMU")?;
        let text = String::from_utf8_lossy(&line);
        println!("{}", text.trim_end());
        if text.contains(marker) {
            seen = true;
        }
    }

    let status = child.wait()?;
    // `timeout` ends with 124 when it had to stop QEMU.
    if status.code() == Some(124) {
        bail!("QEMU was stopped after {STEP_TIMEOUT_SECONDS} seconds (the step never ended)");
    }
    Ok(seen)
}
