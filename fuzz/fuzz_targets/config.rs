//! Any bytes, read as a JSON configuration, then a day of random requests: no panic.
#![no_main]

use ledger_kernel::sim::{random_request, Rng};
use ledger_kernel::{Config, Kernel};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(cfg) = serde_json::from_slice::<Config>(data) else { return };
    let mut k = Kernel::new(cfg);
    let mut rng = Rng::new(u64::from(data.len() as u32));
    for _ in 0..50 {
        let r = random_request(&mut rng, &k.state);
        let _ = k.execute(&r);
    }
});
