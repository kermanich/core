# kermanich/get

What `https://kermanich.github.io/get/` serves:

- `install.sh`, made by `core/release/installer.sh`
- `index.txt` and its signature: which releases there are, made by `core/release/index.sh`
- `apt/`: the lists of the Debian packages, signed. The packages lie at the releases on GitHub, and `site.sh` brings them here

Nothing here has to be trusted: whoever installs checks the signatures. How a release is made: `core/spec12-release.md`.

The lists hold for 120 days. The workflow `pages` looks every Monday and fails when fewer than 21 are left, so GitHub writes an e-mail. Then: `core/release/index.sh <this folder> <public key file>`, and `core/release/apt.sh --renew <this folder>/apt <key>`.
