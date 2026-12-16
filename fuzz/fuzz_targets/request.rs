//! Any bytes, read as a JSON request, posted on a small company with history: the engine
//! must answer with a document or a rejection, never panic; an accepted document must
//! balance and keep the audit green.
#![no_main]

use ledger_kernel::sim::{random_request, Rng};
use ledger_kernel::{check, engine, sample, Kernel, Request};
use libfuzzer_sys::fuzz_target;
use std::sync::OnceLock;

fn company() -> &'static Kernel {
    static K: OnceLock<Kernel> = OnceLock::new();
    K.get_or_init(|| {
        let mut k = Kernel::new(sample::config());
        let mut rng = Rng::new(7);
        for _ in 0..200 {
            let r = random_request(&mut rng, &k.state);
            let _ = k.execute(&r);
        }
        k
    })
}

fuzz_target!(|data: &[u8]| {
    let Ok(req) = serde_json::from_slice::<Request>(data) else { return };
    let k = company();
    if let Ok(p) = engine::post(&k.config, &k.state, &req) {
        let mut st = k.state.clone();
        let d = p.document.clone();
        st.apply(p);
        if let Err(e) = check::document(&d).and_then(|_| check::audit(&k.config, &st)) {
            panic!("accepted input broke an invariant: {e}");
        }
    }
});
