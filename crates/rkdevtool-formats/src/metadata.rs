//! Bounded, byte-only metadata fallbacks preserved from the desktop reader.

pub(crate) fn scan_loader_version(data: &[u8]) -> Option<String> {
    if let Some(header) = data
        .first_chunk()
        .and_then(rkdevtool_rockfile::boot::RkBootHeader::from_bytes)
    {
        let version = header.version as u16;
        if version != 0 {
            return Some(format!("{}.{:02}", version >> 8, version & 0xff));
        }
    }
    let sample = &data[..data.len().min(256 * 1024)];
    let text = String::from_utf8_lossy(sample);
    for token in text.split(|c: char| !c.is_ascii_graphic()) {
        let candidate = token.strip_prefix(['v', 'V']).unwrap_or(token);
        let parts: Vec<_> = candidate.split('.').collect();
        if (2..=3).contains(&parts.len())
            && candidate.len() <= 12
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
        {
            return Some(candidate.to_string());
        }
    }
    for token in text.split(|c: char| !c.is_ascii_graphic()) {
        if (5..=12).contains(&token.len()) && token.chars().all(|c| c.is_ascii_digit()) {
            return Some(token.to_string());
        }
    }
    if let Some(version) = data.get(0x1e..0x20) {
        if version[0] > 0 && version[0] < 20 && version[1] < 100 {
            return Some(format!("{}.{:02}", version[0], version[1]));
        }
    }
    None
}

pub(crate) fn detect_chip(data: &[u8]) -> Option<String> {
    const CHIPS: &[&str] = &[
        "RK3588", "RK3576", "RK3568", "RK3566", "RK3562", "RK3506", "RK3399", "RK3326", "RV1109",
        "RV1106", "RV1126", "RV1103", "PX30",
    ];
    let text =
        String::from_utf8_lossy(&data[..data.len().min(4 * 1024 * 1024)]).to_ascii_uppercase();
    CHIPS
        .iter()
        .find(|chip| text.contains(**chip))
        .map(|chip| (*chip).to_string())
}

pub(crate) fn rkfw_version(header: &[u8]) -> String {
    let version = format!(
        "{}.{}.{}",
        header[9],
        header[8],
        u16::from_le_bytes([header[6], header[7]])
    );
    if version != "0.0.0" {
        return version;
    }
    let year = u16::from_le_bytes([header[0x0e], header[0x0f]]);
    format!("{year}.{:02}.{:02}", header[0x10], header[0x11])
}

pub(crate) fn rkfw_chip(code: u8, empty_identity: bool) -> String {
    match code {
        0x19 => "RV1109/RV1126".into(),
        0x30 => "PX30/RK3326".into(),
        0x32 => "RK3562".into(),
        0x33 => "RK3399/RK3399Pro".into(),
        0x35 => "RK3588/RK3588S".into(),
        0x36 if empty_identity => "RV1106".into(),
        0x36 => "RK3326".into(),
        0x38 => "RK3566/RK3568".into(),
        0x39 => "RK3528".into(),
        0x41 => "RK3368".into(),
        0x48 => "RK3308".into(),
        0x50 => "RK29xx".into(),
        0x51 => "RV1108".into(),
        0x60 => "RK30xx/RK3066".into(),
        0x70 => "RK31xx/RK3188".into(),
        0x80 => "RK32xx/RK3288".into(),
        other => format!("Unknown (0x{other:02x})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loader_versions_keep_text_build_and_binary_fallbacks() {
        assert_eq!(scan_loader_version(b"Loader\0v1.64\0"), Some("1.64".into()));
        assert_eq!(scan_loader_version(b"Loader\0"), None);
        assert_eq!(
            scan_loader_version(b"build\x0020260707\0"),
            Some("20260707".into())
        );
        let mut boot = [0; 32];
        boot[30] = 1;
        boot[31] = 64;
        assert_eq!(scan_loader_version(&boot), Some("1.64".into()));
    }
    #[test]
    fn version_date_and_rv1106_fallbacks_remain_available() {
        let mut header = [0; 0x29];
        header[0x0e..0x10].copy_from_slice(&2026u16.to_le_bytes());
        header[0x10] = 7;
        header[0x11] = 8;
        assert_eq!(rkfw_version(&header), "2026.07.08");
        assert_eq!(rkfw_chip(0x36, true), "RV1106");
        assert_eq!(detect_chip(b"rk3506b_ddr_750MHz"), Some("RK3506".into()));
    }
}
