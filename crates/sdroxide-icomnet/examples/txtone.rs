//! Probe: the definitive network-TX test. Engages the network data mode,
//! keys PTT over the network, and streams a 1 kHz tone over the network
//! audio path for 5 seconds. If the power meter moves, the network TX
//! path is fully functional on this radio.

use sdroxide_icomnet::{IcomNetDevice, IcomNetOptions};
use std::time::Duration;

fn frame(radio: u8, cmd: u8, data: &[u8]) -> Vec<u8> {
    let mut f = vec![0xFE, 0xFE, radio, 0xE0, cmd];
    f.extend_from_slice(data);
    f.push(0xFD);
    f
}

fn main() {
    let civ: u8 = 0xA0;
    let opts = IcomNetOptions {
        address: "192.168.1.199".into(),
        control_port: 50001,
        username: "G7250".into(),
        password: std::env::var("RADIO_PASS").unwrap_or_default(),
        client_name: "probe".into(),
        ..Default::default()
    };
    println!("connecting...");
    let dev = match IcomNetDevice::connect_traced(opts, sdroxide_icomnet::Trace::new()) {
        Ok(d) => d,
        Err(e) => {
            println!("connect failed: {e}");
            return;
        }
    };
    let mut tx = match dev.take_audio_tx() {
        Some(t) => t,
        None => {
            println!("no tx stream — radio refused audio");
            return;
        }
    };

    // modulation input menu 0066/0067 to LAN (3) — the radio only listens
    // to network audio when these say LAN
    println!("step 0: mod input menus 0066/0067 -> LAN (3)");
    dev.send_civ(frame(civ, 0x1A, &[0x05, 0x00, 0x66, 0x03]));
    std::thread::sleep(Duration::from_millis(300));
    dev.send_civ(frame(civ, 0x1A, &[0x05, 0x00, 0x67, 0x03]));
    std::thread::sleep(Duration::from_millis(300));

    // baseline: plain USB, settle
    dev.send_civ(frame(civ, 0x26, &[0x00, 0x01, 0x00, 0x01]));
    std::thread::sleep(Duration::from_secs(2));

    println!("step 1: engaging network data mode (DV)...");
    dev.send_civ(frame(civ, 0x26, &[0x00, 0x01, 0x01, 0x01]));
    std::thread::sleep(Duration::from_millis(600));

    println!("step 2: PTT ON — radio should key");
    dev.send_civ(frame(civ, 0x1c, &[0x00, 0x01]));
    std::thread::sleep(Duration::from_millis(400));

    println!("step 3: streaming 1 kHz tone for 5 seconds — WATCH THE POWER METER");
    let rate = 48_000usize;
    let secs = 5;
    let total = rate * secs;
    let mut phase = 0f32;
    let step = 2.0 * std::f32::consts::PI * 1000.0 / rate as f32;
    let mut sent = 0usize;
    while sent < total {
        let v = (phase.sin() * 0.5).clamp(-1.0, 1.0);
        phase += step;
        match tx.push(v) {
            Ok(()) => sent += 1,
            Err(rtrb::PushError::Full(x)) => {
                // ring full — the radio drains at 48 kHz; wait a touch and retry
                let _ = x;
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
    println!("step 4: tone done — waiting for the ring to drain");
    std::thread::sleep(Duration::from_secs(1));

    println!("step 5: PTT OFF, data mode off");
    dev.send_civ(frame(civ, 0x1c, &[0x00, 0x00]));
    std::thread::sleep(Duration::from_millis(300));
    dev.send_civ(frame(civ, 0x26, &[0x00, 0x01, 0x00, 0x01]));
    std::thread::sleep(Duration::from_millis(500));
    println!("done — did the power meter move during the tone?");
}
