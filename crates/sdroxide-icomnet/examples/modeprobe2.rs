//! Matrix probe: data mode x modulation input -> what does the radio display.
//! Prints step labels with pauses; the operator reads the display at each step.

use sdroxide_icomnet::{IcomNetDevice, IcomNetOptions};
use std::time::Duration;

fn frame(radio: u8, cmd: u8, data: &[u8]) -> Vec<u8> {
    let mut f = vec![0xFE, 0xFE, radio, 0xE0, cmd];
    f.extend_from_slice(data);
    f.push(0xFD);
    f
}

fn menu_write(radio: u8, item: u16, value: u8) -> Vec<u8> {
    frame(radio, 0x1A, &[0x05, (item >> 8) as u8, item as u8, value])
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
    let dev = match IcomNetDevice::connect(opts) {
        Ok(d) => d,
        Err(e) => {
            println!("connect failed: {e}");
            return;
        }
    };
    println!("connected — watch the radio display at each numbered step\n");

    let pause = |secs: u64| std::thread::sleep(Duration::from_secs(secs));

    // read current mod input values first
    dev.send_civ(frame(civ, 0x1A, &[0x05, 0x00, 0x66]));
    dev.send_civ(frame(civ, 0x1A, &[0x05, 0x00, 0x67]));

    println!("STEP 1: plain USB, data off — baseline");
    dev.send_civ(frame(civ, 0x26, &[0x00, 0x01, 0x00, 0x01]));
    pause(5);

    println!("STEP 2: USB + data ON, mod input untouched");
    dev.send_civ(frame(civ, 0x26, &[0x00, 0x01, 0x01, 0x01]));
    pause(5);

    println!("STEP 3: same, now mod input -> LAN (menu 0066/0067 = 03)");
    dev.send_civ(menu_write(civ, 0x0066, 0x03));
    dev.send_civ(menu_write(civ, 0x0067, 0x03));
    pause(5);

    println!("STEP 4: same, now mod input -> USB (menu 0066/0067 = 01)");
    dev.send_civ(menu_write(civ, 0x0066, 0x01));
    dev.send_civ(menu_write(civ, 0x0067, 0x01));
    pause(5);

    println!("STEP 5: same, now mod input -> MIC (menu 0066/0067 = 00)");
    dev.send_civ(menu_write(civ, 0x0066, 0x00));
    dev.send_civ(menu_write(civ, 0x0067, 0x00));
    pause(5);

    println!("STEP 6: data OFF again, mod left at MIC");
    dev.send_civ(frame(civ, 0x26, &[0x00, 0x01, 0x00, 0x01]));
    pause(3);

    // restore: data off, mod input to mic (safe standalone default)
    println!("\ndone — radio left in plain USB, mod input MIC");
    dev.shutdown();
}
