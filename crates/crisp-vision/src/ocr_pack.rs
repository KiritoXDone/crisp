//! Local adapter protocol for separately distributed OCR and barcode packs.
//! The installer must authenticate the pack (including its manifest and models).
//! An optional BLAKE3 pin binds the staged executable to that manifest.
//!
//! One JSON line on stdin points at tightly packed BGRA8 rows. The single
//! stdout object is either {"spans":[{text,x,y,w,h,confidence}, ...]} or
//! {"barcodes":[{payload,kind,x,y,w,h}, ...]}, in top-left unit coordinates.
#![forbid(unsafe_code)]

mod files;

use crate::{
    Availability, BarcodeKind, BgraImageRef, OcrSpan, QrContent, QrPayload, child, layout::Bounds,
    pack::StagedHelper, table::sort_reading_order,
};
use files::PackFiles;
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const MAX_DETECTIONS: usize = 4096;
const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OcrPackManifest {
    pub schema: u32,
    pub name: String,
    pub binary: PathBuf,
    pub binary_blake3: Option<String>,
    pub models_dir: PathBuf,
    pub languages: Vec<String>,
    #[serde(default)]
    pub barcodes: bool,
}

#[derive(Debug)]
pub struct OcrPackProvider {
    pub pack_dir: PathBuf,
    /// May shorten the 30 second deadline.
    pub timeout: Duration,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid OCR pack or response")
}

// Never let a missing or relative OS data directory turn into an implicit
// search for executable code under the current working directory.
fn user_dir(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
}

fn data_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("CRISP_DATA_DIR") {
        return Some(dir.into());
    }
    if let Some(dir) = env::var_os("CRISP_RUNTIME_DIR").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(dir).join("data"));
    }
    #[cfg(target_os = "macos")]
    let dir = user_dir("HOME").map(|s| s.join("Library/Application Support/Crisp"));
    #[cfg(windows)]
    let dir = user_dir("LOCALAPPDATA").map(|s| s.join("Crisp"));
    #[cfg(not(any(windows, target_os = "macos")))]
    let dir = user_dir("XDG_DATA_HOME")
        .or_else(|| user_dir("HOME").map(|s| s.join(".local/share")))
        .map(|s| s.join("crisp"));
    dir
}

fn valid_tag(tag: &str) -> bool {
    tag.len() <= 63
        && tag
            .split('-')
            .all(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric()))
}

fn matches_tag(hint: &str, installed: &str) -> bool {
    hint.eq_ignore_ascii_case(installed)
        || hint
            .split_once('-')
            .is_some_and(|(base, _)| base.eq_ignore_ascii_case(installed))
        || installed
            .split_once('-')
            .is_some_and(|(base, _)| base.eq_ignore_ascii_case(hint))
}

struct Pack {
    manifest: OcrPackManifest,
    files: PackFiles,
    source: File,
    expected: Option<blake3::Hash>,
}

