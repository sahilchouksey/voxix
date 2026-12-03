// Vendored fork of ort-sys 2.0.0-rc.12 (pyke.io, MIT OR Apache-2.0).
//
// Purpose: pin `ORT_API_VERSION` at 23. Upstream derives it from additive
// `api-NN` feature flags and passes it to `OrtApiBase::GetApi`; `ort`
// 2.0.0-rc.12's default features include `api-24`, and since cargo features
// are additive across the graph, transcribe-rs + vad-rs dragged API 24 into
// every voxix build. The bundled ONNX Runtime builds are 1.23.2 (Linux,
// macOS x86_64, Windows x64), so `GetApi(24)` returned null and `ort::api()`
// panicked with "Failed to initialize ORT API" — killing the transcription
// coordinator on every release build (GH run 47179650044).
//
// Changes vs upstream:
// 1. `src/version.rs` — `V24` hardwired to 0, so the requested API version is
//    23 regardless of enabled features.
// 2. `src/lib.rs` — the 24 API-24-only `OrtApi` struct fields are deleted so
//    the struct matches the layout ONNX Runtime 1.23.x actually returns for
//    `GetApi(23)`.
// 3. `src/stub.rs` — the matching stub functions/variants removed.
// 4. `Cargo.toml` — `api-24` kept but inert (upstream `ort` hardcodes the
//    feature chain, and a `[patch]` cannot delete a feature).
//
// Upstream `ort` code never references any API-24-only entry point (verified
// against ort-2.0.0-rc.12: zero matches), so API 23 is fully sufficient.
// Remove this patch only when every bundled ORT wheel is >= 1.24 — including
// macOS x86_64, whose PyPI wheels stop at 1.23.2.

const V18: u32 = cfg!(feature = "api-18") as u32;
const V19: u32 = cfg!(feature = "api-19") as u32;
const V20: u32 = cfg!(feature = "api-20") as u32;
const V21: u32 = cfg!(feature = "api-21") as u32;
const V22: u32 = cfg!(feature = "api-22") as u32;
const V23: u32 = cfg!(feature = "api-23") as u32;
// [voxix vendored fork] `api-24` may still be *enabled* (upstream ort's
// hardcoded feature chain requires the flag to exist), but it must never
// raise the requested API version: see this file's module docs + Cargo.toml.
const V24: u32 = 0;

#[rustfmt::skip]
pub const ORT_API_VERSION: u32 = 17 // minimum version
	+ V18 + V19 + V20 + V21 + V22 + V23 + V24; // We can do this because each API also enables the one before it.
