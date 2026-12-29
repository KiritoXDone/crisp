#![forbid(unsafe_code)]

use crisp_vision::{
    Availability::{Available, Unsupported},
    BarcodeKind, BgraImageRef, OcrPackManifest, OcrPackProvider, OfflineGlossaryProvider, PiiKind,
    QrContent, detect_pii, extract_table, segment_paragraphs, translate_blocks,
};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

fn image() -> BgraImageRef<'static> {
    BgraImageRef::new(1, 2, 6, &[1, 2, 3, 4, 99, 99, 5, 6, 7, 8, 99, 99, 100]).unwrap()
}

// The mock is a copy of this test executable. It gets no arguments or
// inherited test configuration, only the actual JSON stdin descriptor.
fn adapter() {
    let request: Value = serde_json::from_reader(io::stdin()).unwrap();
    let models = Path::new(request["models_dir"].as_str().unwrap());
    let pixels = Path::new(request["image_path"].as_str().unwrap());
    assert!(models.is_absolute() && pixels.is_absolute());
    fs::write(models.join("ran"), pixels.to_str().unwrap()).unwrap();
    assert!(env::var_os("CRISP_OCR_PACK_DIR").is_none());
    assert_eq!(request.as_object().unwrap().len(), 8);
    assert_eq!(request["format"], "bgra8");
    assert_eq!(request["width"], 1);
    assert_eq!(request["height"], 2);
    assert_eq!(request["stride"], 4);
    assert_eq!(fs::read(pixels).unwrap(), [1, 2, 3, 4, 5, 6, 7, 8]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(pixels.metadata().unwrap().mode() & 0o777, 0o600);
        assert_eq!(
            pixels.parent().unwrap().metadata().unwrap().mode() & 0o777,
            0o700
        );
        assert_eq!(
            env::current_exe().unwrap().metadata().unwrap().mode() & 0o777,
            0o500
        );
    }
    let reply = fs::read_to_string(models.join("reply")).unwrap();
    match reply.as_str() {
        "large" => print!("{}", "x".repeat((2 << 20) + 1)),
        "fail" => std::process::exit(7),
        "hang" => {
            let mut child = Command::new(env::current_exe().unwrap())
                .arg("grandchild")
                .arg(models)
                .spawn()
                .unwrap();
            child.wait().unwrap();
        }
        "valid" if request["op"] == "ocr" => {
            assert_eq!(request["languages"], json!(["zh-Hans", "en"]));
            println!(
                "{}",
                json!({"spans":[
                    {"text":"alice@example.com","x":0.5,"y":0.4,"w":0.38,"h":0.05,"confidence":0.82},
                    {"text":"城市名称","x":0.5,"y":0.1,"w":0.2,"h":0.05,"confidence":0.85},
                    {"text":"Email","x":0.1,"y":0.4,"w":0.2,"h":0.05,"confidence":0.95},
                    {"text":"Project","x":0.1,"y":0.1,"w":0.2,"h":0.05,"confidence":0.99}
                ]})
            );
        }
        "valid" => {
            assert_eq!(request["op"], "barcodes");
            assert_eq!(request["languages"], json!([]));
            println!(
                "{}",
                json!({"barcodes":[
                    {"payload":"WIFI:T:WPA;S:CrispNet;P:s3cret99;;","kind":"QR","x":0.1,"y":0.2,"w":0.3,"h":0.4},
                    {"payload":"https://example.com/图","kind":"qr","x":0.5,"y":0.2,"w":0.5000001,"h":0.3}
                ]})
            );
        }
        response => print!("{response}"),
    }
}

struct Fixture {
    root: PathBuf,
    models: PathBuf,
    manifest: OcrPackManifest,
    pack: OcrPackProvider,
}

impl Fixture {
    fn new(data: &Path) -> Self {
        let root = data.join("packs/ocr");
        let models = root.join("models");
        fs::create_dir_all(&models).unwrap();
        fs::create_dir(root.join("bin")).unwrap();
        let binary = PathBuf::from(if cfg!(windows) {
            "bin/adapter.exe"
        } else {
            "bin/adapter"
        });
        fs::copy(env::current_exe().unwrap(), root.join(&binary)).unwrap();
        let hash = blake3::Hasher::new()
            .update_reader(fs::File::open(root.join(&binary)).unwrap())
            .unwrap()
            .finalize();
        let manifest = OcrPackManifest {
            schema: 1,
            name: "test".into(),
            binary,
            binary_blake3: Some(hash.to_hex().to_string()),
            models_dir: "models".into(),
            languages: vec!["zh-Hans".into(), "en".into()],
            barcodes: true,
        };
        let pack = OcrPackProvider::from_dir(&root);
        let fixture = Self {
            root,
            models,
            manifest,
            pack,
        };
        fixture.install(&fixture.manifest);
        fixture.reply("valid");
        fixture
    }

