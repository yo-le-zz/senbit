//! senbit-login — Senbit console login service.
//!
//! Started by systemd (`senbit-login.service`) once the system is up. It is
//! fully independent from `senbit-init`, which only prepares the system and
//! then replaces itself with systemd (PID 1).
//!
//! What this program does:
//!   1. creates the system API socket (/run/senbit.sock) and serves the
//!      requests sent by the Senbit commands (reboot, shutdown, halt, poweroff,
//!      panic, ping, version: see docs/API.md). Only the main instance does it:
//!      the ones started on other terminals (senbit-login@tty2.service) get
//!      `--no-events`;
//!   2. watches the ACPI power button (a press powers the machine off);
//!   3. runs the login loop on the console (stdin/stdout are the console,
//!      set up by systemd: StandardInput=tty-force, TTYPath=/dev/console).
//!
//! Any fatal error makes the process exit with a non-zero status; systemd
//! restarts the service (Restart=always), so the console never stays dead.

#[macro_use]
mod log;

mod accounts;
mod button;
mod console;
mod events;
mod login;
mod power;
mod session;
mod shell;

use anyhow::{bail, Context, Result};

fn run() -> Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        bail!("senbit-login must run as root");
    }

    // systemd gives us /dev/console as controlling terminal; make sure of it
    // (best effort) so that Ctrl+C / job control work in the login prompt.
    console::acquire_controlling_tty();

    // NumLock on by default (best effort, VGA / framebuffer console only).
    console::enable_numlock();

    // Only the main instance (on /dev/console) owns the system API socket.
    let serves_events = !std::env::args().skip(1).any(|argument| argument == "--no-events");

    if serves_events {
        let listener = events::bind().context("failed to create the system event socket")?;

        std::thread::Builder::new()
            .name("senbit-events".into())
            .spawn(move || events::serve(listener))
            .context("failed to start the system event listener")?;

        // The ACPI power button powers the machine off (nothing else in Senbit reads it).
        button::watch();
    }

    login::run()
}

fn main() {
    log_info!("starting (pid {})", std::process::id());

    if let Err(error) = run() {
        log_error!("fatal: {error:#}");
        std::process::exit(1);
    }
}
