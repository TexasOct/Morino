//! Compact UTF-8 half-block QR code renderer for terminal pairing URIs.
//!
//! Uses `EcLevel::L` to minimize module count for long `morino-pair://v1?...`
//! links and surrounds the matrix with a white quiet zone so mobile camera
//! scanners lock on reliably on both dark and light terminal themes.
use qrcode::{Color as QrColor, EcLevel, QrCode};

/// Horizontal quiet zone in QR modules on each side.
const QUIET_ZONE_X: usize = 2;
/// Vertical quiet zone in QR modules on top and bottom (2 modules = 1 row).
const QUIET_ZONE_Y: usize = 2;

/// Pre-rendered half-block QR graphic.
///
/// Every character represents two vertically stacked QR modules assuming dark
/// foreground (`Black`) on a light background (`White`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QrGraphic {
    pub(crate) width_cols: u16,
    pub(crate) height_rows: u16,
    pub(crate) lines: Vec<String>,
}

impl QrGraphic {
    /// Wrap each line in ANSI black-on-white codes for plain terminal output.
    pub(crate) fn to_ansi_lines(&self, no_color: bool) -> Vec<String> {
        self.lines
            .iter()
            .map(|line| {
                if no_color {
                    line.clone()
                } else {
                    format!("\x1b[30;47m{line}\x1b[0m")
                }
            })
            .collect()
    }
}

/// Encode `uri` as a half-block QR graphic with explicit quiet zones.
pub(crate) fn render_qr(uri: &str) -> Result<QrGraphic, String> {
    let code = QrCode::with_error_correction_level(uri.as_bytes(), EcLevel::L)
        .map_err(|error| format!("could not encode pairing link as QR code: {error}"))?;
    let qr_width = code.width();
    let total_w = qr_width + QUIET_ZONE_X * 2;
    let total_h = qr_width + QUIET_ZONE_Y * 2;

    let is_dark = |x: usize, y: usize| -> bool {
        if x < QUIET_ZONE_X
            || y < QUIET_ZONE_Y
            || x >= QUIET_ZONE_X + qr_width
            || y >= QUIET_ZONE_Y + qr_width
        {
            return false;
        }
        code[(x - QUIET_ZONE_X, y - QUIET_ZONE_Y)] == QrColor::Dark
    };

    let mut lines = Vec::with_capacity(total_h.div_ceil(2));
    let mut y = 0usize;
    while y < total_h {
        let mut line = String::with_capacity(total_w * 3);
        for x in 0..total_w {
            let top = is_dark(x, y);
            let bottom = y + 1 < total_h && is_dark(x, y + 1);
            let ch = match (top, bottom) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            };
            line.push(ch);
        }
        lines.push(line);
        y += 2;
    }

    let width_cols = u16::try_from(total_w).unwrap_or(u16::MAX);
    let height_rows = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    Ok(QrGraphic {
        width_cols,
        height_rows,
        lines,
    })
}

#[cfg(test)]
mod tests {
    use morino_wire::pairing::{PairingPayload, WirePairingRelay};
    use qrcode::{EcLevel, QrCode};

    use super::{QUIET_ZONE_X, QUIET_ZONE_Y, render_qr};

    fn sample_uri(relay: Option<WirePairingRelay>) -> String {
        PairingPayload {
            v: 1,
            name: "fedora-texas".into(),
            endpoints: vec!["192.168.1.42".into(), "100.64.0.8".into()],
            port: 47879,
            pin: "a4f918c27d55e1209876543210abcdef0123456789abcdef0123456789ab90e3".into(),
            token: "0123456789abcdef0123456789abcdef".into(),
            code: "482913".into(),
            relays: relay.into_iter().collect(),
            relay: None,
        }
        .encode_uri()
    }

    #[test]
    fn renders_lan_and_relay_pairing_uris_with_quiet_zones() {
        let lan_uri = sample_uri(None);
        let qr_width = QrCode::with_error_correction_level(lan_uri.as_bytes(), EcLevel::L)
            .unwrap()
            .width();
        let graphic = render_qr(&lan_uri).unwrap();
        assert_eq!(graphic.width_cols as usize, qr_width + QUIET_ZONE_X * 2);
        assert_eq!(
            graphic.height_rows as usize,
            (qr_width + QUIET_ZONE_Y * 2).div_ceil(2)
        );
        assert_eq!(graphic.lines.len(), graphic.height_rows as usize);

        // Top row and side columns are quiet zone spaces.
        assert!(graphic.lines.first().unwrap().chars().all(|ch| ch == ' '));
        for line in &graphic.lines {
            assert_eq!(line.chars().count(), graphic.width_cols as usize);
            assert!(line.starts_with("  "));
            assert!(line.ends_with("  "));
            assert!(line.chars().all(|ch| matches!(ch, '█' | '▀' | '▄' | ' ')));
        }

        let relay_uri = sample_uri(Some(WirePairingRelay::MorinoRelay {
            url: "https://relay.example.com".into(),
            host_id: Some("0".repeat(64)),
            pair_token: "tok_example_1234567890abcdef".into(),
        }));
        let relay_qr = render_qr(&relay_uri).unwrap();
        assert!(relay_qr.width_cols >= graphic.width_cols);
        let ansi = relay_qr.to_ansi_lines(false);
        assert!(ansi[0].starts_with("\x1b[30;47m") && ansi[0].ends_with("\x1b[0m"));
        assert_eq!(relay_qr.to_ansi_lines(true), relay_qr.lines);
    }
}
