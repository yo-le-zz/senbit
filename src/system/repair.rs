//! Maintenance of an installed Senbit, from the ISO.
//!
//! When the ISO starts and finds a Senbit already installed, it asks what to do (`menu`):
//! boot it, boot it in recovery mode, repair it, or install again. Repair is also what the ISO
//! entry "Senbit (repair an installed system)" starts directly (`senbit.repair=1` on the kernel
//! command line; GRUB only offers that entry when it finds an installed Senbit).
//!
//! Repair works with THE ISO'S OWN environment, not the installed system's: its BusyBox, its
//! cpio, its apt. So it still works when the installed system lost its /usr or its basic commands.
//! The installed root partition is mounted on /newroot (and nothing else), the filesystem is
//! checked, then `/usr/lib/senbit/repair` (a shell script of the ISO) offers the repairs:
//! missing system files restored from the ISO, Senbit packages downloaded from the update site,
//! configuration restored from a snapshot, boot menu rewritten, a shell.
//!
//! Nothing here changes the installed system by itself.

use std::io::{self, BufRead, Write};
use std::process::Command;

use colored::Colorize;

use crate::filesystem::check::{self, Outcome};
use crate::filesystem::{disk, fs as sysfs};
use crate::kernel::alim;
use crate::{log_error, log_warn};

const REPAIR_ROOT: &str = "/newroot";
const REPAIR_SCRIPT: &str = "/usr/lib/senbit/repair";

/// Seconds before the installed system boots by itself when nobody answers the menu.
const MENU_TIMEOUT_SECONDS: i32 = 5;

/// What the user chose when the ISO found an installed system.
pub enum Choice {
    Boot,
    Recovery,
    Repair,
    Reinstall,
}

/// True when the ISO was started in repair mode (`senbit.repair=1`).
pub fn requested() -> bool {
    std::fs::read_to_string("/proc/cmdline")
        .map(|cmdline| {
            cmdline
                .split_whitespace()
                .any(|word| word == "senbit.repair=1" || word == "senbit.repair")
        })
        .unwrap_or(false)
}

/// True when this is the ISO and not the installed disk: the boot entries of an installed
/// system always carry `root=UUID=...`, those of the ISO never do.
pub fn booted_from_iso() -> bool {
    std::fs::read_to_string("/proc/cmdline")
        .map(|cmdline| !cmdline.split_whitespace().any(|word| word.starts_with("root=")))
        .unwrap_or(false)
}

/// True when the menu must be shown: started from the ISO, and `senbit.noprompt` is not on the
/// kernel command line (a way to boot the installed system at once, for scripts and test VMs).
pub fn menu_wanted() -> bool {
    let skipped = std::fs::read_to_string("/proc/cmdline")
        .map(|cmdline| cmdline.split_whitespace().any(|word| word == "senbit.noprompt"))
        .unwrap_or(false);

    booted_from_iso() && !skipped
}

fn read_line() -> String {
    let mut line = String::new();
    let _ = io::stdin().lock().read_line(&mut line);
    line.trim().to_string()
}

/// One line typed within `seconds`, or None when nobody typed anything.
pub fn read_line_within(seconds: i32) -> Option<String> {
    let mut descriptors = [libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    }];

    let ready = unsafe { libc::poll(descriptors.as_mut_ptr(), 1, seconds * 1000) };
    if ready <= 0 {
        return None;
    }
    Some(read_line())
}

fn ask_yes_no(question: &str) -> bool {
    print!("{question} [y/N] ");
    let _ = io::stdout().flush();
    matches!(read_line().to_lowercase().as_str(), "y" | "yes" | "o" | "oui")
}

fn wait_for_enter(message: &str) {
    print!("{message}");
    let _ = io::stdout().flush();
    let _ = read_line();
}

