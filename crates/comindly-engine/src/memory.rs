//! This process's resident memory, for reporting what each stage of a job takes.

use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Resident memory in bytes, where the platform tells.
#[cfg(target_os = "linux")]
pub fn resident() -> Option<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    // SAFETY: sysconf only reads a system constant.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    Some(pages * u64::try_from(page).ok()?)
}

/// Resident memory in bytes, where the platform tells.
#[cfg(target_os = "macos")]
pub fn resident() -> Option<u64> {
    let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
    // SAFETY: `info` is a valid buffer of `size` bytes for PROC_PIDTASKINFO.
    let n = unsafe {
        libc::proc_pidinfo(
            std::process::id() as libc::c_int,
            libc::PROC_PIDTASKINFO,
            0,
            (&mut info as *mut libc::proc_taskinfo).cast(),
            size,
        )
    };
    (n == size).then_some(info.pti_resident_size)
}

/// Resident memory in bytes, where the platform tells.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn resident() -> Option<u64> {
    None
}

/// `bytes` for people: "812 MB", "3.4 GB".
pub fn human(bytes: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let gb = bytes as f64 / GB;
    if gb >= 1.0 {
        format!("{gb:.1} GB")
    } else {
        format!("{} MB", bytes / (1024 * 1024))
    }
}

/// The highest resident memory seen since the last `take`, sampled in the background.
#[derive(Clone, Default)]
pub struct Peak(Arc<Mutex<u64>>);

impl Peak {
    /// Sample every `every` for as long as the process runs; `None` where memory cannot be read.
    pub fn sample(every: Duration) -> Option<Peak> {
        resident()?;
        let peak = Peak::default();
        let p = peak.clone();
        std::thread::Builder::new()
            .name("memory".into())
            .spawn(move || loop {
                p.see(resident().unwrap_or(0));
                std::thread::sleep(every);
            })
            .ok()?;
        Some(peak)
    }

    fn see(&self, bytes: u64) {
        if let Ok(mut m) = self.0.lock() {
            *m = (*m).max(bytes);
        }
    }

    /// The peak since the last call, counting now, and start again from now.
    pub fn take(&self) -> u64 {
        let now = resident().unwrap_or(0);
        let Ok(mut m) = self.0.lock() else {
            return now;
        };
        let peak = (*m).max(now);
        *m = now;
        peak
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_formats() {
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            assert!(resident().unwrap() > 1024 * 1024);
        }
        assert_eq!(human(812 * 1024 * 1024), "812 MB");
        assert_eq!(human(3 * 1024 * 1024 * 1024 + 400 * 1024 * 1024), "3.4 GB");
    }

    #[test]
    fn peak_restarts_after_take() {
        let p = Peak::default();
        p.see(u64::MAX - 1);
        assert_eq!(p.take(), u64::MAX - 1);
        assert!(p.take() < u64::MAX - 1);
    }
}
