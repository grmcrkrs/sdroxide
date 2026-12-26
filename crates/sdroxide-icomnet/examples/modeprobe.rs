//! Probe: try candidate mode-setting byte sequences against the radio and
//! read back what lands. One shot, no audio use.

use sdroxide_icomnet::{IcomNetDevice, IcomNetOptions};
use std::time::{Duration, Instant};

fn frame(radio: u8, cmd: u8, data: &[u8]) -> Vec<u8> {
    let mut f = vec![0xFE, 0xFE, radio, 0xE0, cmd];
    f.extend_from_slice(data);
    f.push(0xFD);
    f
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")
}

/// Decode any mode-ish frame into a human string.
fn describe(b: &[u8]) -> Option<String> {
    if b.len() < 6 || b[0] != 0xFE {
        return None;
    }
    let cmd = b[4];
    let payload = &b[5..b.len() - 1];
    match cmd {
        0x04 | 0x06 => Some(format!("cmd{:02x} payload={}", cmd, hex(payload))),
        0x26 => Some(format!("cmd26 payload={}", hex(payload))),
        0x1a => Some(format!("cmd1a payload={}", hex(payload))),
        _ => None,
    }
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
    let trace = sdroxide_icomnet::Trace::new();
    let t2 = trace.clone();
    let dev = match IcomNetDevice::connect_traced(opts, trace) {
        Ok(d) => d,
        Err(e) => {
            println!("connect failed: {e}");
            println!("--- trace ---");
            println!("{}", t2.dump());
            return;
        }
    };
    println!("connected");
    let rx = dev.civ_frames().clone();

    let drain = |rx: &crossbeam_channel::Receiver<Vec<u8>>| {
        while rx.try_recv().is_ok() {}
    };

    let listen = |rx: &crossbeam_channel::Receiver<Vec<u8>>, dur: Duration| {
        let end = Instant::now() + dur;
        let mut out = Vec::new();
        while Instant::now() < end {
            match rx.recv_timeout(Duration::from_millis(120)) {
                Ok(f) => {
                    if let Some(d) = describe(&f) {
                        out.push(d);
                    }
                }
                Err(_) => {}
            }
        }
        out
    };

    // candidates: (label, frames)
    let candidates: Vec<(&str, Vec<Vec<u8>>)> = vec![
        ("A x26 00 01 00 01 (usb data-off)", vec![frame(civ, 0x26, &[0x00, 0x01, 0x00, 0x01])]),
        ("B x26 00 01 01 01 (usb data-on, xiegu form)", vec![frame(civ, 0x26, &[0x00, 0x01, 0x01, 0x01])]),
        ("C x26 00 01 00 01 again (reset)", vec![frame(civ, 0x26, &[0x00, 0x01, 0x00, 0x01])]),
        ("D x06 01 01 + x1a 06 01 (icom pair)", vec![frame(civ, 0x06, &[0x01, 0x01]), frame(civ, 0x1a, &[0x06, 0x01])]),
        ("E reset usb", vec![frame(civ, 0x26, &[0x00, 0x01, 0x00, 0x01])]),
        ("F x06 01 01 + x1a 06 01 01 (pair with trailer)", vec![frame(civ, 0x06, &[0x01, 0x01]), frame(civ, 0x1a, &[0x06, 0x01, 0x01])]),
        ("G reset usb", vec![frame(civ, 0x26, &[0x00, 0x01, 0x00, 0x01])]),
        ("H x26 00 01 02 01 (data=2)", vec![frame(civ, 0x26, &[0x00, 0x01, 0x02, 0x01])]),
        ("I reset usb", vec![frame(civ, 0x26, &[0x00, 0x01, 0x00, 0x01])]),
        ("J x26 00 01 01 01 + x1a 06 01 (both)", vec![frame(civ, 0x26, &[0x00, 0x01, 0x01, 0x01]), frame(civ, 0x1a, &[0x06, 0x01])]),
    ];

    for (label, frames) in &candidates {
        drain(&rx);
        println!("\n=== {label}");
        for f in frames {
            println!("  tx: {}", hex(f));
            dev.send_civ(f.clone());
            std::thread::sleep(Duration::from_millis(150));
        }
        std::thread::sleep(Duration::from_millis(700));
        // ask for the mode back
        drain(&rx);
        dev.send_civ(frame(civ, 0x04, &[]));
        dev.send_civ(frame(civ, 0x1a, &[0x06]));
        let got = listen(&rx, Duration::from_millis(1200));
        for g in &got {
            println!("  rx: {g}");
        }
        if got.is_empty() {
            println!("  rx: (silence)");
        }
    }

    // leave the radio in plain USB
    dev.send_civ(frame(civ, 0x26, &[0x00, 0x01, 0x00, 0x01]));
    std::thread::sleep(Duration::from_millis(300));
    dev.shutdown();
    println!("\ndone");
}
