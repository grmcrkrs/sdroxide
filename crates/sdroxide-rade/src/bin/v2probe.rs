//! Minimal V2 smoke test: open the V2 modem, report its frame sizes, run one
//! rx cycle on silence. Exists to reproduce the RADEV2-mode crash outside the
//! full application.
use sdroxide_rade::Rade;
use num_complex::Complex32;

fn main() {
    eprintln!("probe: opening V2...");
    let mut r = match Rade::open_v2() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("probe: open_v2 failed: {e}");
            std::process::exit(2);
        }
    };
    eprintln!(
        "probe: opened. n_features={} n_tx_out={} n_tx_eoo_out={} nin_max={} n_eoo_bits={} nin={}",
        r.n_features(),
        r.n_tx_out(),
        r.n_tx_eoo_out(),
        r.nin_max(),
        r.n_eoo_bits(),
        r.nin()
    );
    let nin = r.nin();
    let mut features = Vec::new();
    let mut eoo = Vec::new();
    let input = vec![Complex32::new(0.0f32, 0.0); nin];
    eprintln!("probe: rx on silence ({nin} samples in)...");
    match r.rx(&input, &mut features, &mut eoo) {
        Ok(out) => eprintln!("probe: rx ok: n_features={} has_eoo={}", out.n_features, out.has_eoo),
        Err(e) => eprintln!("probe: rx error: {e}"),
    }
    eprintln!("probe: dropping...");
    drop(r);
    eprintln!("probe: clean exit");
}
