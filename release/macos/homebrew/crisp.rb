cask "crisp" do
  arch arm: "arm64"

  version "0.1.0"
  sha256 "ac8b008a21781df4d5c94ade6b88f55f0d0d0eb5660e2782a84864f17df9dd9c"

  url "https://github.com/KiritoXDone/crisp/releases/download/v#{version}/Crisp-macos-#{arch}.dmg"
  name "Crisp"
  desc "Native screenshot and clipboard manager with annotation and searchable history"
  homepage "https://github.com/KiritoXDone/crisp"

  depends_on arch: :arm64
  depends_on macos: ">= :sonoma"

  app "Crisp.app"
  binary "#{appdir}/Crisp.app/Contents/MacOS/crisp"

  zap trash: [
    "~/Library/Application Support/crisp",
    "~/Library/Caches/crisp",
  ]
end
