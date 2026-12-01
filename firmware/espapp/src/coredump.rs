//! The core dump in flash (S3 images: the `coredump` partition, ELF
//! format, written by ESP-IDF's panic handler): which crash wrote it,
//! `hub/crash/coredump` reads of its ELF and its erasure.
//!
//! ESP-IDF keeps a dump until the next panic overwrites it. Every boot
//! notes the dump's identity (the ELF's length and the image's checksum)
//! in RTC memory ([`note_boot`]): a dump that differs from the previous
//! boot's note was written by the previous boot's crash. Images without a
//! `coredump` partition (the classic ESP32 gateways, the 4 MB S3 safeboot
//! layout) have none ([`kept`]).

use hub_app::crash::Coredump;

#[cfg(esp_idf_esp_coredump_enable_to_flash)]
mod imp {
    use core::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    use esp_idf_svc::sys;
    use hub_app::crash::Coredump;

    /// The dump's place: image address, ELF offset in it, its identity.
    #[derive(Clone, Copy)]
    pub struct Dump {
        addr: usize,
        elf: usize,
        pub info: Coredump,
    }

    /// The dump found at boot (None: none), forgotten when erased.
    static DUMP: Mutex<Option<Dump>> = Mutex::new(None);
    /// The dump in flash at boot differs from the previous boot's.
    static NEW: AtomicBool = AtomicBool::new(false);

    /// The dump's ELF length and checksum at the last boot (magic first).
    #[unsafe(link_section = ".rtc_noinit")]
    static mut SEEN: [u32; 3] = [0; 3];
    const SEEN_MAGIC: u32 = u32::from_le_bytes(*b"CDS2");

    fn read(addr: usize, buf: &mut [u8]) -> Result<(), String> {
        let e = unsafe { sys::esp_flash_read(core::ptr::null_mut(), buf.as_mut_ptr().cast(), addr as u32, buf.len() as u32) };
        if e == sys::ESP_OK { Ok(()) } else { Err(format!("flash read: error {e}")) }
    }

    fn load() -> Option<Dump> {
        let (mut addr, mut len) = (0usize, 0usize);
        if unsafe { sys::esp_core_dump_image_get(&mut addr, &mut len) } != sys::ESP_OK {
            return None;
        }
        let mut header = [0u8; 28];
        read(addr, &mut header).ok()?;
        let (elf, size) = hub_app::crash::coredump_elf_span(&header, len)?;
        // The image's last word: the CRC32, or the last word of the SHA-256.
        let mut sum = [0u8; 4];
        read(addr + len - 4, &mut sum).ok()?;
        Some(Dump { addr, elf, info: Coredump { size, checksum: u32::from_le_bytes(sum) } })
    }

    pub fn note_boot() {
        let d = load();
        let now = d.map_or([SEEN_MAGIC, 0, 0], |d| [SEEN_MAGIC, d.info.size as u32, d.info.checksum]);
        // SAFETY: once, at start-up (cpanic::init), before other threads.
        let seen = unsafe { &mut *(&raw mut SEEN) };
        NEW.store(d.is_some() && *seen != now, Ordering::Relaxed);
        *seen = now;
        *DUMP.lock().unwrap() = d;
    }

    pub fn of_last_crash() -> Option<Coredump> {
        NEW.load(Ordering::Relaxed).then(info).flatten()
    }

    pub fn info() -> Option<Coredump> {
        DUMP.lock().unwrap().map(|d| d.info)
    }

    pub fn read_elf(offset: usize, buf: &mut [u8]) -> Result<usize, String> {
        let d = (*DUMP.lock().unwrap()).ok_or("no core dump in flash")?;
        let n = buf.len().min(d.info.size.saturating_sub(offset));
        read(d.addr + d.elf + offset, &mut buf[..n])?;
        Ok(n)
    }

    pub fn erase() -> Result<(), String> {
        let e = unsafe { sys::esp_core_dump_image_erase() };
        *DUMP.lock().unwrap() = None;
        if e == sys::ESP_OK { Ok(()) } else { Err(format!("core dump erase: error {e}")) }
    }
}

/// Notes the dump in flash (once, at start-up: `cpanic::init`).
pub fn note_boot() {
    #[cfg(esp_idf_esp_coredump_enable_to_flash)]
    imp::note_boot();
}

/// The core dump the previous boot's crash wrote (a dump new at this boot).
pub fn of_last_crash() -> Option<Coredump> {
    #[cfg(esp_idf_esp_coredump_enable_to_flash)]
    return imp::of_last_crash();
    #[cfg(not(esp_idf_esp_coredump_enable_to_flash))]
    None
}

/// Whether core dumps are kept: the image writes them to flash and the
/// table has their partition (the 4 MB S3 layout has none).
pub fn kept() -> bool {
    #[cfg(esp_idf_esp_coredump_enable_to_flash)]
    return !unsafe {
        esp_idf_svc::sys::esp_partition_find_first(
            esp_idf_svc::sys::esp_partition_type_t_ESP_PARTITION_TYPE_DATA,
            esp_idf_svc::sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_DATA_COREDUMP,
            core::ptr::null(),
        )
    }
    .is_null();
    #[cfg(not(esp_idf_esp_coredump_enable_to_flash))]
    false
}

/// The core dump in flash.
pub fn info() -> Option<Coredump> {
    #[cfg(esp_idf_esp_coredump_enable_to_flash)]
    return imp::info();
    #[cfg(not(esp_idf_esp_coredump_enable_to_flash))]
    None
}

/// Reads the dump's ELF from `offset`.
pub fn read(offset: usize, buf: &mut [u8]) -> Result<usize, String> {
    #[cfg(esp_idf_esp_coredump_enable_to_flash)]
    return imp::read_elf(offset, buf);
    #[cfg(not(esp_idf_esp_coredump_enable_to_flash))]
    {
        let _ = (offset, buf);
        Err("this image keeps no core dump".into())
    }
}

/// Erases the dump.
pub fn erase() -> Result<(), String> {
    #[cfg(esp_idf_esp_coredump_enable_to_flash)]
    return imp::erase();
    #[cfg(not(esp_idf_esp_coredump_enable_to_flash))]
    Ok(())
}
