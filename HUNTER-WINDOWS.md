# Hunter for Windows

Start in a new directory. Keep the working Windows installation and USB configuration intact.

```powershell
git clone --branch hunter-windows https://github.com/grmcrkrs/sdroxide.git sdroxide-hunter
cd sdroxide-hunter
git submodule update --init --recursive -- vendor/rade_c vendor/rtl_433 vendor/faad2 vendor/xng vendor/mercury vendor/data2g
```

The upstream tree has an unmapped codec2 gitlink, so use the listed paths. XNG is pinned to an available public revision. Follow the Windows toolchain steps in .github/workflows/release.yml or reuse your existing Windows build environment and USB feature flags. For a native desktop build without the embedded web client, try `cargo build --release --locked -p sdroxide`. Run `cargo test --locked -p sdroxide-digi --lib` before testing the UI in receive mode.

The branch includes Hunter spots, contact cards and signal reports, recent callers, worked styling, FT8 statistics, the TX offset scale and queue controls. Select a waiting callsign to prioritize it. Reply temporarily takes priority. Skip advances the queue. After an FT8 timeout or unfinished slot, verify RX at the radio before choosing Resume. Stop All TX explicitly cancels the queue.

Use local settings for lookups and uploads. No station profile, Mac automatic LoTW submission or TCI buffering changes are supplied. Back up local settings and logs before running a new build. Keep Windows system sounds routed to speakers separate from the radio USB input. Alerts are off by default. To enable them for a session, set `$env:SDROXIDE_HUNTER_ALERTS = "1"` in PowerShell before launching from that shell.

## Hunter 1.9.4

### FT8

- **+** waits for a fresh CQ. Hunter checks every queued station on each fresh decode batch and breaks ties in the order you added stations. Silent stations keep their place.
- **Reply** starts on the next eligible slot, after any burst already underway. A recent direct caller gets the appropriate report. Otherwise Hunter starts with the grid.
- Direct calls take priority over passive watches and unanswered queued grid calls. An exchange already in progress finishes first. Stop All TX disarms the queue.
- Type a frequency into the FT8 readout to retune. Normal FT8 uses the middle of the passband. Fox and Hound are separate modes.

### QRZ Logbook

Enter the Logbook API key under Settings → Uploads → QRZ. In FT8 Setup, enable automatic uploads and downloads independently. Downloads use the native app's network connection and require QRZ FETCH access. Use the same QRZ logbook on each machine. Keep API keys and local settings out of version control.

Hunter scans the log at startup and on Sync now. Five-minute checks use the next QRZ log ID in memory. A page advances only after a successful local merge. The import adds missing contacts and preserves local entries. It treats matching call, band and mode with start times under 120 seconds apart as duplicates. Imported contacts do not trigger outgoing uploads. The sync does not mirror edits, deletions or confirmations. Only new locally logged contacts go through automatic upload. Other loggers need their own QRZ integration.

### X6100

The desktop CAT strip uses the Hunter Xiegu profile at CI-V address 0x70. ALC and RF show relative radio meter levels. SWR uses the CI-V conversion curve. Verify readings against the physical radio. They cannot report amplifier output watts. The last TX sample stays visible on receive. Missing readings show --. Two seconds of continuous zero RF during FT8 TX trigger a visual warning only.

### Mac backport

The queue, alert sounds, native QRZ integration, desktop layout and CAT changes are separate commits on hunter-windows. Apply them in order to a compatible Hunter checkout. Configure local devices separately. The Windows alert preset migration is Windows-only. The new alert sounds are selectable on other desktop builds.
