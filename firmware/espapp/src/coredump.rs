//! The core dump in flash (S3 images: the `coredump` partition, ELF
//! format, written by ESP-IDF's panic handler): its summary for the crash
//! report, `hub/crash/coredump` reads of its ELF and its erasure.
//!
//! ESP-IDF keeps a dump until the next panic overwrites it. Which crash
//! wrote it: a dump that changed since the last boot (its length and
//! checksum, kept in RTC memory) was written by the previous boot's crash,
//! as is one whose crashed PC is the panic record's. Images without a
//! `coredump` partition (the classic ESP32 gateways) have none.

use hub_app::crash::Coredump;

/// What the dump's summary adds to a report without a panic record.
pub struct Summary {
    /// PCs as ESP-IDF's backtrace prints them.
    pub backtrace: Vec<u32>,
    /// The walk stopped at an invalid frame.
    pub corrupted: bool,
    /// Xtensa EXCCAUSE.
    pub exccause: u32,
    /// Xtensa EXCVADDR.
    pub excvaddr: u32,
}

#[cfg(esp_idf_esp_coredump_enable_to_flash)]
mod imp {
    use std::sync::Mutex;

    use esp_idf_svc::sys;
    use hub_app::crash::Coredump;

    use super::Summary;

    /// The dump's place: image address, ELF offset in it, image length,
    /// its checksum word.
    #[derive(Clone)]
    pub struct Dump {
        addr: usize,
        elf: usize,
        len: usize,
        sum: u32,
        pub info: Coredump,
    }

    /// The dump found at the first use (None: none), forgotten when erased.
    static DUMP: Mutex<Option<Option<Dump>>> = Mutex::new(None);

    /// The last dump's length and checksum word (magic first).
    #[unsafe(link_section = ".rtc_noinit")]
    static mut SEEN: [u32; 3] = [0; 3];
    const SEEN_MAGIC: u32 = u32::from_le_bytes(*b"CDS1");

    fn read(addr: usize, buf: &mut [u8]) -> Result<(), String> {
        let e = unsafe { sys::esp_flash_read(core::ptr::null_mut(), buf.as_mut_ptr().cast(), addr as u32, buf.len() as u32) };
        if e == sys::ESP_OK { Ok(()) } else { Err(format!("flash read: error {e}")) }
    }

    fn load() -> Option<(Dump, Summary)> {
        let (mut addr, mut len) = (0usize, 0usize);
        if unsafe { sys::esp_core_dump_image_get(&mut addr, &mut len) } != sys::ESP_OK {
            return None;
        }
        let mut header = [0u8; 28];
        read(addr, &mut header).ok()?;
        let (elf, size) = hub_app::crash::coredump_elf_span(&header, len)?;
        let mut sum = [0u8; 4];
        read(addr + len - 4, &mut sum).ok()?;
        let mut s = sys::esp_core_dump_summary_t::default();
        let summary = unsafe { sys::esp_core_dump_get_summary(&mut s) } == sys::ESP_OK;
        let c = |b: &mut dyn Iterator<Item = u8>| {
            let b: Vec<u8> = b.take_while(|&c| c != 0).collect();
            String::from_utf8_lossy(&b).into_owned()
        };
        let bt = &s.exc_bt_info;
        let info = Coredump {
            size,
            elf_sha256: if summary { c(&mut s.app_elf_sha256.iter().copied()) } else { String::new() },
            pc: s.exc_pc,
            task: c(&mut s.exc_task.iter().map(|&b| b as u8)),
        };
        let summary = Summary {
            // Already as ESP-IDF prints them (esp_cpu_process_stack_pc).
            backtrace: bt.bt[..(bt.depth as usize).min(bt.bt.len())].to_vec(),
            corrupted: bt.corrupted,
            exccause: s.ex_info.exc_cause,
            excvaddr: s.ex_info.exc_vaddr,
        };
        Some((Dump { addr, elf, len, sum: u32::from_le_bytes(sum), info }, summary))
    }

    fn get() -> Option<Dump> {
        let mut g = DUMP.lock().unwrap();
        g.get_or_insert_with(|| load().map(|d| d.0)).clone()
    }

    pub fn of_last_crash(pc: Option<u32>, elf_sha256: &str) -> Option<(Coredump, Summary)> {
        let loaded = load();
        let now = loaded.as_ref().map_or([SEEN_MAGIC, 0, 0], |(d, _)| [SEEN_MAGIC, d.len as u32, d.sum]);
        // SAFETY: only this function (once per crash, at the app's start) uses it.
        let seen = unsafe { &mut *(&raw mut SEEN) };
        let new = *seen != now;
        *seen = now;
        *DUMP.lock().unwrap() = Some(loaded.as_ref().map(|d| d.0.clone()));
        let (d, s) = loaded?;
        let firmware = elf_sha256.is_empty() || d.info.elf_sha256.is_empty() || elf_sha256.starts_with(&d.info.elf_sha256);
        ((new || pc == Some(d.info.pc)) && firmware).then_some((d.info, s))
    }

    pub fn info() -> Option<Coredump> {
        get().map(|d| d.info)
    }

    pub fn read_elf(offset: usize, buf: &mut [u8]) -> Result<usize, String> {
        let d = get().ok_or("no core dump in flash")?;
        let n = buf.len().min(d.info.size.saturating_sub(offset));
        read(d.addr + d.elf + offset, &mut buf[..n])?;
        Ok(n)
    }

    pub fn erase() -> Result<(), String> {
        let e = unsafe { sys::esp_core_dump_image_erase() };
        *DUMP.lock().unwrap() = Some(None);
        if e == sys::ESP_OK { Ok(()) } else { Err(format!("core dump erase: error {e}")) }
    }
}

/// The core dump of the previous boot's crash (`pc`, `elf_sha256`: its
/// panic record's, if any), with its summary; marks the dump in flash as
/// seen.
pub fn of_last_crash(pc: Option<u32>, elf_sha256: &str) -> Option<(Coredump, Summary)> {
    #[cfg(esp_idf_esp_coredump_enable_to_flash)]
    return imp::of_last_crash(pc, elf_sha256);
    #[cfg(not(esp_idf_esp_coredump_enable_to_flash))]
    {
        let _ = (pc, elf_sha256);
        None
    }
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
