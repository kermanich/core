Only what build 2 added. The older crates of this repository are not listed yet.

| Crate | Licence | Why |
|---|---|---|
| ring | Apache-2.0 and ISC | signs the token of the GitHub App, checks webhooks. In the courier: keys for public certificates |
| rustls, tokio-rustls | MIT or Apache-2.0 (rustls also ISC) | HTTPS to GitHub and to authorities for certificates |
| rustls-native-certs | Apache-2.0, ISC or MIT | the list of trusted authorities of the system |
| rcgen | MIT or Apache-2.0 | the courier makes signing requests with it |
| pulldown-cmark | MIT | tests only: reads our Markdown as GitHub would |
| base64 | MIT or Apache-2.0 | signatures and approval content that a person pastes |
| ed25519-dalek | BSD-3-Clause | the key of an installation, signatures of commits and approvals |
| tar | MIT or Apache-2.0 | `kermanich dev`: reads an image from Docker or Podman, and programs of a release. Without its feature `xattr` |
| objc2-virtualization 0.3.2, exactly | Zlib, Apache-2.0 or MIT | macOS only: Apple's framework for the VM of `kermanich dev` |
| objc2, objc2-encode, objc2-foundation, block2 | MIT | macOS only: how Rust calls Apple's libraries. Needed by the one above |
| dispatch2 | Zlib, Apache-2.0 or MIT | macOS only: the queue on which that framework wants to be called |
| getrandom | MIT or Apache-2.0 | names of runs and new keys |
