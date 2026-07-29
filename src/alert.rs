use std::sync::atomic::{AtomicI8, Ordering};

/// One "last level alerted" state per device slot in the config.
/// 101 = rearmed (never alerted, or the reading left the alert zone).
const MAX_SLOTS: usize = 8;
static LAST_ALERTED: [AtomicI8; MAX_SLOTS] = [const { AtomicI8::new(101) }; MAX_SLOTS];

/// Low battery alarm: the system warning sound, three times. The repetition
/// is what sets it apart from any other beep in the session — a single one
/// goes unnoticed.
pub fn play_low_battery() {
    std::thread::spawn(|| {
        for _ in 0..3 {
            crate::platform::sound::play_alert_once();
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    });
}

/// The alert decision as pure logic: takes the last level alerted, the
/// current reading and the slot threshold; returns (new last, should play).
/// It fires once on entering the zone and again on every further drop;
/// leaving the zone (or losing the reading) rearms it.
fn decide(last: i8, percent: i8, threshold: i8) -> (i8, bool) {
    if percent < 0 || percent > threshold {
        return (101, false);
    }
    if percent < last {
        (percent, true)
    } else {
        (last, false)
    }
}

pub fn maybe_alert(slot: usize, percent: i8, threshold: i8) {
    let Some(cell) = LAST_ALERTED.get(slot) else { return };
    let last = cell.load(Ordering::Relaxed);
    let (new_last, fire) = decide(last, percent, threshold);
    cell.store(new_last, Ordering::Relaxed);
    if fire {
        play_low_battery();
    }
}

/// Rearms one slot's alert (on a confirmed disconnect, say) so that
/// reconnecting with a still-low battery sounds again.
pub fn reset(slot: usize) {
    if let Some(cell) = LAST_ALERTED.get(slot) {
        cell.store(101, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_data_rearms() {
        assert_eq!(decide(20, -1, 30), (101, false));
    }

    #[test]
    fn above_threshold_rearms() {
        assert_eq!(decide(20, 31, 30), (101, false));
        assert_eq!(decide(101, 80, 30), (101, false));
    }

    #[test]
    fn entering_zone_fires_once() {
        let (last, fire) = decide(101, 28, 30);
        assert!(fire);
        assert_eq!(last, 28);
        // The same reading again: no repeat.
        assert_eq!(decide(last, 28, 30), (28, false));
    }

    #[test]
    fn further_drop_fires_again() {
        assert_eq!(decide(28, 25, 30), (25, true));
    }

    #[test]
    fn recovery_then_drop_fires_again() {
        // Sobe acima do limiar (carregou) → rearma → cai de novo → toca.
        let (last, _) = decide(25, 80, 30);
        assert_eq!(last, 101);
        assert!(decide(last, 29, 30).1);
    }

    #[test]
    fn peripheral_threshold_is_respected() {
        // 45% on a mouse with a threshold of 10 does not alert.
        assert_eq!(decide(101, 45, 10), (101, false));
        assert!(decide(101, 9, 10).1);
    }

    #[test]
    fn boundary_equal_to_threshold_alerts() {
        assert!(decide(101, 30, 30).1);
        assert!(decide(101, 10, 10).1);
    }

    #[test]
    fn out_of_range_slot_is_noop() {
        // Must not panic.
        maybe_alert(99, 5, 30);
        reset(99);
    }
}
