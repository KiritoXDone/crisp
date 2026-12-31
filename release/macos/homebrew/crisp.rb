cask "crisp" do
  arch arm: "arm64"

  version "0.3.0-rc.2"
  sha256 "0000000000000000000000000000000000000000000000000000000000000000"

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
