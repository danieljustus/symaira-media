//! QR codes for links the web shows to phones: pairing, invitations, second factor (M3 phase 2).

use qrcode::render::svg;
use qrcode::{EcLevel, QrCode};

use crate::access::encode_component;

/// The text as QR code in an SVG `data:` URL for an `<img>` (the CSP allows `img-src data:`).
pub fn svg_data_url(text: &str) -> Option<String> {
    let code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M).ok()?;
    let image = code
        .render::<svg::Color<'_>>()
        .min_dimensions(240, 240)
        .dark_color(svg::Color("#000000"))
        .light_color(svg::Color("#ffffff"))
        .build();
    Some(format!("data:image/svg+xml,{}", encode_component(&image)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_becomes_an_svg_data_url() {
        let url = svg_data_url("symmedia://pair?code=ABCDEFGH").unwrap();
        assert!(url.starts_with("data:image/svg+xml,%3C%3Fxml"));
        assert!(!url.contains('<') && !url.contains('"') && !url.contains('#'));
        assert!(url.contains("%3Csvg"));
    }
}
