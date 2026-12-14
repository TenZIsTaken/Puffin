use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Graphics::Direct3D12::ID3D12Fence;
use windows::Win32::System::Threading::{INFINITE, WaitForSingleObject};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Off,
    Report,
    Watchdog,
}

pub(super) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("LARP_CARD_WAIT").as_deref().map(str::trim) {
            Ok("0" | "off") => Mode::Off,
            Ok("report") => Mode::Report,
            _ => Mode::Watchdog,
        },
    )
}

fn bound() -> Option<Duration> {
    static SECONDS: OnceLock<u64> = OnceLock::new();
    let seconds = *SECONDS.get_or_init(|| {
        std::env::var("LARP_CARD_WAIT_BOUND_S")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(30)
    });
    (seconds != 0).then(|| Duration::from_secs(seconds))
}

// D3DMetal watchdog adapted from mathiash98/vodka-macos f1fa732.
// Tie the waited value to the same fence and event used for registration.
pub(super) struct Target<'a> {
    pub(super) event: HANDLE,
    fence: &'a ID3D12Fence,
    value: u64,
}

fn mac_watchdog() -> bool {
    mode() == Mode::Watchdog && larp_core::host::on_macos()
}

pub(super) fn arm(fence: &ID3D12Fence, value: u64, event: HANDLE) -> windows::core::Result<Target<'_>> {
    // SAFETY: callers retain their auto-reset event and fence through wait.
    if let Err(error) = unsafe { fence.SetEventOnCompletion(value, event) } {
        // The list may already be in flight. Only the Mac watchdog can
        // recover without the event by directly checking its fence.
        if !mac_watchdog() {
            return Err(error);
        }
        tracing::warn!(%error, value, "GPU event registration failed, checking fence directly");
    }
    Ok(Target { event, fence, value })
}

#[derive(Debug, PartialEq)]
enum Progress {
    Pending,
    Ready,
    Removed,
}

fn progress(completed: u64, target: u64) -> Progress {
    match completed {
        u64::MAX => Progress::Removed,
        n if n >= target => Progress::Ready,
        _ => Progress::Pending,
    }
}

fn slice_ms(mode: Mode, mac: bool, elapsed: Duration) -> u32 {
    if mode != Mode::Watchdog {
        return INFINITE;
    }
    if !mac {
        return 1000;
    }
    // Recover a missed wake within a frame, then back off on busy queues.
    match elapsed.as_millis() {
        0..32 => 4,
        32..128 => 16,
        128..1000 => 64,
        _ => 250,
    }
}

fn wait_slice(event: HANDLE, ms: u32, mac: bool, probe: impl FnOnce() -> Progress) -> Result<Progress, u32> {
    // SAFETY: the caller owns this event for the duration of the wait.
    let result = unsafe { WaitForSingleObject(event, ms) };
    match result {
        WAIT_OBJECT_0 | WAIT_TIMEOUT if mac => Ok(probe()),
        WAIT_OBJECT_0 => Ok(Progress::Ready),
        WAIT_TIMEOUT => Ok(Progress::Pending),
        other => Err(other.0),
    }
}

/// A late event may belong to a previous submission. Keep the original
/// deadline until the current fence value is actually complete on Darwin.
pub(super) fn wait(target: Target<'_>, what: &str, on_slow: impl FnOnce()) {
    let mode = mode();
    let start = Instant::now();
    let bound = bound();
    let mut on_slow = Some(on_slow);
    let mac = mac_watchdog();
    let mut elapsed = Duration::ZERO;
    let mut next_check = Duration::from_secs(1);
    loop {
        let state = wait_slice(target.event, slice_ms(mode, mac, elapsed), mac, || {
            // SAFETY: the caller keeps this fence alive for the whole wait.
            progress(unsafe { target.fence.GetCompletedValue() }, target.value)
        });
        elapsed = start.elapsed();
        match state {
            Err(code) => super::fail(format_args!("card wait for {what} failed ({code:#x})")),
            Ok(Progress::Removed) => super::fail(format_args!("device removed while waiting for {what}")),
            Ok(Progress::Ready) => {
                if elapsed >= Duration::from_secs(1) {
                    tracing::warn!(what, ms = elapsed.as_millis() as u64, "card wait ended");
                }
                return;
            }
            Ok(Progress::Pending) => {}
        }
        if mac && elapsed < next_check && bound.is_none_or(|limit| elapsed < limit) {
            continue;
        }
        next_check = elapsed + Duration::from_secs(1);
        // SAFETY: a plain query on the live device.
        if let Some(host) = super::host()
            && unsafe { host.device.GetDeviceRemovedReason() }.is_err()
        {
            super::fail(format_args!(
                "host GPU device removed while waiting for {what}"
            ));
        }
        if bound.is_some_and(|bound| elapsed >= bound) {
            let context = format!(
                "card wait for {what} exceeded LARP_CARD_WAIT_BOUND_S after {} s, fence target {}, submissions started {}, finished {}",
                elapsed.as_secs(),
                target.value,
                super::started(),
                super::finished(),
            );
            crate::stall::say(&context);
            super::fail(format_args!("{context}"));
        }
        if elapsed >= Duration::from_secs(5)
            && let Some(on_slow) = on_slow.take()
        {
            on_slow();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_then_missed_event_uses_actual_fence_completion() {
        use windows::Win32::{Foundation::CloseHandle, System::Threading::CreateEventW};
        // SAFETY: private, initially signalled auto-reset event.
        unsafe {
            let event = CreateEventW(None, false, true, None).unwrap();
            let stale = wait_slice(event, 0, true, || progress(9, 10)).unwrap();
            let missed = wait_slice(event, 4, true, || progress(10, 10)).unwrap();
            let normal = wait_slice(event, 0, false, || panic!("unexpected probe")).unwrap();
            CloseHandle(event).unwrap();
            assert_eq!(stale, Progress::Pending);
            assert_eq!(missed, Progress::Ready);
            assert_eq!(normal, Progress::Pending);
        }
        assert_eq!(progress(11, 10), Progress::Ready);
        assert_eq!(progress(u64::MAX, 10), Progress::Removed);
    }

    #[test]
    fn only_mac_watchdog_uses_short_slices() {
        let slice = |ms| slice_ms(Mode::Watchdog, true, Duration::from_millis(ms));
        assert_eq!([slice(0), slice(32), slice(128), slice(1000)], [4, 16, 64, 250]);
        assert_eq!(slice_ms(Mode::Watchdog, false, Duration::ZERO), 1000);
        assert_eq!(slice_ms(Mode::Report, true, Duration::ZERO), INFINITE);
    }
}
