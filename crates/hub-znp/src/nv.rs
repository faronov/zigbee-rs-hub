//! NV access of Z-Stack 3.x.0 through MT: the legacy OSAL items
//! (`SYS_OSAL_NV_*`, 16-bit IDs) and the extended items of the Z-Stack
//! system (`SYS_NV_*`: item and sub-item, one sub-item per table entry).
//! Reads and writes go in chunks the MT frame holds; an item is created or
//! resized only when the caller allows it (zigpy-znp `nvram.py` does the
//! same).

use crate::command::{Request, Response};
use crate::host::{Clock, HostError, Transport, ZnpHost};
use crate::types::{Status, exnv};

/// Bytes per NV read or write frame (zigpy-znp: 244).
pub const NV_CHUNK: usize = 244;

impl<T: Transport, C: Clock> ZnpHost<T, C> {
    /// The length of OSAL item `id` (0: absent).
    pub fn osal_len(&mut self, id: u16) -> Result<u16, HostError> {
        match self.call(&Request::OsalNvLength { id })? {
            Response::OsalNvLength { len } => Ok(len),
            other => Err(unexpected(&Request::OsalNvLength { id }, &other)),
        }
    }

    /// OSAL item `id`, `None` when absent. An item the NCP refuses to
    /// read (security items of some builds) is
    /// [`HostError::Status`] `INVALID_PARAMETER`.
    pub fn osal_read(&mut self, id: u16) -> Result<Option<Vec<u8>>, HostError> {
        let len = usize::from(self.osal_len(id)?);
        if len == 0 {
            return Ok(None);
        }
        let mut data = Vec::with_capacity(len);
        while data.len() < len {
            let req = Request::OsalNvReadExt {
                id,
                offset: data.len() as u16,
            };
            match self.call_ok(&req)? {
                Response::OsalNvRead { data: chunk, .. } if !chunk.is_empty() => {
                    data.extend_from_slice(&chunk)
                }
                other => return Err(unexpected(&req, &other)),
            }
        }
        data.truncate(len);
        Ok(Some(data))
    }

    /// Writes OSAL item `id`. A missing item, or one of another length, is
    /// created (deleted first) only with `create`; otherwise it is
    /// [`HostError::Status`] `NV_ITEM_UNINIT` / `NV_BAD_ITEM_LEN`.
    pub fn osal_write(&mut self, id: u16, value: &[u8], create: bool) -> Result<(), HostError> {
        let len = self.osal_len(id)?;
        self.osal_write_len(id, value, len, create)
    }

    /// [`osal_write`](Self::osal_write) with the item's length `len` read
    /// before ([`osal_len`](Self::osal_len)): writes only, no read.
    pub fn osal_write_len(
        &mut self,
        id: u16,
        value: &[u8],
        len: u16,
        create: bool,
    ) -> Result<(), HostError> {
        if usize::from(len) != value.len() {
            let status = if len == 0 {
                Status::NV_ITEM_UNINIT
            } else {
                Status::NV_BAD_ITEM_LEN
            };
            if !create {
                return Err(HostError::Status {
                    subsystem: 0x01,
                    id: crate::command::id::SYS_OSAL_NV_WRITE_EXT,
                    status,
                });
            }
            if len != 0 {
                self.call_ok(&Request::OsalNvDelete { id, len })?;
            }
            let init = Request::OsalNvItemInit {
                id,
                len: value.len() as u16,
                init: value[..value.len().min(NV_CHUNK)].to_vec(),
            };
            // NV_ITEM_UNINIT: created now (SUCCESS: it existed).
            match self.call(&init)?.status() {
                Some(s) if s == Status::NV_ITEM_UNINIT || s.is_success() => {}
                Some(status) => {
                    let (subsystem, id) = init.ids();
                    return Err(HostError::Status {
                        subsystem,
                        id,
                        status,
                    });
                }
                None => return Err(unexpected(&init, &Response::Random { value: 0 })),
            }
        }
        for (i, chunk) in value.chunks(NV_CHUNK).enumerate() {
            self.call_ok(&Request::OsalNvWriteExt {
                id,
                offset: (i * NV_CHUNK) as u16,
                data: chunk.to_vec(),
            })?;
        }
        Ok(())
    }

    /// Deletes OSAL item `id`; whether it existed.
    pub fn osal_delete(&mut self, id: u16) -> Result<bool, HostError> {
        let len = self.osal_len(id)?;
        self.osal_delete_len(id, len)
    }

    /// [`osal_delete`](Self::osal_delete) with the length `len` read
    /// before: no read.
    pub fn osal_delete_len(&mut self, id: u16, len: u16) -> Result<bool, HostError> {
        if len == 0 {
            return Ok(false);
        }
        let r = self.call(&Request::OsalNvDelete { id, len })?;
        Ok(r.status().is_some_and(Status::is_success))
    }

    /// The length of extended item `(item, sub)` (0: absent).
    pub fn nv_len(&mut self, item: u16, sub: u16) -> Result<u32, HostError> {
        let req = Request::NvLength {
            sys: exnv::ZSTACK_SYS_ID,
            item,
            sub,
        };
        match self.call(&req)? {
            Response::NvLength { len } => Ok(len),
            other => Err(unexpected(&req, &other)),
        }
    }

