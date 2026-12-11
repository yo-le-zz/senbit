//! The other systems of the machine (dual boot), added to the GRUB menu.
//!
//! UEFI: Windows and the other Linux distributions have a loader on the EFI System Partition.
//! The installer lists it while the ESP is mounted and writes /etc/senbit/grub-extra.cfg, which
//! /usr/lib/senbit/grub-config appends to grub.cfg (and keeps appending at every update of the
//! kernel package). Each entry looks for its file when GRUB runs (`search --file`), so the entry
//! still works if the disks are reordered.
//!
//! BIOS: only Windows is looked for, when GRUB runs (the `bootmgr` file of its boot partition),
//! and it is started through its boot sector (`chainloader +1`).

use std::fs;
use std::path::Path;

/// A loader found on the ESP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OtherSystem {
    /// The menu title.
    pub title: String,
    /// Absolute path on the ESP, "/EFI/Microsoft/Boot/bootmgfw.efi".
    pub file: String,
}

/// Directories of the ESP that are not another system.
const SKIPPED: &[&str] = &["boot", "senbit", "microsoft"];

/// Only what is safe inside a double-quoted GRUB string.
fn clean_title(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == ' ' || c == '-' || c == '_' || c == '.' { c } else { '_' })
        .collect()
}

fn find_ignoring_case(directory: &Path, wanted: &str) -> Option<String> {
    for entry in fs::read_dir(directory).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.eq_ignore_ascii_case(wanted) {
            return Some(name);
        }
    }
    None
}

/// Lists the loaders of the other systems on a mounted ESP: Windows first, then each directory
/// of EFI/ that holds a shim or a GRUB.
pub fn detect_uefi(esp: &Path) -> Vec<OtherSystem> {
    let mut found = Vec::new();

    let Some(efi_name) = find_ignoring_case(esp, "EFI") else {
        return found;
    };
    let efi = esp.join(&efi_name);

    // Windows: EFI/Microsoft/Boot/bootmgfw.efi
    if let Some(microsoft) = find_ignoring_case(&efi, "Microsoft") {
        if let Some(boot) = find_ignoring_case(&efi.join(&microsoft), "Boot") {
            let directory = efi.join(&microsoft).join(&boot);
            if let Some(loader) = find_ignoring_case(&directory, "bootmgfw.efi") {
                found.push(OtherSystem {
                    title: "Windows Boot Manager".to_string(),
                    file: format!("/{efi_name}/{microsoft}/{boot}/{loader}"),
                });
            }
        }
    }

    let mut directories: Vec<String> = fs::read_dir(&efi)
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.path().is_dir())
                .map(|entry| entry.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    directories.sort();

    for directory in directories {
        if SKIPPED.contains(&directory.to_lowercase().as_str()) {
            continue;
        }
        let path = efi.join(&directory);
        let loader = ["shimx64.efi", "grubx64.efi", "shimaa64.efi", "grubaa64.efi"]
            .iter()
            .find_map(|name| find_ignoring_case(&path, name));
        if let Some(loader) = loader {
            found.push(OtherSystem {
                title: format!("{} (UEFI)", clean_title(&directory)),
                file: format!("/{efi_name}/{directory}/{loader}"),
            });
        }
    }

    found
}

/// The GRUB menu entries of /etc/senbit/grub-extra.cfg.
pub fn grub_snippet(systems: &[OtherSystem], legacy: bool) -> String {
    let mut text = String::from("# Other systems (written by the installer, appended to grub.cfg by grub-config)\n");

    if legacy {
        text.push_str(
            r#"if search --no-floppy --file --set=winroot /bootmgr; then
    menuentry "Windows" {
        insmod ntfs
        insmod chain
        search --no-floppy --file --set=root /bootmgr
        chainloader +1
    }
fi
"#,
        );
        return text;
    }

    for system in systems {
        text.push_str(&format!(
            r#"menuentry "{title}" {{
    insmod part_gpt
    insmod fat
    insmod chain
    search --no-floppy --file --set=root {file}
    chainloader {file}
}}
"#,
            title = clean_title(&system.title),
            file = system.file,
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(root: &Path, relative: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"x").unwrap();
    }

    #[test]
    fn windows_and_other_linux_are_found_but_not_senbit() {
        let esp = tempfile::tempdir().unwrap();
        touch(esp.path(), "EFI/Microsoft/Boot/bootmgfw.efi");
        touch(esp.path(), "EFI/ubuntu/shimx64.efi");
        touch(esp.path(), "EFI/ubuntu/grubx64.efi");
        touch(esp.path(), "EFI/fedora/grubx64.efi");
        touch(esp.path(), "EFI/Senbit/grubx64.efi");
        touch(esp.path(), "EFI/BOOT/BOOTX64.EFI");

        let found = detect_uefi(esp.path());
        let files: Vec<&str> = found.iter().map(|s| s.file.as_str()).collect();
        assert_eq!(
            files,
            vec![
                "/EFI/Microsoft/Boot/bootmgfw.efi",
                "/EFI/fedora/grubx64.efi",
                "/EFI/ubuntu/shimx64.efi"
            ]
        );
        assert_eq!(found[0].title, "Windows Boot Manager");
    }

    #[test]
    fn an_empty_esp_has_no_other_system() {
        let esp = tempfile::tempdir().unwrap();
        assert!(detect_uefi(esp.path()).is_empty());
    }

    #[test]
    fn the_snippet_is_made_of_safe_entries() {
        let systems = vec![OtherSystem { title: "bad\"name".into(), file: "/EFI/x/grubx64.efi".into() }];
        let text = grub_snippet(&systems, false);
        assert!(text.contains("menuentry \"bad_name\""));
        assert!(text.contains("chainloader /EFI/x/grubx64.efi"));
        assert!(grub_snippet(&[], true).contains("chainloader +1"));
    }
}
