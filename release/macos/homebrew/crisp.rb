cask "crisp" do
  arch arm: "arm64"

  version "0.2.0-rc.1"
  sha256 "a43ab179bb2fb07a910bb7c467c006c951517d5ba85ddf4fefb2d5721200c920"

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
