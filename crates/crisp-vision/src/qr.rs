#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BarcodeKind {
    Qr,
    MicroQr,
    Code39,
    Code93,
    Code128,
    Ean8,
    Ean13,
    UpcE,
    Pdf417,
    MicroPdf417,
    DataMatrix,
    Aztec,
    Other(String),
}

impl BarcodeKind {
    pub(crate) fn from_name(name: &str) -> Self {
        match name
            .strip_prefix("VNBarcodeSymbology")
            .unwrap_or(name)
            .to_ascii_uppercase()
            .as_str()
        {
            "QR" => Self::Qr,
            "MICROQR" => Self::MicroQr,
            "CODE39" | "CODE39CHECKSUM" | "CODE39FULLASCII" | "CODE39FULLASCIICHECKSUM" => {
                Self::Code39
            }
            "CODE93" | "CODE93I" => Self::Code93,
            "CODE128" => Self::Code128,
            "EAN8" => Self::Ean8,
            "EAN13" => Self::Ean13,
            "UPCE" => Self::UpcE,
            "PDF417" => Self::Pdf417,
            "MICROPDF417" => Self::MicroPdf417,
            "DATAMATRIX" => Self::DataMatrix,
            "AZTEC" => Self::Aztec,
            _ => Self::Other(name.to_owned()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QrPayload {
    pub raw: String,
    pub kind: BarcodeKind,
    pub parsed: QrContent,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum QrContent {
    Url(String),
    Wifi {
        ssid: String,
        password: String,
        security: String,
        hidden: bool,
    },
    Email(String),
    Phone(String),
    Text(String),
}

impl QrContent {
    /// Parse a payload without opening links, joining networks or dialing.
    pub fn parse(raw: &str) -> Self {
        let text = raw.trim();
        if let Some((scheme, rest)) = text.split_once(':') {
            match scheme.to_ascii_lowercase().as_str() {
                "wifi" => {
                    if let Some(wifi) = parse_wifi(rest) {
                        return wifi;
                    }
                }
                "http" | "https" | "ftp"
                    if rest.strip_prefix("//").is_some_and(|s| {
                        !s.is_empty()
                            && !s.starts_with(['/', '?', '#'])
                            && !s.contains(char::is_whitespace)
                    }) =>
                {
                    return Self::Url(text.to_owned());
                }
                "mailto" => {
                    let address = rest.split('?').next().unwrap_or_default();
                    if crate::pii::is_email(address) {
                        return Self::Email(address.to_owned());
                    }
                }
                "tel" if rest.contains(|c: char| c.is_ascii_digit()) => {
                    return Self::Phone(rest.to_owned());
                }
                _ => {}
            }
        } else if crate::pii::is_email(text) {
            return Self::Email(text.to_owned());
        }
        Self::Text(raw.to_owned())
    }
}

fn parse_wifi(fields: &str) -> Option<QrContent> {
    let mut ssid = String::new();
    let mut password = String::new();
    let mut security = String::from("nopass");
    let mut hidden = false;
    let mut field = String::new();
    let mut chars = fields.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => field.push(chars.next()?),
            ';' => {
                if field.is_empty() {
                    break;
                }
                let (key, value) = field.split_once(':')?;
                match key {
                    "S" => ssid = value.to_owned(),
                    "P" => password = value.to_owned(),
                    "T" => security = value.to_owned(),
                    "H" => hidden = value.eq_ignore_ascii_case("true") || value == "1",
                    _ => {}
                }
                field.clear();
            }
            _ => field.push(ch),
        }
    }
    (!ssid.is_empty() && field.is_empty()).then_some(QrContent::Wifi {
        ssid,
        password,
        security,
        hidden,
    })
}