impl OcrPackProvider {
    pub fn from_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            pack_dir: dir.into(),
            timeout: TIMEOUT,
        }
    }

    pub fn discover() -> io::Result<Self> {
        if let Some(dir) = env::var_os("CRISP_OCR_PACK_DIR") {
            return Ok(Self::from_dir(dir));
        }
        let dir = data_dir()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or(io::ErrorKind::Unsupported)?;
        let custom = dir.join("packs/ocr");
        let bundled = dir.join("packs/ppocr");
        Ok(Self::from_dir(
            if !custom.try_exists()? && bundled.try_exists()? {
                bundled
            } else {
                custom
            },
        ))
    }

    fn load(&self) -> io::Result<Pack> {
        self.open().map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                io::Error::new(io::ErrorKind::Unsupported, "OCR pack not installed")
            } else {
                e
            }
        })
    }

    fn open(&self) -> io::Result<Pack> {
        let mut files = PackFiles::new(&self.pack_dir)?;
        let mut bytes = Vec::new();
        files
            .open(Path::new("manifest.json"), false)?
            .take(MAX_MANIFEST_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(invalid());
        }
        let manifest: OcrPackManifest = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if manifest.schema != 1
            || manifest.name.trim().is_empty()
            || (manifest.languages.is_empty() && !manifest.barcodes)
            || manifest.languages.len() > 128
            || !manifest.languages.iter().all(|s| valid_tag(s))
        {
            return Err(invalid());
        }
        #[cfg(windows)]
        if !manifest
            .binary
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            return Err(invalid());
        }
        let expected = manifest
            .binary_blake3
            .as_deref()
            .map(blake3::Hash::from_hex)
            .transpose()
            .map_err(|_| invalid())?;
        files.open(&manifest.models_dir, true)?;
        if manifest.name == "ppocr" && self.pack_dir.ends_with("packs/ppocr") {
            crate::models::check_files(&self.pack_dir.join(&manifest.models_dir), "paddle")?;
        }
        let source = files.open(&manifest.binary, false)?;
        let metadata = source.metadata()?;
        if metadata.len() == 0 {
            return Err(invalid());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return Err(invalid());
            }
        }
        Ok(Pack {
            manifest,
            files,
            source,
            expected,
        })
    }

    /// Probe without staging, running code or writing to disk. Execution
    /// independently verifies the actual bytes copied to the private helper.
    pub fn manifest(&self) -> io::Result<OcrPackManifest> {
        let pack = self.load()?;
        if let Some(pin) = pack.expected {
            let mut hash = blake3::Hasher::new();
            if hash.update_reader(pack.source)?.finalize() != pin {
                return Err(invalid());
            }
        }
        Ok(pack.manifest)
    }

    pub fn availability(&self) -> Availability {
        if self.manifest().is_ok_and(|m| !m.languages.is_empty()) {
            Availability::Available
        } else {
            Availability::Unsupported
        }
    }

    pub fn recognize_text(
        &self,
        image: BgraImageRef<'_>,
        languages: &[&str],
    ) -> io::Result<Vec<OcrSpan>> {
        image.validate()?;
        #[cfg(target_os = "macos")]
        drop(crate::macos::take_geometry());
        if languages.len() > 128 || !languages.iter().all(|s| valid_tag(s)) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let pack = self.load()?;
        let supported = &pack.manifest.languages;
        let hints: Vec<_> = languages
            .iter()
            .copied()
            .filter(|hint| supported.iter().any(|tag| matches_tag(hint, tag)))
            .collect();
        if supported.is_empty() || (!languages.is_empty() && hints.is_empty()) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let bytes = pack.exchange(image, "ocr", &hints, self.timeout)?;
        let reply: TextReply = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        let mut spans = Vec::with_capacity(reply.spans.len());
        for span in reply.spans {
            let Bounds { x, y, w, h } =
                Bounds::normalized(span.x, span.y, span.w, span.h).ok_or_else(invalid)?;
            if span.text.trim().is_empty() || !(0.0..=1.0).contains(&span.confidence) {
                return Err(invalid());
            }
            spans.push(OcrSpan {
                text: span.text,
                x,
                y,
                w,
                h,
                confidence: span.confidence as f32,
            });
        }
        sort_reading_order(&mut spans);
        Ok(spans)
    }

    pub fn detect_barcodes(&self, image: BgraImageRef<'_>) -> io::Result<Vec<QrPayload>> {
        image.validate()?;
        let pack = self.load()?;
        if !pack.manifest.barcodes {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let bytes = pack.exchange(image, "barcodes", &[], self.timeout)?;
        let reply: BarcodeReply = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        reply
            .barcodes
            .into_iter()
            .map(|code| {
                let Bounds { x, y, w, h } =
                    Bounds::normalized(code.x, code.y, code.w, code.h).ok_or_else(invalid)?;
                if code.kind.trim().is_empty() || code.kind.len() > 128 || code.payload.is_empty() {
                    return Err(invalid());
                }
                Ok(QrPayload {
                    kind: BarcodeKind::from_name(&code.kind),
                    parsed: QrContent::parse(&code.payload),
                    raw: code.payload,
                    x,
                    y,
                    w,
                    h,
                })
            })
            .collect()
    }
}

