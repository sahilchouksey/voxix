//! Release-profile proof that the vendored ort-sys patch initializes ORT
//! against a real shared library. Run with:
//!   cargo run --release --example ort_init_check
//! Against a 1.23.2 runtime this must NOT panic ("Failed to initialize ORT
//! API"); it prints a session-load confirmation instead. The binary inherits
//! the core's Linux RUNPATH ($ORIGIN/../lib/voxix), so staging the bundled
//! `libonnxruntime.so.1` at `target/lib/voxix/` (or setting
//! `LD_LIBRARY_PATH`) exercises the exact library the packaged app ships —
//! with the upstream (unpatched) ort-sys this exact run panics with
//! "The requested API version [24] is not available" (GH run 47179650044).

fn main() {
    // vad-rs is in the graph and its `Vad::new` drives `Session::builder()`,
    // which forces the `ort::api()` init path: OrtGetApiBase() +
    // GetApi(ORT_API_VERSION). Panics there = the release .deb bug.
    let model = std::env::var("VOXIX_VAD_MODEL")
        .unwrap_or_else(|_| "resources/models/silero_vad_v4.onnx".to_string());
    match vad_rs::Vad::new(&model, 16000) {
        Ok(_) => println!("ORT init + silero VAD session load OK from {model}"),
        Err(e) => {
            eprintln!("ORT init / VAD session load FAILED: {e}");
            std::process::exit(2);
        }
    }
}
