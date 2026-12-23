//! QR image decoding for the pairing flow.

/// Keep the image within a range where rqrr's geometry calculations are
/// reliable. Camera photos can be much larger than the QR code itself.
const MAX_IMAGE_DIMENSION: u32 = 2048;

fn decode_greyscale(image: &image::GrayImage) -> Option<String> {
    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(
        image.width() as usize,
        image.height() as usize,
        |x, y| image.get_pixel(x as u32, y as u32)[0],
    );
    for grid in prepared.detect_grids() {
        if let Ok((_, content)) = grid.decode() {
            return Some(content);
        }
    }
    None
}

pub fn decode(path: &str) -> Result<String, String> {
    let image = image::open(path)
        .map_err(|e| format!("could not open QR image: {e}"))?
        .to_luma8();
    let max_dimension = image.width().max(image.height());
    let image = if max_dimension > MAX_IMAGE_DIMENSION {
        let scale = MAX_IMAGE_DIMENSION as f64 / max_dimension as f64;
        let width = ((image.width() as f64 * scale).round() as u32).max(1);
        let height = ((image.height() as f64 * scale).round() as u32).max(1);
        image::imageops::resize(&image, width, height, image::imageops::FilterType::Triangle)
    } else {
        image
    };
    decode_greyscale(&image).ok_or_else(|| "no QR code found in image".to_string())
}

fn validate_pairing(base: &str, code: &str) -> Result<(String, String), String> {
    if base.is_empty() || code.is_empty() || code.contains('/') {
        return Err("invalid OpenCode pairing URL".to_string());
    }
    if !base.starts_with("http://") && !base.starts_with("https://") {
        return Err("pairing URL must use HTTP or HTTPS".to_string());
    }
    Ok((base.trim_end_matches('/').to_string(), code.to_string()))
}

/// Split an OpenCode pairing payload into its server base and pairing code.
/// Current OpenCode versions put JSON in the QR code; older versions used a
/// plain `/auth/connect/<code>` URL, so accept both forms.
pub fn pairing_parts(payload: &str) -> Result<(String, String), String> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) {
        let code = value
            .get("code")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let base = value
            .get("urls")
            .and_then(serde_json::Value::as_array)
            .and_then(|urls| {
                urls.iter()
                    .filter_map(serde_json::Value::as_str)
                    .find(|url| url.starts_with("http://") || url.starts_with("https://"))
            })
            .unwrap_or_default();
        return validate_pairing(base, code);
    }

    let (base, suffix) = payload
        .split_once("/auth/connect/")
        .ok_or_else(|| "QR code is not an OpenCode pairing URL".to_string())?;
    let code = suffix
        .split(|c| c == '?' || c == '#')
        .next()
        .unwrap_or_default();
    validate_pairing(base, code)
}

#[cfg(test)]
mod tests {
    use super::pairing_parts;

    #[test]
    fn parses_pairing_url() {
        let (base, code) = pairing_parts(
            "http://192.168.0.226:49374/auth/connect/abc123?source=phone",
        )
        .unwrap();
        assert_eq!(base, "http://192.168.0.226:49374");
        assert_eq!(code, "abc123");
    }

    #[test]
    fn parses_opencode_json_pairing_payload() {
        let (base, code) = pairing_parts(
            r#"{"code":"abc123","urls":["http://192.168.0.226:49374"]}"#,
        )
        .unwrap();
        assert_eq!(base, "http://192.168.0.226:49374");
        assert_eq!(code, "abc123");
    }

    #[test]
    fn rejects_other_urls() {
        assert!(pairing_parts("https://example.com/").is_err());
    }
}
