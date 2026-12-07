# Template for the Homebrew tap: scripts/fill-homebrew-formulae.sh fills the
# @...@ fields from a release's assets.
class SbeInspect < Formula
  desc "Decode SBE messages at run time, as a pipe filter"
  homepage "https://github.com/mimran1980/ergon"
  version "@VERSION@"
  license "Apache-2.0"

  on_macos do
    depends_on arch: :arm64
    on_arm do
      url "https://github.com/mimran1980/ergon/releases/download/v@VERSION@/sbe-inspect-aarch64-apple-darwin.tar.gz"
      sha256 "@SHA256_aarch64-apple-darwin@"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/mimran1980/ergon/releases/download/v@VERSION@/sbe-inspect-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "@SHA256_aarch64-unknown-linux-gnu@"
    end
    on_intel do
      url "https://github.com/mimran1980/ergon/releases/download/v@VERSION@/sbe-inspect-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "@SHA256_x86_64-unknown-linux-gnu@"
    end
  end

  def install
    bin.install "sbe-inspect"
  end

  def caveats
    on_linux do
      "sbe-inspect needs OpenSSL 3 from your distribution."
    end
  end

  test do
    system bin/"sbe-inspect", "--help"
  end
end
