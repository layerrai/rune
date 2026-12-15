// Written by `cargo run -p rune --example regen_dxbc` on Windows, the one way to regenerate the uber bytecode:
// it also writes the pinned fragments and their hashes (dxbc_pinned_hash.rs), which nothing else updates.
pub(super) const UBER_DXBC_WGSL_BLAKE3: &str = "ae88a91d665ad41db2262c78c0bfbbaee0879375c92600677c6b485c5b87f593";
pub(super) const UBER_DXBC_ABI_FNV64: u64 = 0x6b9932e7795ec011;
#[cfg(test)]
pub(super) const UBER_DXBC_HLSL_BLAKE3: &str = "75f9b8dddf617dcf461f3c73bd7607d22095530375b82112c01360abba0c41a0";
#[cfg(test)]
pub(super) const UBER_DXBC_DUAL_HLSL_BLAKE3: &str = "8f45d45338dd4b9d5def7bf979d189bc242f6125a77b4ab0955779abb81fc0f0";
