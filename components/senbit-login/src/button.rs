//! The power button.
//!
//! The kernel turns the ACPI power button into a key event (KEY_POWER) on an input device named
//! "Power Button". Nothing else in Senbit reads it (`systemd-logind`, which would, is not part of
//! Senbit), so this does: a press asks for a power off, exactly like the `poweroff` command, and
//! systemd stops every service in order. In QEMU, `system_powerdown` in the monitor is a press.
//!
//! Only the main instance of senbit-login watches (the one that owns the system API socket).

use std::fs::File;
use std::io::Read;
use std::time::Duration;

use crate::power::{self, PowerAction};

/// `struct input_event` is a timestamp (16 bytes), then type (2), code (2) and value (4).
const EVENT_SIZE: usize = 24;
const EV_KEY: u16 = 1;
const KEY_POWER: u16 = 116;

/// The event devices that are a power button, from /sys/class/input/event*/device/name.
fn power_button_devices() -> Vec<String> {
    let mut found = Vec::new();

    let Ok(entries) = std::fs::read_dir("/sys/class/input") else {
        return found;
    };

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("event") {
            continue;
        }
        let label = std::fs::read_to_string(entry.path().join("device/name")).unwrap_or_default();
        if label.contains("Power Button") {
            found.push(format!("/dev/input/{name}"));
        }
    }
    found
}

/// True for the PRESS of the power button: a key event, KEY_POWER, value 1 (0 is the release,
/// 2 the auto-repeat).
fn is_power_press(event: &[u8]) -> bool {
    if event.len() < EVENT_SIZE {
        return false;
    }

    let kind = u16::from_ne_bytes([event[16], event[17]]);
    let code = u16::from_ne_bytes([event[18], event[19]]);
    let value = i32::from_ne_bytes([event[20], event[21], event[22], event[23]]);

    kind == EV_KEY && code == KEY_POWER && value == 1
}

/// Starts one watcher thread per power button. Returns at once.
pub fn watch() {
    for device in power_button_devices() {
        let spawned = std::thread::Builder::new()
            .name("senbit-power-button".into())
            .spawn(move || read_loop(&device));

        if let Err(error) = spawned {
            log_warn!("cannot watch the power button: {error}");
        }
    }
}

fn read_loop(device: &str) {
    let mut file = match File::open(device) {
        Ok(file) => file,
        Err(error) => {
            log_warn!("cannot open {device}: {error}");
            return;
        }
    };

    log_info!("watching the power button on {device}");

    let mut event = [0u8; EVENT_SIZE];
    loop {
        // Blocks until the kernel has an event. An error means that the device is gone.
        if file.read_exact(&mut event).is_err() {
            return;
        }

        if is_power_press(&event) {
            log_info!("power button pressed: powering off");

            if let Err(error) = power::request(PowerAction::Poweroff) {
                log_error!("cannot power off: {error:#}");
            }

            // One request is enough: systemd is already stopping everything.
            std::thread::sleep(Duration::from_secs(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: u16, code: u16, value: i32) -> [u8; EVENT_SIZE] {
        let mut bytes = [0u8; EVENT_SIZE];
        bytes[16..18].copy_from_slice(&kind.to_ne_bytes());
        bytes[18..20].copy_from_slice(&code.to_ne_bytes());
        bytes[20..24].copy_from_slice(&value.to_ne_bytes());
        bytes
    }

    #[test]
    fn only_the_press_of_the_power_key_counts() {
        assert!(is_power_press(&event(EV_KEY, KEY_POWER, 1)));
        assert!(!is_power_press(&event(EV_KEY, KEY_POWER, 0))); // release
        assert!(!is_power_press(&event(EV_KEY, KEY_POWER, 2))); // auto-repeat
        assert!(!is_power_press(&event(EV_KEY, 30, 1))); // another key
        assert!(!is_power_press(&event(0, KEY_POWER, 1))); // not a key event
        assert!(!is_power_press(&[0u8; 8])); // truncated
    }
}
