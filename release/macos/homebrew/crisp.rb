cask "crisp" do
  arch arm: "arm64"

  version "0.3.0-rc.1"
  sha256 "25e4e4e0070d05ffcea39f96ceaeeaabef9c880d07acc3c7bbe5b8da71e0466d"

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
