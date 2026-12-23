#!/bin/bash
# Usage: brew.sh <signed release> > Formula/kermanich.rb
# The formula for `brew install kermanich/tap/kermanich`. Homebrew checks the checksums, which come from release.txt.
set -euo pipefail
r=$(cd "$1" && pwd); [ -s "$r/release.txt.sig" ] || { echo "$r is not signed yet" >&2; exit 1; }
v=$(sed -n 's/^version //p' "$r/release.txt")
part() { # kind
    local n=kermanich-cli-$v-$1.tar.gz s; s=$(awk -v n="$n" '$1 == "file" && $4 == n { print $2 }' "$r/release.txt")
    [ -n "$s" ] || { echo "release.txt has no $n" >&2; exit 1; }
    printf '      url "https://github.com/kermanich/core/releases/download/v%s/%s"\n      sha256 "%s"\n' "$v" "$n" "$s"
}
arm=$(part macos-arm64) amd=$(part macos-amd64) larm=$(part linux-arm64) lamd=$(part linux-amd64)
cat <<EOF
# Made by core/release/brew.sh from the signed release.txt of $v. Do not change it by hand.
class Kermanich < Formula
  desc "Command-line for kermanich: describes what should run, and keeps it running"
  homepage "https://github.com/kermanich"
  version "$v"
  license "Apache-2.0"

  on_macos do
    on_arm do
$arm
    end
    on_intel do
$amd
    end
  end
  on_linux do
    on_arm do
$larm
    end
    on_intel do
$lamd
    end
  end

  def install
    bin.install "kermanich"
    doc.install "LICENCES.txt"
  end

  test do
    assert_equal "kermanich #{version}", shell_output("#{bin}/kermanich --version").strip
  end
end
EOF
