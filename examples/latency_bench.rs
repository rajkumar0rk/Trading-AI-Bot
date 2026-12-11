//! Local synthetic microbenchmark, not exchange latency.
use std::{hint::black_box, time::Instant};
use trading_ai_bot::delta_demo::sign;
fn main() {
    let count = 10_000;
    let mut samples = Vec::with_capacity(count);
    for i in 0..count {
        let stamp = i.to_string();
        let start = Instant::now();
        black_box(sign(
            black_box("synthetic-test-key"),
            "POST",
            &stamp,
            "/v2/orders",
            "",
            black_box(r#"{"product_id":12,"size":1,"side":"buy"}"#),
        ));
        samples.push(start.elapsed().as_nanos());
    }
    samples.sort_unstable();
    println!(
        "{}",
        serde_json::json!({"scope":"synthetic_local_hmac_and_hex_only","samples":count,"p50_ns":samples[count/2],"p95_ns":samples[count*95/100],"p99_ns":samples[count*99/100],"exchange_latency_measured":false})
    );
}
