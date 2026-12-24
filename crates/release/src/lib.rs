//! Releases: what is in one, who signed it, which is the newest, and how it gets here.
//!
//! Two small text files are signed, and nothing else. Whoever trusts `release.txt` can check every other file of
//! that release by its checksum. `index.txt` says which release to take. They are lines of words, so that the
//! installer, which is a shell script, reads the same files. See `spec12-release.md`.
mod fetch;
mod image;
mod text;
mod trust;

pub use fetch::{Folder, Seen, Store, Where};
pub use image::{Registry, check as check_proxy, fetch as fetch_proxy, from_mirror, proxy_file};
pub use text::{Entry, Index, Release, Version, Withdrawn};
pub use trust::{Role, Trust};

use kermanich_proto::Fault;
use sha2::{Digest, Sha256};

pub const RELEASE: &str = "release.txt";
pub const INDEX: &str = "index.txt";
/// What a signature is for, so that one is never taken for the other, or for a signed commit.
pub const FOR_RELEASE: &str = "release@kermanich";
pub const FOR_INDEX: &str = "index@kermanich";

fn fault(text: impl Into<String>) -> Fault {
    Fault::new("Release", text)
}
pub fn sum(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|b| format!("{b:02x}")).collect()
}
/// How files call the kind of machine that this program runs on: `linux-arm64`, `macos-amd64`.
pub fn here() -> String {
    platform(std::env::consts::OS, std::env::consts::ARCH)
}
pub fn platform(os: &str, cpu: &str) -> String {
    let cpu = match cpu {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        other => other,
    };
    format!("{os}-{cpu}")
}
/// All programs, for a server.
pub fn server_file(v: Version, platform: &str) -> String {
    format!("kermanich-{v}-{platform}.tar.gz")
}
/// Only the command line.
pub fn cli_file(v: Version, platform: &str) -> String {
    format!("kermanich-cli-{v}-{platform}.tar.gz")
}

#[cfg(test)]
mod image_tests;
#[cfg(test)]
mod tests;
