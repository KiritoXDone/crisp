"""Build the downloadable CPU worker independently of the Crisp binary."""
import os
import pathlib
import shutil
import subprocess
import sys

root = pathlib.Path(__file__).resolve().parents[2]
manifest = root / 'tools' / 'vision-pack' / 'Cargo.toml'
target = sys.argv[1] if len(sys.argv) > 1 else os.environ.get('CARGO_BUILD_TARGET')
if not target:
    info = subprocess.check_output(['rustc', '-vV'], text=True)
    target = next(line.split()[1] for line in info.splitlines() if line.startswith('host: '))
out = root / 'target' / 'release'
ext = '.exe' if 'windows' in target else ''
subprocess.run(['cargo', 'build', '--locked', '--release', '--manifest-path', manifest,
                '--target', target, '--target-dir', root / 'target' / 'vision-pack'],
               check=True, stdout=sys.stderr)
out.mkdir(parents=True, exist_ok=True)
asset = out / f'crisp-vision-pack-{target}{ext}'
shutil.copy2(root / 'target' / 'vision-pack' / target / 'release' / f'crisp-vision-pack{ext}', asset)
if 'apple-darwin' in target:
    subprocess.run(['codesign', '--force', '--sign', os.getenv('CRISP_CODESIGN_IDENTITY') or '-',
                    '--timestamp=none', asset], check=True)
if not 0 < asset.stat().st_size <= 8 * 1024 * 1024:
    sys.exit('Unexpected vision pack executable size')
print(asset)
