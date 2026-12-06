use std::{io::Write, path::Path};

use base64::{engine::general_purpose::STANDARD, Engine};

use crate::{AdbError, Result};

pub(crate) const MAX_PREVIEW_BYTES: u64 = 16 * 1024 * 1024;
const PNG_PREFIX: &str = "data:image/png;base64,";

/// Saves a user-selected PNG destination atomically, replacing the chosen file.
/// Invalid data leaves any existing destination intact.
pub fn save_screenshot(data_url: &str, destination: &Path) -> Result<()> {
    if data_url.len() > crate::service::MAX_FRAME_BYTES {
        return Err(AdbError::new(
            "output_limit",
            "PNG preview exceeds the 24 MiB data URL limit",
        ));
    }
    let encoded = data_url
        .strip_prefix(PNG_PREFIX)
        .ok_or_else(|| AdbError::invalid("Screenshot must use a data:image/png;base64 URL"))?;
    let bytes = STANDARD
        .decode(encoded)
        .map_err(|_| AdbError::invalid("Screenshot data URL contains invalid base64"))?;
    if bytes.len() as u64 > MAX_PREVIEW_BYTES {
        return Err(AdbError::new(
            "output_limit",
            "Screenshot preview exceeds the 16 MiB PNG limit",
        ));
    }
    if destination.file_name().is_none() || destination.as_os_str().is_empty() {
        return Err(AdbError::invalid("A screenshot output file is required"));
    }
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut stage = tempfile::Builder::new()
        .prefix(".rkdevtool-screenshot-")
        .tempfile_in(parent)?;
    stage.write_all(&bytes)?;
    crate::worker::validate_png(stage.as_file_mut())?;
    stage
        .persist(destination)
        .map_err(|error| AdbError::from(error.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saving_validates_before_atomically_replacing_a_user_selected_destination() {
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("capture.png");
        std::fs::write(&destination, b"original").unwrap();
        let mut corrupt: Vec<u8> = include!("../tests/support/png.rs");
        *corrupt.last_mut().unwrap() ^= 1;
        for data in [
            "data:image/jpeg;base64,AA==".to_owned(),
            "data:image/png;base64,invalid".to_owned(),
            format!(
                "{PNG_PREFIX}{}",
                STANDARD.encode([137, 80, 78, 71, 13, 10, 26, 10])
            ),
            format!("{PNG_PREFIX}{}", STANDARD.encode(corrupt)),
        ] {
            assert!(save_screenshot(&data, &destination).is_err());
            assert_eq!(std::fs::read(&destination).unwrap(), b"original");
            assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
        }
        let png: Vec<u8> = include!("../tests/support/png.rs");
        save_screenshot(
            &format!("{PNG_PREFIX}{}", STANDARD.encode(&png)),
            &destination,
        )
        .unwrap();
        assert_eq!(std::fs::read(destination).unwrap(), png);
    }
}
