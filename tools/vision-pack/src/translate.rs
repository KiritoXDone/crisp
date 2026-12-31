//! Run Firefox's quantized Bergamot models entirely in this disposable engine.
//! Pass verified buffers into the Rust inference implementation. Its model
//! discovery, cache and HTTP features are deliberately disabled.
use crate::{Result, install::model};
use fxtranslate::engine::Engine;
use std::path::Path;

fn load(root: &Path, source: &str, target: &str) -> Result<Engine> {
    let (pair, stem) = match (source, target) {
        ("en", "zh") => ("en-zh", "enzh"),
        ("zh", "en") => ("zh-en", "zhen"),
        _ => return Err("unsupported translation pair".into()),
    };
    let vocab = |prefix: &str| model(root, &format!("{pair}/{prefix}vocab.{stem}.spm"));
    // English → Chinese uses two different SentencePiece vocabularies.
    // Chinese → English shares one vocabulary and one set of token IDs.
    let (src, trg) = if source == "en" {
        (vocab("src")?, Some(vocab("trg")?))
    } else {
        (vocab("")?, None)
    };
    let weights = model(root, &format!("{pair}/model.{stem}.intgemm.alphas.bin"))?;
    let engine = Engine::from_bytes(&weights, &src, trg.as_deref().unwrap_or(&src))?;
    drop(weights);
    let shortlist = model(root, &format!("{pair}/lex.50.50.{stem}.s2t.bin"))?;
    Ok(engine.with_shortlist_bytes(&shortlist))
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
pub enum Input {
    Text(String),
    Paragraphs(Vec<String>),
}

pub fn run(root: &Path, source: &str, target: &str, text: Input) -> Result<serde_json::Value> {
    let engine = load(root, source, target)?;
    let translate = |s: &str| {
        translate_unmasked(s, |segment| {
            if !segment.chars().any(char::is_alphabetic) {
                return Ok(segment.to_owned());
            }
            Ok(engine.translate_long(segment))
        })
    };
    match text {
        Input::Text(s) => Ok(translate(&s)?.into()),
        // Each paragraph has independent placeholders. Reuse the weights only
        // for this request, with the same bounded reply as a single text.
        Input::Paragraphs(mut items) => {
            let mut remaining = 1usize << 20;
            for item in &mut items {
                *item = translate(item)?;
                remaining = remaining
                    .checked_sub(item.len())
                    .ok_or("translation too large")?;
            }
            Ok(serde_json::Value::from(items))
        }
    }
}

// Never ask the model to reproduce paths, identifiers or other protected tokens.
fn translate_unmasked(
    mut text: &str,
    mut translate: impl FnMut(&str) -> Result<String>,
) -> Result<String> {
    let mut out = String::new();
    while !text.is_empty() {
        let (segment, rest) = text.split_at(text.find("[[CRISP_").unwrap_or(text.len()));
        let trimmed = segment.trim();
        if trimmed.is_empty() {
            out.push_str(segment);
        } else {
            let start = segment.len() - segment.trim_start().len();
            out.push_str(&segment[..start]);
            let result = translate(trimmed)?;
            if result.is_empty() {
                return Err("empty translation".into());
            }
            out.push_str(&result);
            out.push_str(&segment[start + trimmed.len()..]);
        }
        if rest.is_empty() {
            break;
        }
        let end = rest.find("]]").ok_or("invalid placeholder")? + 2;
        out.push_str(&rest[..end]);
        text = &rest[end..];
    }
    Ok(out)
}

#[test]
fn placeholders_are_never_tokenized() {
    let text = "save [[CRISP_0]] in [[CRISP_1]].";
    let restored = translate_unmasked(text, |s| {
        assert!(!s.contains("CRISP"));
        Ok(s.to_uppercase())
    })
    .unwrap();
    assert_eq!(restored, "SAVE [[CRISP_0]] IN [[CRISP_1]].");
}
