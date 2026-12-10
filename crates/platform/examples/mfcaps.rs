// Modified from upstream by Bluetwinklez (renamed for Lantern); see NOTICE.
//! Diagnostics: which decoder MFTs and DXVA profiles does this machine offer? `mfcaps`
#[cfg(target_os = "windows")]
fn main() {
    println!("{}", lantern_film_platform::media_foundation::capabilities());
}
#[cfg(not(target_os = "windows"))]
fn main() {}
