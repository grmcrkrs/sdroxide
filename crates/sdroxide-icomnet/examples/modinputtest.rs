//! Probe: does the modulation-input menu write land, and does its value
//! decide the USB-D vs DV display/routing? Writes 0067 (data-on mod input)
//! to each candidate value, reads it back, engages data mode, and pauses
//! so the operator can note the display.

use sdroxide_icomnet::{IcomNetDevice, IcomNetOptions};
use std::time::Duration;
use std::io::Write;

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

    let read_menu = |item: u16, label: &str| {
        dev.send_civ(frame(civ, 0x1A, &[0x05, (item >> 8) as u8, item as u8]));
        std::thread::sleep(Duration::from_millis(400));
        let mut last = String::new();
        while let Ok(f) = rx.try_recv() {
            if f.len() >= 8 && f[4] == 0x1a && f[5] == 0x05 {
                last = hex(&f);
            }
        }
        println!("  {label} readback: [{}]", if last.is_empty() { "no reply".into() } else { last });
    };

    let write_menu = |item: u16, val: u8| {
        dev.send_civ(frame(civ, 0x1A, &[0x05, (item >> 8) as u8, item as u8, val]));
    };

    // Start: read both items as they are right now.
    println!("initial state:");
    read_menu(0x0066, "0066 data-off input");
    read_menu(0x0067, "0067 data-on input ");

    for val in [1u8, 3, 0] {
        println!("setting 0066/0067 = {val} ...");
        write_menu(0x0066, val);
        write_menu(0x0067, val);
        std::thread::sleep(Duration::from_millis(500));
        while rx.try_recv().is_ok() {}
        read_menu(0x0067, "0067 after write   ");
        // engage data mode so the operator can see the display label
        dev.send_civ(frame(civ, 0x26, &[0x00, 0x01, 0x01, 0x01]));
        println!("  data mode engaged with input={val} — NOTE THE DISPLAY (5s)");
        std::io::stdout().flush().ok();
        std::thread::sleep(Duration::from_secs(5));
        // back to plain
        dev.send_civ(frame(civ, 0x26, &[0x00, 0x01, 0x00, 0x01]));
        std::thread::sleep(Duration::from_secs(1));
    }

    // leave inputs at USB (1) for hybrid use
    println!("restoring inputs to 1 (USB)");
    write_menu(0x0066, 1);
    write_menu(0x0067, 1);
    std::thread::sleep(Duration::from_millis(500));
    println!("done");
}
