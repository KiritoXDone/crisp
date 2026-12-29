//! Only predefined formats with transferable GlobalAlloc data. Excludes
//! bitmaps, palettes, metafiles, owner-display and private handle ranges.
#![forbid(unsafe_code)]

const STANDARD: &[(u32, &str)] = &[
    (1, "CF_TEXT"),
    (7, "CF_OEMTEXT"),
    (8, "CF_DIB"),
    (13, "CF_UNICODETEXT"),
    (15, "CF_HDROP"),
    (16, "CF_LOCALE"),
    (17, "CF_DIBV5"),
];

pub fn name(id: u32) -> Option<&'static str> {
    STANDARD.iter().find(|p| p.0 == id).map(|p| p.1)
}

pub fn id(name: &str) -> Option<u32> {
    STANDARD.iter().find(|p| p.1 == name).map(|p| p.0)
}

// OLE coordination data includes process-local object references. Never
// interpret these as reusable payloads, even though they have registered IDs.
pub fn registered(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('\0')
        && name.encode_utf16().count() <= 255
        && ![
            "DataObject",
            "Ole Private Data",
            "CF_BITMAP",
            "CF_PALETTE",
            "CF_METAFILEPICT",
            "CF_ENHMETAFILE",
            "CF_OWNERDISPLAY",
        ]
        .iter()
        .any(|s| name.eq_ignore_ascii_case(s))
}

#[test]
fn format_namespace_separates_transferable_data_from_handles() {
    for &(number, spelling) in STANDARD {
        assert_eq!(name(number), Some(spelling));
        assert_eq!(id(spelling), Some(number));
    }
    for number in [2, 3, 9, 14, 0x80, 0x200, 0x300, 0xc000] {
        assert_eq!(name(number), None);
    }
    for spelling in [
        "PNG",
        "HTML Format",
        "Rich Text Format",
        "截图",
        "CanIncludeInClipboardHistory",
        "CanUploadToCloudClipboard",
        "ExcludeClipboardContentFromMonitorProcessing",
    ] {
        assert!(registered(spelling));
        assert_eq!(id(spelling), None);
    }
    for invalid in [
        "",
        "bad\0name",
        "DataObject",
        "CF_BITMAP",
        "CF_ENHMETAFILE",
        "Ole Private Data",
        &"📷".repeat(128),
    ] {
        assert!(!registered(invalid));
    }
}
