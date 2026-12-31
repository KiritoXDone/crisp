# Crisp local OCR and translation

A standalone Rust workspace builds the CPU engine. The resident agent, UI and ordinary vision worker do not link the OCR runtime, translation engine, tokenizer or model weights. The helper processes one request and exits. Standard QR decoding stays in the main build and works before any downloads.

## Installation

If Linux or Windows has neither a system OCR engine nor a configured pack, the first action that needs OCR offers to install PP-OCRv5 in a packaged build. Confirm to download the Chinese and English models (about 20.5 MiB) and their engine. The selection or pin stays local and resumes automatically. Cancel to keep editing, or retry if setup fails. Choosing **Continue in background** leaves the download running and lets you run OCR later. This action neither installs translation models nor opts you into a translation service.

Choosing **Always offline** saves your preference first. If local services cannot translate the text and the required Bergamot direction is missing, Crisp asks separately before downloading it. Accept to install that direction and continue translating locally. Cancel to skip the download and stay offline. The original text stays local even if the translation service changes during installation.

To prepare models in advance, open Settings → Translation → Optional offline models. Install OCR, English to Simplified Chinese, or Simplified Chinese to English independently. Installation preserves your provider choice. The CLI also works before the agent has started.

```sh
crisp models status
crisp models install ocr
crisp models install en-zh
crisp models install zh-en
# Complete both translation directions, reusing existing files.
crisp models install translate
# Install OCR and both translation directions.
crisp models install all
```

