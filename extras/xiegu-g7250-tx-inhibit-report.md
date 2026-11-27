# Xiegu G7250 — Transmit Inhibit During HDSDR Streaming: Technical Report

## Summary

When the G7250 is in HDSDR mode and actively streaming I/Q data to a client, the radio's transmitter is fully inhibited — the radio accepts and acknowledges CI-V PTT commands (the TX state even shows on the display) but never actually keys the transmitter. This block persists for roughly **11–15 seconds after** the streaming session ends, even if the I/Q stream itself is stopped sooner.

This makes it impossible to use the HDSDR panadapter/I/Q output in combination with transmit — in particular for FT8 and other digital modes, which are one of the main use cases for a networked SDR receiver with CAT control.

## Environment

- Radio: Xiegu G7250, in HDSDR mode
- CAT: USB serial, 115200 baud, CI-V address 0x70
- Audio: USB Audio Device (TX/RX audio over USB)
- Network: wired LAN, HDSDR I/Q streaming (48 kSps complex, UDP, port 50002 discovery)

## What works

- CI-V frequency, mode, and PTT commands are all accepted while in HDSDR mode.
- With **no active streaming session**, CI-V PTT keys the radio correctly and tone modulated USB audio produces normal RF output (verified: measurable power out, correct operation).
- USB RX audio and USB TX audio both work correctly when the transmitter is not inhibited.

## The problem in detail

### 1. Transmit is inhibited while streaming

While a client is registered and the I/Q stream is flowing:

- CI-V PTT-on frames (`FE FE 70 E0 1C 00 01 FD`) are ACKed normally (`FB`), and the radio's PTT-status readback reports keyed — but the TX LED/relay never engages and no RF is produced, even with audio driving the USB input.
- The front-panel ATU also refuses to run while streaming — the radio just beeps. (The ATU generates its own carrier, so this confirms the inhibit is in the transmit chain itself, not the audio path.)
- Measured with a tone + power test: keyed with tone while streaming produces zero power; the same test with no stream produces full expected power.

### 2. The inhibit follows the control session, not the stream, and releases very slowly

We measured the timing precisely by keying in short bursts and reading the SWR meter over CI-V (register 0x15/0x12 — incidentally, the power meter register 0x15/0x11 always returns zero on this radio, even while transmitting with real power out — a separate minor issue):

| Event | Time |
|---|---|
| Heartbeats stop (stream left to time out naturally) | t = 0 |
| I/Q packets stop arriving | t ≈ +14.4 s |
| Transmitter becomes usable | t ≈ +15.4 s |
| — with a "stop" discovery packet (port=0) plus heartbeat stop | |
| I/Q packets stop | almost immediately (< 1 s) |
| Transmitter becomes usable | t ≈ +11.1 s |

Key observations:

- The inhibit is tied to the **control/heartbeat session state**, not the actual flow of I/Q packets: killing the stream does not release the transmitter while the session is alive.
- Even after ending everything, the lockout lasts ~11–15 seconds. There is no way for a client to shorten it.

### 3. Why this matters — FT8 and digital modes

FT8 is timing-critical: transmissions are 12.6 seconds long and must start within a fraction of a second of the 15-second slot boundary. An 11–15 second lockout means:

- Reactive PTT (operator presses transmit) is hopeless — the radio can't transmit until long after the moment has passed.
- Even predictive workarounds (ending the stream session ~13 s before a known transmit slot) destroy reception of the slot that carries the other station's reply, making normal QSOs impossible.

In practice, the HDSDR I/Q feature cannot be used at the same time as any transmit operation — yet the combination of a networked panadapter + digital-mode transmit is exactly what operators want from this radio.

## What we would ask Xiegu to consider

1. **Release the transmit inhibit as soon as the I/Q stream stops** (i.e. when I/Q packets cease), rather than tying it to the control-session timeout. Ideally the inhibit should only apply while the transmitter would actually conflict with streaming — or better:
2. **Allow transmit while streaming** — optionally pausing I/Q output during transmit (since the receiver is transmitting anyway, there is nothing useful to stream) and resuming it on unkey. The stream restart after re-registration is fast (measured ~0.25 s), so a pause/resume design would be nearly seamless.
3. If neither is possible, a documented fast way to end the streaming session (a "stop streaming" command) would at least let client software manage the tradeoff explicitly.
4. Minor: the CI-V power-output meter read (0x15/0x11) always returns zero on the G7250, even while transmitting with real power out. The SWR meter (0x15/0x12) does respond. Power readback would be valuable for remote operation.

## Test data available

All measurements above were made with scripted, repeatable tests (raw CI-V framing, controlled UDP discovery/heartbeat sequences, tone-modulated power tests verified against the radio's own power meter). We are happy to provide the test scripts or re-run measurements against any beta firmware.