impl Pack {
    fn exchange(
        self,
        image: BgraImageRef<'_>,
        op: &str,
        languages: &[&str],
        timeout: Duration,
    ) -> io::Result<Vec<u8>> {
        let helper = StagedHelper::new("crisp-ocr-", self.source, self.expected)?;
        let path = helper.path().join("image.bgra");
        let mut file = helper.create_file(&path)?;
        // Never export padding or any trailing bytes from a larger mapping.
        for row in image.rows() {
            file.write_all(row)?;
        }
        drop(file);
        let models = self.files.root.join(&self.manifest.models_dir);
        let mut input = serde_json::to_vec(&serde_json::json!({
            "op": op, "image_path": path.to_str().ok_or_else(invalid)?,
            "width": image.width, "height": image.height, "stride": image.width * 4,
            "format": "bgra8", "languages": languages, "models_dir": models.to_str().ok_or_else(invalid)?,
        }))?;
        input.push(b'\n');
        if input.len() > MAX_MANIFEST_BYTES as usize {
            return Err(invalid());
        }
        let mut cmd = Command::new(helper.binary());
        cmd.current_dir(helper.path());
        child::exchange(&mut cmd, input, MAX_RESPONSE_BYTES, timeout.min(TIMEOUT))
    }
}

pub fn ocr_pack_availability() -> Availability {
    OcrPackProvider::discover().map_or(Availability::Unsupported, |pack| pack.availability())
}

/// First-use guidance is only appropriate for an empty installation. An
/// existing, unreadable or explicitly selected pack needs its own diagnosis.
/// Avoid hashing the engine or opening models on the interactive capture path.
pub fn needs_ocr_install() -> bool {
    !cfg!(target_os = "macos")
        && env::var_os("CRISP_OCR_PACK_DIR").is_none()
        && data_dir().is_some_and(|root| missing_packs(&root))
        && crate::windows_ocr_availability() != Availability::Available
}

fn missing_packs(root: &Path) -> bool {
    ["packs/ocr", "packs/ppocr"].iter().all(|path| {
        root.join(path)
            .symlink_metadata()
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    })
}

#[test]
fn first_use_only_offers_to_install_into_an_empty_profile() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    assert!(missing_packs(root));
    std::fs::create_dir_all(root.join("packs/bergamot")).unwrap();
    assert!(missing_packs(root));
    for path in ["packs/ocr", "packs/ppocr"] {
        let path = root.join(path);
        std::fs::create_dir(&path).unwrap();
        assert!(!missing_packs(root));
        std::fs::remove_dir(path).unwrap();
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("missing"), root.join("packs/ocr")).unwrap();
        assert!(!missing_packs(root));
    }
}

// The byte limit alone still allows tens of thousands of small detections.
// Stop before allocating either a 4097th result or its strings.
fn detections<'de, D, T>(de: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    use serde::de::{Error, IgnoredAny, SeqAccess, Visitor};
    use std::{fmt, marker::PhantomData};

    struct List<T>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for List<T> {
        type Value = Vec<T>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "at most {MAX_DETECTIONS} detections")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut items = Vec::new();
            while items.len() < MAX_DETECTIONS {
                let Some(item) = seq.next_element()? else {
                    return Ok(items);
                };
                items.push(item);
            }
            if seq.next_element::<IgnoredAny>()?.is_some() {
                return Err(A::Error::invalid_length(MAX_DETECTIONS + 1, &self));
            }
            Ok(items)
        }
    }
    de.deserialize_seq(List(PhantomData))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextReply {
    #[serde(deserialize_with = "detections")]
    spans: Vec<Span>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Span {
    text: String,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    confidence: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BarcodeReply {
    #[serde(deserialize_with = "detections")]
    barcodes: Vec<Barcode>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Barcode {
    payload: String,
    kind: String,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}
