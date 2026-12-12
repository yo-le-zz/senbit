//! The names that depend on the architecture Senbit itself is built for (x86_64 or arm64): the
//! installer installs the bootloader of the machine it runs on.

#[cfg(target_arch = "aarch64")]
mod names {
    pub const GRUB_EFI_TARGET: &str = "arm64-efi";
    pub const GRUB_EFI_DIRS: &[&str] = &["/usr/lib/grub/arm64-efi", "/usr/lib64/grub/arm64-efi"];
    pub const FALLBACK_LOADER: &str = "BOOTAA64.EFI";
    pub const GRUB_EFI: &str = "grubaa64.efi";
    pub const SHIM: &str = "shimaa64.efi";
    pub const MOK_MANAGER: &str = "mmaa64.efi";
    pub const SERIAL_CONSOLE: &str = "ttyAMA0";
}

#[cfg(not(target_arch = "aarch64"))]
mod names {
    pub const GRUB_EFI_TARGET: &str = "x86_64-efi";
    pub const GRUB_EFI_DIRS: &[&str] = &["/usr/lib/grub/x86_64-efi", "/usr/lib64/grub/x86_64-efi"];
    pub const FALLBACK_LOADER: &str = "BOOTX64.EFI";
    pub const GRUB_EFI: &str = "grubx64.efi";
    pub const SHIM: &str = "shimx64.efi";
    pub const MOK_MANAGER: &str = "mmx64.efi";
    pub const SERIAL_CONSOLE: &str = "ttyS0";
}

pub use names::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_belong_together() {
        assert!(GRUB_EFI_DIRS.iter().all(|dir| dir.ends_with(GRUB_EFI_TARGET)));
        assert!(FALLBACK_LOADER.ends_with(".EFI"));
        assert!(SHIM.ends_with(".efi") && MOK_MANAGER.ends_with(".efi") && GRUB_EFI.ends_with(".efi"));
    }
}