/// What to do when the ISO finds an installed system. Booting it is the default: nobody typing
/// anything gets the system as before, a few seconds later.
pub fn menu(partition: &str) -> Choice {
    println!();
    println!("{}", "A Senbit is installed on this machine".bold());
    println!("(found on /dev/{partition}; you are running the ISO)");
    println!();
    println!("  1) Boot the installed Senbit              [default]");
    println!("  2) Boot it in recovery mode (a root shell, the services stopped)");
    println!("  3) Repair it (works even if system files are missing)");
    println!("  4) Install Senbit again (erases the disk you choose)");
    println!();
    print!("Choice, the system boots by itself in {MENU_TIMEOUT_SECONDS} seconds: ");
    let _ = io::stdout().flush();

    match read_line_within(MENU_TIMEOUT_SECONDS).as_deref() {
        Some("2") => Choice::Recovery,
        Some("3") => Choice::Repair,
        Some("4") => Choice::Reinstall,
        _ => Choice::Boot,
    }
}

fn show(outcome: &Outcome) {
    match outcome {
        Outcome::Clean => println!("{}", "Filesystem: clean.".green()),
        Outcome::Repaired => println!("{}", "Filesystem: errors were found and repaired.".yellow()),
        Outcome::NeedsAttention(why) => println!(
            "{}",
            format!("Filesystem: {why}. Run a full check, then try again.").red()
        ),
        Outcome::NotChecked(why) => println!("{}", format!("Filesystem: not checked ({why}).").yellow()),
    }
}

/// A shell of the ISO itself, for when the repair tool cannot run.
fn open_live_shell() {
    println!("Shell of the ISO. The installed system, if it could be mounted, is on {REPAIR_ROOT}.");
    println!("Type 'exit' to leave.");
    let _ = Command::new("/bin/sh").env("PS1", "(repair) # ").status();
}

/// Starts repair mode directly (kernel command line `senbit.repair=1`). Never returns.
pub fn run() -> ! {
    match disk::detect_installation() {
        Some(partition) => run_on(&partition),
        None => {
            log_error!("{}", "No Senbit installation found on this machine.".red());
            wait_for_enter("Press Enter to reboot. ");
            alim::do_reboot();
        }
    }
}

/// Repairs the installed system found on `partition`. Never returns: it ends with a reboot.
pub fn run_on(partition: &str) -> ! {
    println!();
    println!("{}", "Senbit repair mode".bold());
    println!("Nothing is changed until you do it yourself.");
    println!();
    println!("Senbit found on /dev/{partition}.");

    // Automatic check first (quick when the filesystem is clean), full check on request.
    show(&check::check_root(partition, false));
    if ask_yes_no("Run a full filesystem check (e2fsck -f -y)? It can take a while.") {
        show(&check::check_root(partition, true));
    }

    // Only the root partition is mounted here: the tool brings the rest (dev, proc...) itself
    // when it needs a shell inside the system, so a damaged root cannot make this step fail.
    let mounted = std::fs::create_dir_all(REPAIR_ROOT)
        .map_err(anyhow::Error::from)
        .and_then(|()| sysfs::mount(&format!("/dev/{partition}"), REPAIR_ROOT, None));

    match mounted {
        Ok(()) => match Command::new(REPAIR_SCRIPT).arg(REPAIR_ROOT).status() {
            Ok(_) => {}
            Err(error) => {
                log_warn!("{}", format!("The repair tool cannot start: {error}").yellow());
                open_live_shell();
            }
        },
        Err(error) => {
            log_error!("{}", format!("Cannot mount /dev/{partition}: {error:#}").red());
            println!("The partition is /dev/{partition}: you can work on it by hand.");
            open_live_shell();
        }
    }

    // Flush everything, then detach the mounts (the ones of the repair shell go with it).
    unsafe {
        libc::sync();
    }
    if let Err(error) = sysfs::lazy_unmount(REPAIR_ROOT) {
        log_warn!("{}", format!("Could not unmount {REPAIR_ROOT}: {error}").yellow());
    }
    unsafe {
        libc::sync();
    }

    println!("Rebooting...");
    alim::do_reboot();
}
