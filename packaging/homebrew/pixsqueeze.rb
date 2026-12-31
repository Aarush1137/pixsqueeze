class Pixsqueeze < Formula
  desc "Batch-compress images fast — never overwrites originals"
  homepage "https://github.com/Aarush1137/pixsqueeze"
  url "https://github.com/Aarush1137/pixsqueeze/archive/refs/tags/v0.2.0.tar.gz"
  license "MIT"
  depends_on "rust" => :build
  def install
    system "cargo", "install", *std_cargo_args
  end
  test do
    assert_match version.to_s, shell_output("#{bin}/pixsqueeze --version")
  end
end
