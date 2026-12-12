//! `devtool test`: the acceptance test of a release, in QEMU, with nobody at the keyboard.
//!
//! It is the answer to "is this release stable?", in one command:
//!
//!   1. QEMU boots the ISO with an empty disk and the answers file `tests/smoke/install.toml`
//!      (QEMU's fw_cfg): the real unattended installation, BIOS or `--uefi`;
//!   2. the installed disk boots; at its first boot the self-test (`/usr/lib/senbit/selftest`)
//!      checks the system and each result goes to the kernel log, hence to the serial console;
//!   3. when the self-test is over, the QEMU monitor presses the **power button**: the machine must
//!      shut itself down.
//!
//! Every step is an assertion: the installation says it went through, every check of the self-test
//! passes, and the machine powers off by itself. Any failure is an error and the exit status says so.
//! The ISO must be built first (`devtool build`), without `--answers`.
//! The whole console output is kept in `build/smoke/console.log`.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Stdio;
use std::thread::sleep;
use std::time::Duration;

use anyhow::{bail, Context, Result};

use crate::answers;
use crate::build::image::{self, INSTALL_DONE};
use crate::host;
use crate::paths::Paths;
use crate::proc;
use crate::ui;

const DISK_SIZE: &str = "6G";
/// `--raid`: three disks (the answers file says layout = "raid", level 5).
const RAID_DISKS: usize = 3;
const RAID_DISK_SIZE: &str = "4G";
const INSTALL_TIMEOUT_SECONDS: u32 = 1800;
const BOOT_TIMEOUT_SECONDS: u32 = 900;

/// What the boot step saw on the serial console.
#[derive(Default)]
struct Outcome {
    /// (status, "name detail"): PASS, FAIL or SKIP, from the self-test.
    checks: Vec<(String, String)>,
    /// The self-test went to its end.
    ready: bool,
    /// The power button was pressed and the machine then powered off by itself.
    powered_off: bool,
}

/// `PASS name`, `FAIL name why`, `SKIP name why` out of the text after "[smoke] ".
fn parse_check(after_tag: &str) -> Option<(String, String)> {
    for status in ["PASS", "FAIL", "SKIP"] {
        if let Some(rest) = after_tag.strip_prefix(status).and_then(|r| r.strip_prefix(' ')) {
            return Some((status.to_string(), rest.trim().to_string()));
        }
    }
    None
}

/// Presses the power button of the machine through the QEMU monitor. The socket is created when
/// QEMU starts; a few tries cover a monitor that is not listening yet.
fn press_power_button(socket: &Path) -> Result<()> {
    let mut last_error = None;
    for _ in 0..20 {
        match UnixStream::connect(socket) {
            Ok(mut monitor) => {
                monitor.write_all(b"system_powerdown\n").context("cannot write to the QEMU monitor")?;
                return Ok(());
            }
            Err(error) => {
                last_error = Some(error);
                sleep(Duration::from_millis(500));
            }
        }
    }
    bail!("cannot reach the QEMU monitor {}: {}", socket.display(), last_error.map(|e| e.to_string()).unwrap_or_default())
}

/// The disks of the test machine: one, or the three of the RAID test (smoke.qcow2, smoke-2...).
fn disk_paths(work: &Path, raid: bool) -> Vec<std::path::PathBuf> {
    let count = if raid { RAID_DISKS } else { 1 };
    (1..=count)
        .map(|n| if n == 1 { work.join("smoke.qcow2") } else { work.join(format!("smoke-{n}.qcow2")) })
        .collect()
}

/// QEMU takes the first disk from `image::qemu`; the others are added here.
fn add_extra_disks(cmd: &mut std::process::Command, disks: &[std::path::PathBuf]) {
    for extra in disks.iter().skip(1) {
        cmd.arg("-drive").arg(format!("file={},format=qcow2", extra.display()));
    }
}

