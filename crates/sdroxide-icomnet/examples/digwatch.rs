//! Watch: log every CI-V byte the radio sends for 3 minutes while the
//! operator cycles the panel DIG ON/OFF button. No frames sent at all —
//! pure listen — so nothing here can influence what the button does.

use sdroxide_icomnet::{IcomNetDevice, IcomNetOptions};
use std::time::{Duration, Instant};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")
}

fn main() {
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
    println!("connected — listening 180s, cycle DIG now");
    let rx = dev.civ_frames().clone();
    while rx.try_recv().is_ok() {}
    let end = Instant::now() + Duration::from_secs(180);
    let start = Instant::now();
    while Instant::now() < end {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(f) => {
                println!("{:5.1}s  {}", start.elapsed().as_secs_f32(), hex(&f));
            }
            Err(_) => {}
        }
    }
    println!("done");
}
