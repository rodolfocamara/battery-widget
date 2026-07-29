---
status: accepted
date: 2026-07-28
deciders: [rodolfo]
---

# Identify the Fast Pair advertiser by corroboration, not by name

## Context and Problem Statement

Per-earbud battery (L/R) only exists in the Google Fast Pair advertisement. On Windows, the WinRT watcher gives advertisements with a device the stack can name, so matching the configured headset by name works. Ported to Linux that way, the feature never fired once: 1.8 MB of log without a single Fast Pair line.

The reason is that the earbuds broadcast from a **random address, separate from the address they are paired with**. BlueZ creates a nameless `org.bluez.Device1` for that advertiser, while the paired device sits there with `ServiceData=None`. There is no name to match.

Pinning the address does not work either: it is a static random address, regenerated on every power cycle — which for earbuds means every trip to the case.

## Considered Options

- **Match the advertiser by name** (the Windows shape) — never matches on Linux
- **Pin the advertiser address in the config** — breaks on the next power cycle
- **Accept any Fast Pair advertisement** — the earlier bug: a stranger's earbuds fed the cell with "5% charging"
- **Corroborate** the advertisement against state we already trust

## Decision Outcome

Chosen: **corroboration**. An advertisement is accepted only when

1. a configured headset slot is **connected** — with no headset in use, nothing is accepted;
2. its values agree with the aggregate battery BlueZ already reports for that headset, within 20 percentage points;
3. and, among survivors, it has the strongest RSSI.

Measured on the reference hardware: an anonymous `C0:5C:72:…` carried L=83%, R=78%, case=100% while the aggregate said 80%. Closing the case dropped the advertisement in under 8 seconds and it did not return in 90 — which is what proved the advertiser was the right device.

### Consequences

* Good: the L/R cell works on Linux, and the protection the name filter was reaching for survives — the historical "5% charging" reading would be rejected today by rule 2.
* Good: LE discovery can follow rule 1, so the adapter only scans while a headset is connected.
* Bad: it is a heuristic. Two Fast Pair headsets in the room, one of them yours and connected, both reporting similar levels, and the strongest signal wins — which is usually but not necessarily yours.
* Bad: the 20-point tolerance is calibrated against an HFP aggregate with 10% granularity that can lag the advertisement. A device whose aggregate is wildly wrong would lock itself out.

## More Information

An advertiser that *does* identify itself by name still takes the direct path, so platforms that behave like Windows are unaffected.
