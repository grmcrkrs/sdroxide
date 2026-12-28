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
