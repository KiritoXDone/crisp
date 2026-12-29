#![forbid(unsafe_code)]
use crisp_vision::{
    AppleTranslationProvider, Availability, TranslationProvider, apple_translation_availability,
};

fn main() {
    let status = apple_translation_availability(Some("en"), "zh-Hans");
    eprintln!("en → zh-Hans: {status:?}");
    let translated = AppleTranslationProvider.translate("Hello world", Some("en"), "zh-Hans");
    match status {
        #[cfg(target_os = "macos")]
        Availability::Available => {
            let output = translated.unwrap();
            eprintln!("Apple: {output}");
            assert!(
                output
                    .chars()
                    .any(|c| ('\u{3400}'..='\u{9fff}').contains(&c))
            );
        }
        #[cfg(target_os = "macos")]
        Availability::NeedsUserGesture => {
            let error = translated.unwrap_err();
            eprintln!("{error}");
            assert!(error.to_string().contains("NeedsUserGesture"));
        }
        Availability::Unsupported => assert_eq!(
            translated.unwrap_err().kind(),
            std::io::ErrorKind::Unsupported
        ),
        _ => panic!("unexpected Apple status"),
    }
    #[cfg(target_os = "macos")]
    if status != Availability::Unsupported {
        assert_eq!(
            AppleTranslationProvider
                .translate("Hello world", None, "en")
                .unwrap(),
            "Hello world"
        );
    }
    #[cfg(target_os = "macos")]
    for (source, target, input) in [
        ("zh-Hans", "zh-Hant", "这是简体中文。"),
        ("zh-Hant", "zh-Hans", "這是繁體中文。"),
    ] {
        // Some systems have no script conversion models. In that case
        // surface the provider error instead of returning identity success.
        if let Ok(output) = AppleTranslationProvider.translate(input, Some(source), target) {
            assert_ne!(output, input);
        }
    }
}
