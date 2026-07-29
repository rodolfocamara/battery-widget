//! HID++ transport on Windows: enumerates the vendor collections of Logitech
//! receivers through CfgMgr and exchanges reports with overlapped I/O.
//!
//! The protocol itself lives in `crate::hidpp` — only the Win32-dependent
//! part is here. The platform quirk: data replies arrive on the long
//! collection (report 0x11), but receiver errors (sleeping device, empty
//! index) arrive as a short 0x10 report ON THE OTHER collection — without
//! reading both, every error looks like a timeout.

use windows::core::PCWSTR;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Device_Interface_ListW, CM_Get_Device_Interface_List_SizeW,
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CR_SUCCESS,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetHidGuid, HidD_GetPreparsedData,
    HidP_GetCaps, HIDD_ATTRIBUTES, HIDP_CAPS, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_IO_PENDING, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForMultipleObjects, WaitForSingleObject};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

use crate::config::DeviceSlot;
use crate::hidpp::{
    Endpoint, Transport, LONG_LEN, READ_TIMEOUT_MS, VID_LOGITECH,
};

/// Polls every Logitech receiver present. Returns readings per config slot
/// (peripheral kinds only), matched by the device type HID++ reports.
pub fn poll(slots: &[DeviceSlot]) -> Vec<Option<(i8, bool)>> {
    crate::hidpp::poll_endpoints(slots, open_endpoints())
}

struct IfaceInfo {
    path: Vec<u16>,
    group_key: String,
    is_receiver: bool,
    in_len: usize,
    out_len: usize,
}

/// Enumerates the receivers' vendor collections and returns one Endpoint per
/// dongle, with the (long, short) pair open.
fn open_endpoints() -> Vec<Endpoint<WinTransport>> {
    let mut ifaces: Vec<IfaceInfo> = Vec::new();
    unsafe {
        for path in hid_interface_paths() {
            let Ok(handle) = CreateFileW(
                PCWSTR(path.as_ptr()),
                FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                None,
            ) else {
                continue;
            };
            let mut attrs = HIDD_ATTRIBUTES {
                Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32,
                ..Default::default()
            };
            if HidD_GetAttributes(handle, &mut attrs).as_bool() && attrs.VendorID == VID_LOGITECH {
                let mut preparsed = PHIDP_PREPARSED_DATA::default();
                if HidD_GetPreparsedData(handle, &mut preparsed).as_bool() {
                    let mut caps = HIDP_CAPS::default();
                    if HidP_GetCaps(preparsed, &mut caps).is_ok()
                        && (caps.UsagePage == 0xFF00 || caps.UsagePage == 0xFF43)
                    {
                        let path_str =
                            String::from_utf16_lossy(&path[..path.len().saturating_sub(1)])
                                .to_lowercase();
                        // Collections of the same dongle share the path up to
                        // the collection suffix ("&colXX").
                        let group_key = path_str
                            .split_once("&col")
                            .map(|(a, _)| a.to_string())
                            .unwrap_or(path_str);
                        crate::log::write(&format!(
                            "hidpp: receiver iface pid={:04X} page={:04X} usage={:04X} in={} out={}",
                            attrs.ProductID, caps.UsagePage, caps.Usage,
                            caps.InputReportByteLength, caps.OutputReportByteLength
                        ));
                        ifaces.push(IfaceInfo {
                            path: path.clone(),
                            group_key,
                            is_receiver: (attrs.ProductID & 0xFF00) == 0xC500,
                            in_len: caps.InputReportByteLength as usize,
                            out_len: caps.OutputReportByteLength as usize,
                        });
                    }
                    let _ = HidD_FreePreparsedData(preparsed);
                }
            }
            let _ = CloseHandle(handle);
        }
    }

    let mut groups: Vec<String> = ifaces.iter().map(|i| i.group_key.clone()).collect();
    groups.sort();
    groups.dedup();
    groups
        .into_iter()
        .filter_map(|g| {
            let long = ifaces
                .iter()
                .find(|i| i.group_key == g && i.out_len >= LONG_LEN && i.in_len >= LONG_LEN)?;
            let short = ifaces
                .iter()
                .find(|i| i.group_key == g && i.out_len < LONG_LEN && i.in_len >= 7);
            let transport = WinTransport::open(
                &long.path,
                long.in_len,
                short.map(|s| (&s.path, s.in_len)),
            )?;
            Some(Endpoint::new(transport, !long.is_receiver))
        })
        .collect()
}

/// Enumerates present HID device interfaces through CfgMgr (simpler than the
/// SetupDiGetDeviceInterfaceDetail dance).
fn hid_interface_paths() -> Vec<Vec<u16>> {
    unsafe {
        let guid = HidD_GetHidGuid();
        let mut len = 0u32;
        if CM_Get_Device_Interface_List_SizeW(
            &mut len,
            &guid,
            PCWSTR::null(),
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        ) != CR_SUCCESS
            || len < 2
        {
            return Vec::new();
        }
        let mut buf = vec![0u16; len as usize];
        if CM_Get_Device_Interface_ListW(
            &guid,
            PCWSTR::null(),
            &mut buf,
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        ) != CR_SUCCESS
        {
            return Vec::new();
        }
        // Lista MULTI_SZ: strings null-terminadas, terminador duplo no fim.
        buf.split(|&c| c == 0)
            .filter(|s| !s.is_empty())
            .map(|s| {
                let mut v = s.to_vec();
                v.push(0);
                v
            })
            .collect()
    }
}

