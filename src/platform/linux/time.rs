//! Hora local via localtime_r.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::platform::LocalTime;

pub fn local_time() -> LocalTime {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = since_epoch.as_secs() as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: secs and tm are valid for the duration of the call; localtime_r is the
    // variante reentrante, segura de chamar de qualquer thread.
    unsafe { libc::localtime_r(&secs, &mut tm) };
    LocalTime {
        year: (tm.tm_year + 1900) as u16,
        month: (tm.tm_mon + 1) as u8,
        day: tm.tm_mday as u8,
        hour: tm.tm_hour as u8,
        minute: tm.tm_min as u8,
        second: tm.tm_sec as u8,
        millis: since_epoch.subsec_millis() as u16,
    }
}
