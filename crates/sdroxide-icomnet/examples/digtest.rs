//! Probe: reproduce sdroxide's exact TX-time frame sequence and check
//! whether the data-mode engagement survives it. Pure control, no audio.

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
    while rx.try_recv().is_ok() {}

    let readback = |label: &str| {
        dev.send_civ(frame(civ, 0x26, &[0x00]));
        std::thread::sleep(Duration::from_millis(400));
        let mut last = String::new();
        while let Ok(f) = rx.try_recv() {
            if f.len() >= 7 && f[4] == 0x26 {
                last = hex(&f);
            }
        }
        println!("{label}: readback 26 = [{}]", if last.is_empty() { "no reply".into() } else { last });
    };

    // Baseline: plain USB data-off, settle.
    println!("step 0: baseline plain USB");
    dev.send_civ(frame(civ, 0x26, &[0x00, 0x01, 0x00, 0x01]));
    std::thread::sleep(Duration::from_secs(2));
    while rx.try_recv().is_ok() {}

    // Test 1: sdroxide's exact TX sequence — data-off then data-on 500us apart.
    println!("step 1: TX sequence — 26 00 01 00 01 then 26 00 01 01 01 back-to-back");
    dev.send_civ(frame(civ, 0x26, &[0x00, 0x01, 0x00, 0x01]));
    dev.send_civ(frame(civ, 0x26, &[0x00, 0x01, 0x01, 0x01]));
    std::thread::sleep(Duration::from_secs(2));
    readback("step1 (back-to-back)");

    // Cleanup to plain.
    dev.send_civ(frame(civ, 0x26, &[0x00, 0x01, 0x00, 0x01]));
    std::thread::sleep(Duration::from_secs(2));
    while rx.try_recv().is_ok() {}

    // Test 2: data-on alone, no preceding frame.
    println!("step 2: data-on alone — 26 00 01 01 01");
    dev.send_civ(frame(civ, 0x26, &[0x00, 0x01, 0x01, 0x01]));
    std::thread::sleep(Duration::from_secs(2));
    readback("step2 (alone)");

    // Test 3: data-off then 1s gap then data-on.
    dev.send_civ(frame(civ, 0x26, &[0x00, 0x01, 0x00, 0x01]));
    std::thread::sleep(Duration::from_secs(1));
    while rx.try_recv().is_ok() {}
    println!("step 3: data-off, 1s gap, data-on");
    dev.send_civ(frame(civ, 0x26, &[0x00, 0x01, 0x01, 0x01]));
    std::thread::sleep(Duration::from_secs(2));
    readback("step3 (1s gap)");

    // Restore plain USB.
    dev.send_civ(frame(civ, 0x26, &[0x00, 0x01, 0x00, 0x01]));
    std::thread::sleep(Duration::from_secs(1));
    println!("done — radio restored to plain USB");
}
