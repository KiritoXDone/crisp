cask "crisp" do
  arch arm: "arm64"

  version "0.3.0-rc.2"
  sha256 "1bd7b9b9c52d15e4850c30d1528bb74176450bf17ddec5c6c1281bb82e6b6ca8"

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
