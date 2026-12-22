//! Times a React bundle in V8 with the runtime's own flags. See benches/js-engine/README.md.
use std::time::Instant;

fn run(scope: &mut v8::PinScope, source: &str) -> String {
    let code = v8::String::new(scope, source).expect("source fits in a V8 string");
    let script = v8::Script::compile(scope, code, None).expect("the bundle compiles");
    script.run(scope).expect("the bundle runs").to_rust_string_lossy(scope)
}

fn main() {
    let path = std::env::args().nth(1).expect("usage: js_bench <bundle.js>");
    let bundle = std::fs::read_to_string(&path).expect("read the bundle");
    glyx_runtime::init_v8();

    const MB: usize = 1024 * 1024;
    let mut isolate = v8::Isolate::new(v8::CreateParams::default().heap_limits(2 * MB, 128 * MB));
    let isolate = &mut isolate;
    {
        v8::scope!(let handles, isolate);
        let context = v8::Context::new(handles, Default::default());
        let scope = &mut v8::ContextScope::new(handles, context);
        let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;

        let t = Instant::now();
        run(scope, &bundle);
        println!("evaluate bundle     {:>7.2} ms", ms(t));
        let t = Instant::now();
        run(scope, "mount()");
        println!("mount 1,000 rows    {:>7.2} ms", ms(t));

        let times: Vec<f64> = (0..200).map(|_| { let t = Instant::now(); run(scope, "update()"); ms(t) }).collect();
        let median = |v: &[f64], q: f64| { let mut v = v.to_vec(); v.sort_by(f64::total_cmp); v[((v.len() - 1) as f64 * q) as usize] };
        println!("update, first 10    {:>7.2} ms median", median(&times[..10], 0.5));
        println!("update, warmed up   {:>7.2} ms median, {:.2} ms p95", median(&times[100..], 0.5), median(&times[100..], 0.95));
    }
    isolate.low_memory_notification();
    let heap = isolate.get_heap_statistics();
    println!("heap after GC       {:>7.2} MB used, {:.2} MB held", heap.used_heap_size() as f64 / MB as f64, heap.total_heap_size() as f64 / MB as f64);
}