pub struct WinTransport {
    long: HANDLE,
    long_in_len: usize,
    short: Option<(HANDLE, usize)>,
}

impl Drop for WinTransport {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.long);
            if let Some((h, _)) = self.short {
                let _ = CloseHandle(h);
            }
        }
    }
}

impl WinTransport {
    fn open(
        long_path: &[u16],
        long_in_len: usize,
        short: Option<(&Vec<u16>, usize)>,
    ) -> Option<Self> {
        let long = open_iface(long_path)?;
        let short = short.and_then(|(p, len)| open_iface(p).map(|h| (h, len)));
        Some(Self { long, long_in_len, short })
    }
}

fn open_iface(path: &[u16]) -> Option<HANDLE> {
    unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            None,
        )
        .ok()
    }
}

impl Transport for WinTransport {
    fn write_report(&self, report: &[u8; LONG_LEN]) -> Option<()> {
        unsafe {
            let event = CreateEventW(None, true, false, None).ok()?;
            let mut ov = OVERLAPPED::default();
            ov.hEvent = event;
            let res = WriteFile(self.long, Some(report), None, Some(&mut ov));
            let ok = match res {
                Ok(()) => true,
                Err(_) if GetLastError() == ERROR_IO_PENDING => {
                    let mut written = 0u32;
                    if WaitForSingleObject(event, READ_TIMEOUT_MS) == WAIT_OBJECT_0 {
                        GetOverlappedResult(self.long, &ov, &mut written, false).is_ok()
                    } else {
                        let _ = CancelIoEx(self.long, Some(&ov));
                        false
                    }
                }
                Err(_) => false,
            };
            let _ = CloseHandle(event);
            if ok { Some(()) } else { None }
        }
    }

    /// Reads the next report from the receiver, from BOTH collections (long
    /// and short) — data arrives on the long one, receiver errors on the short.
    fn read_report(&self, timeout_ms: u32) -> Option<Vec<u8>> {
        unsafe {
            struct Pending {
                handle: HANDLE,
                event: HANDLE,
                ov: OVERLAPPED,
                buf: Vec<u8>,
                done: bool,
            }
            let mut pendings: Vec<Pending> = Vec::new();
            let mut chans: Vec<(HANDLE, usize)> = vec![(self.long, self.long_in_len)];
            if let Some((h, len)) = self.short {
                chans.push((h, len));
            }
            for (handle, len) in chans {
                let Ok(event) = CreateEventW(None, true, false, None) else { continue };
                let mut p = Pending {
                    handle,
                    event,
                    ov: OVERLAPPED::default(),
                    buf: vec![0u8; len],
                    done: false,
                };
                p.ov.hEvent = event;
                pendings.push(p);
            }
            // ReadFile only after the Pendings are at their final place in the
            // vector — the OVERLAPPED must not move while the IO is in flight.
            for p in pendings.iter_mut() {
                match ReadFile(p.handle, Some(&mut p.buf), None, Some(&mut p.ov)) {
                    Ok(()) => p.done = true,
                    Err(_) if GetLastError() == ERROR_IO_PENDING => {}
                    Err(_) => {
                        let _ = CloseHandle(p.event);
                        p.event = HANDLE::default();
                    }
                }
            }

            let mut result: Option<Vec<u8>> = None;
            // An immediate synchronous result?
            if let Some(p) = pendings.iter().find(|p| p.done) {
                result = Some(p.buf.clone());
            } else {
                let events: Vec<HANDLE> =
                    pendings.iter().filter(|p| !p.event.is_invalid()).map(|p| p.event).collect();
                if !events.is_empty() {
                    let w = WaitForMultipleObjects(&events, false, timeout_ms);
                    let idx = (w.0.wrapping_sub(WAIT_OBJECT_0.0)) as usize;
                    if idx < events.len() {
                        let ev = events[idx];
                        if let Some(p) = pendings.iter_mut().find(|p| p.event == ev) {
                            let mut read = 0u32;
                            if GetOverlappedResult(p.handle, &p.ov, &mut read, false).is_ok() {
                                result = Some(p.buf.clone());
                                p.done = true;
                            }
                        }
                    }
                }
            }

            for p in pendings.iter_mut() {
                if !p.done && !p.event.is_invalid() {
                    let _ = CancelIoEx(p.handle, Some(&p.ov));
                    // Espera o cancel completar antes de liberar o OVERLAPPED.
                    let mut n = 0u32;
                    let _ = GetOverlappedResult(p.handle, &p.ov, &mut n, true);
                }
                if !p.event.is_invalid() {
                    let _ = CloseHandle(p.event);
                }
            }
            result
        }
    }
}
