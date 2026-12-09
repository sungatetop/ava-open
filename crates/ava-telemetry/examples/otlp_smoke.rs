//! 最小 OTLP 导出冒烟：init → 发几个 span → shutdown（触发 flush）。
//!
//! 用法：`cargo run -p ava-telemetry --example otlp_smoke`
//! 环境变量：`AVA_OTLP_ENDPOINT`（必填，如 http://127.0.0.1:5081/api/default）

fn main() {
    let _guard = ava_telemetry::init(ava_telemetry::Config::from_env());

    for i in 0..5 {
        let span = tracing::info_span!("otlp_smoke", i);
        let _enter = span.enter();
        tracing::info!(message = "smoke span", i);
        drop(_enter);
        std::thread::sleep(std::time::Duration::from_millis(200));
    }

    // flush：guard drop 会 shutdown provider，把攒着的 span 推给 collector。
    println!("spans emitted; shutting down (flush)...");
}