    fn install(&self, manifest: &OcrPackManifest) {
        fs::write(
            self.root.join("manifest.json"),
            serde_json::to_vec(manifest).unwrap(),
        )
        .unwrap();
    }

    fn reply(&self, text: &str) {
        fs::write(self.models.join("reply"), text).unwrap();
    }

    fn cleaned(&self) {
        let marker = self.models.join("ran");
        let path = PathBuf::from(fs::read_to_string(&marker).unwrap());
        assert!(
            !path.exists() && !path.parent().unwrap().exists(),
            "{path:?} not cleaned"
        );
        fs::remove_file(marker).unwrap();
    }

    fn pipeline(&self) {
        assert_eq!(self.pack.availability(), Available);
        assert!(!self.models.join("ran").exists());
        let spans = self
            .pack
            .recognize_text(image(), &["zh-Hans", "en"])
            .unwrap();
        self.cleaned();
        assert_eq!(spans.len(), 4);
        assert_eq!(spans[0].text, "Project");
        assert_eq!(spans[0].confidence, 0.99);
        assert_eq!(detect_pii(&spans)[0].kind, PiiKind::Email);
        assert_eq!(
            extract_table(&spans).unwrap().to_tsv(),
            "Project\t城市名称\nEmail\talice@example.com"
        );
        let blocks = translate_blocks(
            &segment_paragraphs(&spans),
            &OfflineGlossaryProvider,
            Some("en"),
            "zh",
        )
        .unwrap();
        assert_eq!(blocks[0].translated, "项目");
        assert_eq!((blocks[0].x, blocks[0].y), (0.1, 0.1));
        assert!(
            blocks
                .iter()
                .any(|b| b.translated.contains("alice@example.com"))
        );
        let codes = self.pack.detect_barcodes(image()).unwrap();
        self.cleaned();
        assert_eq!(codes.len(), 2);
        assert!(codes.iter().all(|q| q.kind == BarcodeKind::Qr));
        assert!(
            matches!(&codes[0].parsed, QrContent::Wifi {ssid,password,..} if ssid == "CrispNet" && password == "s3cret99")
        );
        assert_eq!(
            codes[1].parsed,
            QrContent::Url("https://example.com/图".into())
        );
        assert_eq!(codes[1].w, 0.5);

        let mut limited = self.manifest.clone();
        limited.barcodes = false;
        limited.binary_blake3 = None;
        self.install(&limited);
        assert_eq!(self.pack.availability(), Available);
        assert_eq!(
            self.pack.detect_barcodes(image()).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(
            self.pack
                .recognize_text(image(), &["ja"])
                .unwrap_err()
                .kind(),
            ErrorKind::Unsupported
        );
        assert!(!self.models.join("ran").exists());
        self.install(&self.manifest);
    }

    fn reject_manifest(&self) {
        let mut candidate = self.manifest.clone();
        for hash in ["0".repeat(64), "z".repeat(64), "aa".into()] {
            candidate.binary_blake3 = Some(hash);
            self.install(&candidate);
            assert_eq!(
                self.pack.recognize_text(image(), &[]).unwrap_err().kind(),
                ErrorKind::InvalidData
            );
        }
        for path in ["../models", "models/../models", "/absolute", "C:\\temp", ""] {
            let mut bad = self.manifest.clone();
            bad.models_dir = path.into();
            self.install(&bad);
            assert_eq!(self.pack.availability(), Unsupported);
        }
        let mut bad = self.manifest.clone();
        bad.binary = Path::new("../ocr").join(&self.manifest.binary);
        self.install(&bad);
        assert_eq!(self.pack.availability(), Unsupported);
        bad.binary = self.root.join(&self.manifest.binary);
        self.install(&bad);
        assert_eq!(self.pack.availability(), Unsupported);
        fs::write(self.root.join("manifest.json"), vec![b' '; 65537]).unwrap();
        assert_eq!(self.pack.availability(), Unsupported);
        self.install(&self.manifest);
        #[cfg(unix)]
        for entry in ["bin/adapter", "bin", "models", "manifest.json"] {
            use std::os::unix::fs::symlink;
            let path = self.root.join(entry);
            let saved = path.with_extension("saved");
            fs::rename(&path, &saved).unwrap();
            symlink(&saved, &path).unwrap();
            assert_eq!(self.pack.availability(), Unsupported, "{entry}");
            fs::remove_file(&path).unwrap();
            fs::rename(saved, path).unwrap();
        }
        assert!(!self.models.join("ran").exists());
    }

    fn reject_output(&self) {
        let span = json!({"text":"ok","x":0.1,"y":0.4,"w":0.2,"h":0.1,"confidence":0.5});
        for (field, value) in [
            ("x", 1.5),
            ("x", -0.01),
            ("y", 0.91),
            ("w", 0.0),
            ("h", 0.61),
            ("confidence", 1.00000001),
        ] {
            let mut bad = span.clone();
            bad[field] = json!(value);
            self.reply(&json!({"spans":[span,bad]}).to_string());
            assert_eq!(
                self.pack.recognize_text(image(), &[]).unwrap_err().kind(),
                ErrorKind::InvalidData
            );
            self.cleaned();
        }
        self.reply(&json!({"spans":vec![&span;4096]}).to_string());
        assert_eq!(self.pack.recognize_text(image(), &[]).unwrap().len(), 4096);
        self.cleaned();
        let code = json!({"kind":"QR","payload":"item","x":0,"y":0,"w":1,"h":1});
        self.reply(&json!({"barcodes":vec![&code;4097]}).to_string());
        assert_eq!(
            self.pack.detect_barcodes(image()).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        self.cleaned();
        for response in [
            json!({"spans":vec![&span;4097]}).to_string(),
            json!({"spans":[span]}).to_string().replace("0.1", "NaN"),
            "{}".into(),
            "large".into(),
            "fail".into(),
        ] {
            self.reply(&response);
            assert!(self.pack.recognize_text(image(), &[]).is_err());
            self.cleaned();
        }
        self.reply(r#"{"barcodes":[{"payload":"text","kind":"QR","x":0,"y":0,"w":1.5,"h":1}]}"#);
        assert_eq!(
            self.pack.detect_barcodes(image()).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        self.cleaned();
    }

    fn timeout(&mut self) {
        self.reply("hang");
        self.pack.timeout = Duration::from_millis(850);
        let start = Instant::now();
        assert_eq!(
            self.pack.recognize_text(image(), &[]).unwrap_err().kind(),
            ErrorKind::TimedOut
        );
        assert!(start.elapsed() < Duration::from_secs(4));
        self.cleaned();
        assert!(self.models.join("started").exists());
        thread::sleep(Duration::from_millis(1600));
        assert!(!self.models.join("survived").exists());
    }
}

fn main() {
    if env::args().nth(1).as_deref() == Some("grandchild") {
        let models = PathBuf::from(env::args_os().nth(2).unwrap());
        fs::write(models.join("started"), []).unwrap();
        thread::sleep(Duration::from_millis(1500));
        fs::write(models.join("survived"), []).unwrap();
        return;
    }
    if env::current_exe().unwrap().file_stem().unwrap() == "helper" {
        return adapter();
    }
    if env::var_os("CRISP_TEST_RELATIVE_HOME").is_some() {
        assert_eq!(
            OcrPackProvider::discover().unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(crisp_vision::ocr_pack_availability(), Unsupported);
        return;
    }
    if let Some(expected) = env::var_os("CRISP_TEST_PACK_PATH") {
        assert_eq!(
            OcrPackProvider::discover().unwrap().pack_dir,
            PathBuf::from(expected)
        );
        assert_eq!(crisp_vision::ocr_pack_availability(), Available);
        #[cfg(not(target_os = "macos"))]
        {
            assert_eq!(crisp_vision::capabilities().barcode, Available);
            assert_eq!(crisp_vision::detect_barcodes(image()).unwrap().len(), 2);
        }
        #[cfg(not(windows))]
        if !cfg!(target_os = "macos") || env::var_os("CRISP_OCR_PACK_DIR").is_some() {
            assert_eq!(
                crisp_vision::recognize_text(image(), &["zh-Hans", "en"])
                    .unwrap()
                    .len(),
                4
            );
        }
        return;
    }
    let data = tempfile::tempdir().unwrap();
    let mut fixture = Fixture::new(data.path());
    fixture.pipeline();
    let status = Command::new(env::current_exe().unwrap())
        .env("CRISP_TEST_RELATIVE_HOME", "1")
        .env_remove("CRISP_DATA_DIR")
        .env_remove("CRISP_OCR_PACK_DIR")
        .env("CRISP_RUNTIME_DIR", "")
        .env("HOME", ".")
        .env("LOCALAPPDATA", ".")
        .env("XDG_DATA_HOME", "relative")
        .status()
        .unwrap();
    assert!(status.success());
    for explicit in [false, true] {
        let mut command = Command::new(env::current_exe().unwrap());
        command
            .env("CRISP_TEST_PACK_PATH", &fixture.root)
            .env("CRISP_DATA_DIR", data.path())
            .env_remove("CRISP_OCR_PACK_DIR");
        if explicit {
            command
                .env("CRISP_OCR_PACK_DIR", &fixture.root)
                .env("CRISP_DATA_DIR", data.path().join("wrong"));
        }
        assert!(command.status().unwrap().success());
        if !cfg!(target_os = "macos") || explicit {
            fixture.cleaned();
        }
    }
    fixture.reject_manifest();
    fixture.reject_output();
    fixture.timeout();
    eprintln!("OCR pack pipeline, discovery, validation, cleanup and timeout passed");
}
