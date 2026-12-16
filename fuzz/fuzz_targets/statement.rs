//! Any bytes, read as a JSON bank statement, interpreted and posted: no panic.
#![no_main]

use ledger_kernel::bank::{interpret, Statement};
use ledger_kernel::{sample, Kernel};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(s) = serde_json::from_slice::<Statement>(data) else { return };
    let mut k = Kernel::new(sample::config());
    if let Ok(out) = interpret(&k.config, &k.state, &s, None) {
        for x in out {
            let _ = k.execute(&x.bank_posting);
            if let Some(c) = &x.clearing {
                let _ = k.execute(c);
            }
        }
    }
});
