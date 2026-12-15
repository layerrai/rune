// Written by `cargo run -p rune --example regen_dxbc` on Windows, the one way to regenerate the uber bytecode:
// it also writes the pinned fragments and their hashes (dxbc_pinned_hash.rs), which nothing else updates.
pub(super) const UBER_DXBC_WGSL_BLAKE3: &str = "0d4c4e14ae9ef7931f520d26c2e2860e53194fc54ae69f1bc64d86c87999693c";
pub(super) const UBER_DXBC_ABI_FNV64: u64 = 0x6b9932e7795ec011;
#[cfg(test)]
pub(super) const UBER_DXBC_HLSL_BLAKE3: &str = "d785c65645bd2dc15098adba806de0e1979e0914193139f4088a34dba7dab191";
#[cfg(test)]
pub(super) const UBER_DXBC_DUAL_HLSL_BLAKE3: &str = "55628871e64f7e7370d722c01ca6a37173d1ff629e5a1ae286f265fcff8786b1";
