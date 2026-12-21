fn main() {
    println!("cargo:rerun-if-changed=ui");
    if let Ok(entries) = std::fs::read_dir("ui") {
        for entry in entries.flatten() {
            println!("cargo:rerun-if-changed={}", entry.path().display());
        }
    }
    println!("cargo:rerun-if-changed=assets/fonts/MacaronSansCJK.ttf");
    let emit_debug = std::env::var("PROFILE").as_deref() != Ok("release")
        || std::env::var("SLINT_EMIT_DEBUG_INFO").as_deref() == Ok("1");
    let config = slint_build::CompilerConfiguration::new().with_debug_info(emit_debug);
    slint_build::compile_with_config("ui/app.slint", config).expect("compile Slint UI");
}