    /// Extended item `(item, sub)`, `None` when absent.
    pub fn nv_read(&mut self, item: u16, sub: u16) -> Result<Option<Vec<u8>>, HostError> {
        let len = self.nv_len(item, sub)? as usize;
        if len == 0 {
            return Ok(None);
        }
        let mut data = Vec::with_capacity(len);
        while data.len() < len {
            let req = Request::NvRead {
                sys: exnv::ZSTACK_SYS_ID,
                item,
                sub,
                offset: data.len() as u16,
                len: (len - data.len()).min(NV_CHUNK) as u8,
            };
            match self.call_ok(&req)? {
                Response::NvRead { data: chunk, .. } if !chunk.is_empty() => {
                    data.extend_from_slice(&chunk)
                }
                other => return Err(unexpected(&req, &other)),
            }
        }
        data.truncate(len);
        Ok(Some(data))
    }

    /// Writes extended item `(item, sub)`, created (or resized) only with
    /// `create`; `Ok(false)` when it is absent and not created.
    pub fn nv_write(
        &mut self,
        item: u16,
        sub: u16,
        value: &[u8],
        create: bool,
    ) -> Result<bool, HostError> {
        let sys = exnv::ZSTACK_SYS_ID;
        let len = self.nv_len(item, sub)?;
        if len as usize != value.len() {
            if !create {
                if len == 0 {
                    return Ok(false);
                }
                return Err(HostError::Status {
                    subsystem: 0x01,
                    id: crate::command::id::SYS_NV_WRITE,
                    status: Status::NV_BAD_ITEM_LEN,
                });
            }
            if len != 0 {
                self.call_ok(&Request::NvDelete { sys, item, sub })?;
            }
            let req = Request::NvCreate {
                sys,
                item,
                sub,
                len: value.len() as u32,
            };
            match self.call(&req)?.status() {
                Some(s) if s.is_success() || s == Status::NV_ITEM_UNINIT => {}
                Some(status) => {
                    let (subsystem, id) = req.ids();
                    return Err(HostError::Status {
                        subsystem,
                        id,
                        status,
                    });
                }
                None => return Err(unexpected(&req, &Response::Random { value: 0 })),
            }
        }
        for (i, chunk) in value.chunks(NV_CHUNK).enumerate() {
            self.call_ok(&Request::NvWrite {
                sys,
                item,
                sub,
                offset: (i * NV_CHUNK) as u16,
                data: chunk.to_vec(),
            })?;
        }
        Ok(true)
    }

    /// Each entry of table `item` (sub-items 0, 1, … up to the first
    /// absent one, at most `max`) handed to `f` with its sub-item, one at a
    /// time: the caller keeps what it needs, not the table (a Koenkk build
    /// has 285 address manager entries and hundreds of key slots: some
    /// 20 KB as a table of vectors, on a hub without PSRAM). Returns how
    /// many entries the table has.
    pub fn nv_scan_table(
        &mut self,
        item: u16,
        max: u16,
        mut f: impl FnMut(u16, &[u8]),
    ) -> Result<u16, HostError> {
        // The entries of a table have one size: after the first, one read
        // each (a failed read asks the length, which ends the table when
        // the entry is absent). Z-Stack 3.x.0 builds keep hundreds of
        // address manager entries.
        let mut len = 0;
        for sub in 0..max {
            if (1..=NV_CHUNK).contains(&len) {
                let req = Request::NvRead {
                    sys: exnv::ZSTACK_SYS_ID,
                    item,
                    sub,
                    offset: 0,
                    len: len as u8,
                };
                match self.call_ok(&req) {
                    Ok(Response::NvRead { data, .. }) if data.len() == len => {
                        f(sub, &data);
                        continue;
                    }
                    Ok(_) | Err(HostError::Status { .. }) => {}
                    Err(e) => return Err(e),
                }
            }
            match self.nv_read(item, sub)? {
                Some(v) => {
                    if sub == 0 {
                        len = v.len();
                    }
                    f(sub, &v);
                }
                None => return Ok(sub),
            }
        }
        Ok(max)
    }

    /// Overwrites the existing entries of table `item` with `values`, the
    /// rest of them with `fill`; entries are never created. Returns how
    /// many of `values` were written (the table may hold fewer).
    pub fn nv_write_table(
        &mut self,
        item: u16,
        values: &[Vec<u8>],
        fill: &[u8],
        max: u16,
    ) -> Result<usize, HostError> {
        let mut written = 0;
        for sub in 0..max {
            let v = values.get(usize::from(sub)).map_or(fill, Vec::as_slice);
            if !self.nv_write(item, sub, v, false)? {
                break;
            }
            if usize::from(sub) < values.len() {
                written += 1;
            }
        }
        Ok(written)
    }
}

fn unexpected(req: &Request, got: &Response) -> HostError {
    let (subsystem, id) = req.ids();
    HostError::Unexpected {
        subsystem,
        id,
        got: format!("{got:?}"),
    }
}