- OCR uses [PP-OCRv5 mobile detection and recognition](https://huggingface.co/ilaylow/PP_OCRv5_mobile_onnx) and the [Chinese character dictionary](https://huggingface.co/monkt/paddleocr-onnx). Both repositories list Apache 2.0. The three files total about 20.5 MiB. The adapter targets horizontal Chinese and English text. It reports boxes in original image coordinates. Tilted text, very small fonts and complex layouts can yield omissions.
- Translation uses the [Firefox Translations](https://mozilla.github.io/translations/firefox-models/) Bergamot models and lexical shortlists from the [SnowAir language pack table](https://github.com/CM-idea/SnowAir/blob/7c1f8f8dc8e39f32ce5da3267ec6825e6e80a6ca/Native/Src/Translate/TranslatePackTable.h#L20-L23). Crisp runs the same int8 model files with [fxtranslate](https://docs.rs/fxtranslate/0.5.1/fxtranslate/), a Rust implementation of Firefox Translations. The engine uses portable CPU inference with on-demand embedding dequantization. It needs neither a browser nor a separately installed runtime. Discovery and network features are disabled. Tokenization and decoding can differ from the native C++ implementation.
- [models.json](models.json) pins each resource URL, length and SHA-256 digest. For translations, `gzip` describes the downloaded archive and the outer fields describe the installed file. The installer verifies the archive before expanding it, limits the output, and verifies the expanded bytes. The engine checks the exact buffers it uses again at inference. System curl retrieves the selected public files over HTTPS only after an explicit installation request. No screenshot, OCR text, translation text or provider key is part of a download.

| Model | Command | Download | Installed files |
| --- | --- | ---: | ---: |
| English → Simplified Chinese | `crisp models install en-zh` | 35.0 MiB | 47.6 MiB |
| Simplified Chinese → English | `crisp models install zh-en` | 47.6 MiB | 66.8 MiB |
| Both directions | `crisp models install translate` | 82.7 MiB | 114.4 MiB |

Totals are rounded from exact byte counts. The English source model has separate source and target vocabularies. The reverse model shares one vocabulary. The table excludes the native helper and OCR. Both directions share one helper in `packs/bergamot`. OCR has its own copy in `packs/ppocr`. Setup looks locally for the matching helper before downloading the platform asset from the matching GitHub release. Release packages contain no weights.

Use the same `CRISP_DATA_DIR` for installation and the running agent. The installer verifies all files before publishing a pack or a missing direction by directory rename. Status checks the manifest, file lengths and adapter digest. `models status` reports the managed packs, with individual `en-zh` and `zh-en` keys. The combined `translate` status is `NeedsUserGesture` with only one direction ready. Move an incomplete or damaged pack aside before reinstalling. Remove the corresponding directory while Crisp is stopped to reclaim disk space.

Existing `packs/marian` installations remain readable with their original engine and are never overwritten. Always offline and `--provider firefox` prefer a newly installed Bergamot direction and can still use an old pack for a missing direction. Old `marian` preferences and CLI arguments are accepted as aliases for `firefox`. `translate status` exposes `bergamot_directions` and `legacy_directions` separately.

### Offline transfer

On a connected machine obtain the exact `crisp-vision-pack-<rust-target>[.exe]` asset from the same release as the destination app. Place it at the root of a cache directory. For each required entry in [models.json](models.json), download its URL under that directory. Use the path in `file` for OCR. For translation, append `.gz` to that path, such as `en-zh/model.enzh.intgemm.alphas.bin.gz`. The exact expanded file at `file` also works if the archive is absent. Preserve `paddle5/` and `paddle/` for OCR, and the requested `en-zh/` or `zh-en/` subdirectories for translation. Transfer the cache and run the following command on the destination.

```sh
crisp models install en-zh --from /path/to/cache
# For a cache containing OCR and both translation directions
crisp models install all --from /path/to/cache
```

With `--from`, a missing or mismatched file causes an error without a network fallback. The host verifies the BLAKE3 digest embedded at build time before executing a private copy of the installer. A separately rebuilt executable can have a different digest even at the same version.

## Usage

```sh
crisp qr image.png
crisp ocr image.png
crisp translate --provider bergamot zh 'The train will arrive at the station tomorrow morning.'
crisp translate --provider bergamot en '明天早上我会去公园散步。'
```

The normal OCR order is Apple Vision on macOS, WinRT when supported on Windows, then local packs. Linux uses local packs. An existing custom `packs/ocr` adapter takes precedence over the managed OCR pack. Set `CRISP_OCR_PACK_DIR` before starting the agent to specify a local adapter explicitly, including for testing the PP-OCRv5 fallback on macOS. The first interactive translation offers Bilibili or Always offline. Always offline checks Apple Translation, a compatible custom adapter, then the managed Bergamot pack. Choose **Bergamot · Chinese ↔ English** (`--provider firefox`) for just the installed translation models. **Custom offline pack** (`--provider bergamot`) accepts a separate adapter directory and uses the installed Bergamot model when no custom adapter is configured. The demonstration glossary is available through `--provider glossary` or as a fallback for unconfigured scripts. The recommended Bilibili service requires confirmation and needs no translation pack or API key. Image translation still requires local OCR. Only the text to translate goes to the selected service.

## Building and testing

The official packaging scripts build the engine separately, then export `CRISP_VISION_ENGINE` for the main build. Publish the exact resulting engine alongside the matching application for each target. Use the following commands for development from the repository root.

```sh
cargo test --locked --manifest-path tools/vision-pack/Cargo.toml
export CRISP_VISION_ENGINE="$(python3 release/common/build_vision_pack.py)"
cargo build --locked --release
target/release/crisp models status
```

An ordinary Cargo build without a pinned artifact can still use installed packs. To install directly from a trusted local build, invoke the standalone executable with `install ocr DATA_DIRECTORY [MODEL_CACHE]` or `install translate DATA_DIRECTORY [MODEL_CACHE]`. No model download is needed for unit tests.

Run `python3 tools/vision-pack/smoke.py /path/to/crisp /path/to/crisp-vision-pack-<target>` against an extracted release. CI checks background login, QR, provider selection without downloads and the matching installer with no network access. On macOS it also checks Apple Vision with both packs absent. Add `--cache /path/to/cache` to test each pack independently, both translation directions, preservation of the selected provider, installation retries and missing-file detection. The test uses a synthetic bilingual image and a private temporary data directory.
