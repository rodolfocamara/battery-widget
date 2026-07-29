---
status: accepted
date: 2026-07-22
deciders: [rodolfo]
---

# Never display a reading from a device that is not connected

## Context and Problem Statement

Both Bluetooth stacks cache the last known battery of paired devices. A headset in a drawer still reports a cheerful number through `DEVPKEY` on Windows and `org.bluez.Battery1` on Linux. The widget displayed it, and there was no way to tell a live reading from a fossil — the bug that started this rule showed 20% for a headset that had been off for days.

## Considered Options

- **Show the cached value**, possibly greyed
- **Show it with an age label** ("12m")
- **Remove the cell entirely** when the device is confirmed absent

## Decision Outcome

Chosen: **remove the cell**. A reading only reaches the UI if the source confirms the device is connected right now. When a source actively reports the device as paired-and-absent, the cell disappears and the stack shrinks.

The distinction matters enough to be modelled explicitly: `SlotPoll` carries `percent: Option<i8>` *and* `offline: bool`, because "no reading" and "confirmed absent" authorise different things. Only `offline` removes a cell.

### Consequences

* Good: everything on screen is true now. There is no state where the user has to remember which numbers to distrust.
* Bad: sources that cannot distinguish absence from silence must not claim `offline`. The Linux sysfs node simply vanishes when a device disconnects, so its absence proves nothing and never produces `offline`.
* Bad: a device that sleeps (a keyboard on a receiver that stops answering HID++) would be wrongly removed by a naive rule, so those cells age and expire on a timeout instead — sleeping is not disconnecting.

## More Information

The per-source rule is why `CellSource` exists: an offline signal only takes a cell down if that source fed the current reading. The BT-offline of a spare keyboard must not erase a keyboard being read through its receiver.
