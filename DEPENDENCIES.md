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
| getrandom | MIT or Apache-2.0 | names of runs and new keys |
