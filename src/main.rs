// src/main.rs

// Cosmetics
use colored::Colorize;

// modules
mod filesystem;
mod installation;
mod kernel;
mod system;
mod utils;

// imports
use filesystem::{disk, fs};
use installation::autoinstall;
use installation::install;
use kernel::alim;
use system::entry;
use utils::clear;

// clear() wrapper
fn clear() {
    if clear::clear_screen().is_err() {
        clear::clear_screen_ansi();
    }
}

fn yes_installation(sys_disk: &str, recovery: bool) {
    log_info!("{}", "Starting system initialization...".cyan());

    // start_system() replaces this process with systemd (exec): it can only
    // come back with an error.
    match entry::start_system(sys_disk, recovery) {
        Err(e) => {
            kpanic!("Failed to start system: {:#}", e);
        }
        Ok(never) => match never {},
    }
}

fn no_installation(found: Option<autoinstall::Found>) {
    log_info!("{}", "Starting system installation...".cyan());

    match install::install_system(found) {
        Ok(install::Outcome::Installed) => {
            log_info!("{}", "Installation completed successfully.".green());
            kernel::kmsg::mark("senbit-init: Installation completed successfully");
        }
        Ok(install::Outcome::InstalledPowerOff) => {
            log_info!("{}", "Installation completed successfully. Powering off...".green());
            kernel::kmsg::mark("senbit-init: Installation completed successfully");
            alim::do_power_off();
        }
        Ok(install::Outcome::Cancelled) => {
            log_info!(
                "{}",
                "Installation cancelled: nothing was modified. Rebooting...".yellow()
            );
        }
        Err(e) => {
            kpanic!("Failed to install: {}", e);
        }
    }
}

fn main() {
    // A Rust panic must show the Senbit panic screen, not kill PID 1 silently.
    kernel::panic::install_hook();

    // PID 1 is responsible for setting the PATH environment variable
    unsafe {
        std::env::set_var(
            "PATH",
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
        );
    }

    clear();

    // start different steps
    log_info!("{}", "Senbit init starting...".cyan());

    // mount filesystems
    log_info!("{}", "Mounting filesystems...".cyan());
    if let Err(e) = fs::mount_filesystems() {
        kpanic!(format!("Failed to mount filesystems: {}", e));
    }
    log_info!("{}", "Filesystems mounted successfully.".green());

    // Load the console font as early as possible so the installer uses it
    // too (the shell only loads it after login). /dev must be mounted first.
    system::init::console::load_font();

    // RAID arrays and LVM volumes first: the installed system, or the disks to install on, may
    // be on one of them. Nothing happens on a machine that has none.
    filesystem::storage::activate();

    // Repair mode (ISO entry "repair an installed system"): never starts the system.
    if system::repair::requested() {
        system::repair::run();
    }

    // disk detection
    log_info!("{}", "Detecting disks...".cyan());

    let installed = disk::detect_installation();
    match installed {
        Some(p) => {
            log_info!("{}", format!("Senbit installed on {}", p).green());

            // Started from the ISO with a system already installed: offer to boot it, to boot it
            // in recovery mode, to repair it, or to install again. From the installed disk
            // itself (the GRUB entries carry root=), there is nothing to ask.
            if system::repair::menu_wanted() {
                match autoinstall::find() {
                    // An answers file with force = true: install again at once, no question.
                    Some(Ok(found)) if found.answers.install.force => no_installation(Some(found)),
                    _ => match system::repair::menu(&p) {
                        system::repair::Choice::Boot => yes_installation(&p, false),
                        system::repair::Choice::Recovery => yes_installation(&p, true),
                        system::repair::Choice::Repair => system::repair::run_on(&p),
                        system::repair::Choice::Reinstall => no_installation(None),
                    },
                }
            } else {
                yes_installation(&p, false);
            }
        }
        None => {
            log_error!("{}", "No Senbit installation found.".red());
            no_installation(None);
        }
    }

    alim::do_reboot();
}