pub fn run(p: &Paths, uefi: bool, raid: bool) -> Result<()> {
    // arm64 boots from UEFI only.
    let uefi = uefi || crate::arch::current() != crate::arch::Arch::X86_64;
    let iso = p.iso_dist();
    if !iso.is_file() {
        bail!("Senbit ISO not found:\n  {}\nBuild it first: devtool build", iso.display());
    }
    let source = p.r(if raid { "tests/smoke/install-raid.toml" } else { "tests/smoke/install.toml" });
    if !source.is_file() {
        bail!("the answers file of the test is missing: {}", source.display());
    }

    let work = p.r("build/smoke");
    fs::create_dir_all(&work)?;
    let prepared = work.join("answers.toml");
    let disks = disk_paths(&work, raid);
    let disk = disks[0].clone();
    let socket = work.join("monitor.sock");
    let console_log = work.join("console.log");
    for old in disks.iter().chain(std::iter::once(&socket)) {
        let _ = fs::remove_file(old);
    }

    // The machine stays up after its first boot: the power button is pressed on a running system.
    answers::prepare_for_image(&source, &prepared, false)?;

    let size = if raid { RAID_DISK_SIZE } else { DISK_SIZE };
    ui::info(format!("Creating {} test disk(s) ({size} each)...", disks.len()));
    for each in &disks {
        proc::run(host::command("qemu-img").args(["create", "-f", "qcow2"]).arg(each).arg(size))?;
    }
    let firmware = image::firmware(&work, uefi)?;
    let mode = match (uefi, raid) {
        (true, true) => "UEFI, RAID",
        (true, false) => "UEFI",
        (false, true) => "BIOS, RAID",
        (false, false) => "BIOS",
    };

    // ---- 1. unattended installation -----------------------------------------------------------
    ui::info(format!("Test 1/2 ({mode}): unattended installation..."));
    let mut install = image::qemu(&disk, firmware.as_ref(), None, INSTALL_TIMEOUT_SECONDS);
    add_extra_disks(&mut install, &disks);
    install.args(["-cdrom"]).arg(&iso).args(["-boot", "d"]);
    install.args(["-fw_cfg"]).arg(format!("name=opt/senbit/install.toml,file={}", prepared.display()));
    if !image::run_watching(install, INSTALL_DONE)? {
        bail!("the installation did not report success: read the output above");
    }
    ui::ok("The installation went through.");

    // ---- 2. first boot, self-test, power button -----------------------------------------------
    ui::info(format!("Test 2/2 ({mode}): first boot, self-test, power button..."));
    let mut boot = image::qemu(&disk, firmware.as_ref(), Some(&socket), BOOT_TIMEOUT_SECONDS);
    add_extra_disks(&mut boot, &disks);
    boot.args(["-boot", "c"]);
    boot.stdin(Stdio::null()).stdout(Stdio::piped());

    let mut child = boot.spawn().context("cannot start QEMU (qemu-system-x86_64 and timeout are needed)")?;
    let stdout = child.stdout.take().context("cannot read the output of QEMU")?;
    let mut log = File::create(&console_log).with_context(|| format!("cannot write {}", console_log.display()))?;

    let mut outcome = Outcome::default();
    let mut pressed = false;

    for line in BufReader::new(stdout).split(b'\n') {
        let line = line.context("cannot read the output of QEMU")?;
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end();
        let _ = writeln!(log, "{text}");

        let Some(after) = text.split("[smoke] ").nth(1) else {
            continue;
        };
        if let Some((status, what)) = parse_check(after) {
            println!("  {status:<5} {what}");
            outcome.checks.push((status, what));
        } else if after.starts_with("SMOKE-READY") && !pressed {
            outcome.ready = true;
            pressed = true;
            ui::info("Self-test over: pressing the power button.");
            press_power_button(&socket)?;
        }
    }

    let status = child.wait()?;
    if status.code() == Some(124) {
        bail!("QEMU was stopped after {BOOT_TIMEOUT_SECONDS} seconds: the machine never powered off (console: {})", console_log.display());
    }
    outcome.powered_off = pressed && status.success();

    verdict(&outcome, &console_log)
}

fn verdict(outcome: &Outcome, console_log: &Path) -> Result<()> {
    let count = |wanted: &str| outcome.checks.iter().filter(|(status, _)| status == wanted).count();
    let (passed, failed, skipped) = (count("PASS"), count("FAIL"), count("SKIP"));

    println!();
    println!("Results");
    println!("  self-test:    {passed} passed, {failed} failed, {skipped} skipped");
    println!("  power button: {}", if outcome.powered_off { "the machine powered off by itself" } else { "FAILED" });
    println!("  console:      {}", console_log.display());

    if !outcome.ready {
        bail!("the installed system never reached the end of its self-test: read {}", console_log.display());
    }
    if failed > 0 {
        bail!("{failed} check(s) of the self-test failed (listed above)");
    }
    if !outcome.powered_off {
        bail!("the power button did not shut the machine down");
    }
    ui::ok("Every check passed.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_raid_test_has_three_disks() {
        let work = Path::new("/tmp/smoke");
        assert_eq!(disk_paths(work, false).len(), 1);
        let raid = disk_paths(work, true);
        assert_eq!(raid.len(), 3);
        assert_eq!(raid[0], work.join("smoke.qcow2"));
        assert_eq!(raid[2], work.join("smoke-3.qcow2"));
    }

    #[test]
    fn the_self_test_lines_are_read() {
        assert_eq!(parse_check("PASS login-service "), Some(("PASS".into(), "login-service".into())));
        assert_eq!(
            parse_check("FAIL snapshot-restore the file was not restored"),
            Some(("FAIL".into(), "snapshot-restore the file was not restored".into()))
        );
        assert_eq!(parse_check("SKIP firewall nft is not installed").unwrap().0, "SKIP");
        assert_eq!(parse_check("SMOKE-READY pass=20 fail=0 skip=3"), None);
        assert_eq!(parse_check("PASSED nothing"), None);
    }

    #[test]
    fn the_verdict_needs_every_part() {
        let log = Path::new("/tmp/console.log");
        let good = Outcome {
            checks: vec![("PASS".into(), "a".into()), ("SKIP".into(), "b".into())],
            ready: true,
            powered_off: true,
        };
        assert!(verdict(&good, log).is_ok());

        let failed = Outcome { checks: vec![("FAIL".into(), "a".into())], ready: true, powered_off: true };
        assert!(verdict(&failed, log).is_err());

        let stuck = Outcome { checks: vec![], ready: false, powered_off: false };
        assert!(verdict(&stuck, log).is_err());

        let no_power_off = Outcome { checks: vec![("PASS".into(), "a".into())], ready: true, powered_off: false };
        assert!(verdict(&no_power_off, log).is_err());
    }
}
