//! Probe: snapshot every readable data-mode-related state, then wait for
//! the operator to press the panel DIG button, then snapshot again and
//! diff. Reveals whatever the button actually flips inside the radio.

use sdroxide_icomnet::{IcomNetDevice, IcomNetOptions};
use std::time::Duration;

fn frame(radio: u8, cmd: u8, data: &[u8]) -> Vec<u8> {
    let mut f = vec![0xFE, 0xFE, radio, 0xE0, cmd];
    f.extend_from_slice(data);
    f.push(0xFD);
    f
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")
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
    println!("connected");
    let rx = dev.civ_frames().clone();

    let snapshot = |label: &str| {
        while rx.try_recv().is_ok() {}
        // 26 read, 1A 06 read, menu 0066, menu 0067
        dev.send_civ(frame(civ, 0x26, &[0x00]));
        std::thread::sleep(Duration::from_millis(150));
        dev.send_civ(frame(civ, 0x1A, &[0x06]));
        std::thread::sleep(Duration::from_millis(150));
        dev.send_civ(frame(civ, 0x1A, &[0x05, 0x00, 0x66]));
        std::thread::sleep(Duration::from_millis(150));
        dev.send_civ(frame(civ, 0x1A, &[0x05, 0x00, 0x67]));
        std::thread::sleep(Duration::from_millis(400));
        println!("--- {label} ---");
        while let Ok(f) = rx.try_recv() {
            if f.len() >= 6 {
                println!("  {}", hex(&f));
            }
        }
    };

    // force a known starting point: plain USB, data off, then snapshot
    dev.send_civ(frame(civ, 0x26, &[0x00, 0x01, 0x00, 0x01]));
    std::thread::sleep(Duration::from_secs(1));
    snapshot("BEFORE (plain usb, dig off)");

    println!(">>> press DIG-ON on the radio once, then wait <<<");
    std::thread::sleep(Duration::from_secs(10));

    // also capture anything the radio pushed on its own during the press
    println!("--- frames pushed during the press window ---");
    let mut pushed = Vec::new();
    while let Ok(f) = rx.try_recv() {
        pushed.push(hex(&f));
    }
    for p in &pushed {
        println!("  {p}");
    }
    if pushed.is_empty() {
        println!("  (nothing)");
    }

    snapshot("AFTER dig-on pressed");
    println!("done");
}
