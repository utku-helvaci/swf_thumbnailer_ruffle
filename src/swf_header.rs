//! A first look at the SWF header, to turn away files that aren't SWF movies,
//! and decompression bombs, before doing any real work.

/// The largest uncompressed size we are prepared to inflate. Real movies stay
/// well below it; a header that claims more is broken or hostile.
const MAX_UNCOMPRESSED_LEN: u32 = 512 * 1024 * 1024;

pub fn check(data: &[u8]) -> Result<(), String> {
    let Some((header, _)) = data.split_first_chunk::<8>() else {
        return Err("not a SWF file (too short)".to_owned());
    };
    // Uncompressed, zlib-compressed and LZMA-compressed movies respectively.
    if !matches!(&header[..3], b"FWS" | b"CWS" | b"ZWS") {
        return Err("not a SWF file (no SWF signature)".to_owned());
    }
    let uncompressed_len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    if uncompressed_len > MAX_UNCOMPRESSED_LEN {
        return Err(format!(
            "refusing to inflate a movie that claims to be {} MiB",
            uncompressed_len >> 20
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(signature: &[u8; 3], len: u32) -> Vec<u8> {
        let mut data = signature.to_vec();
        data.push(10);
        data.extend_from_slice(&len.to_le_bytes());
        data
    }

    #[test]
    fn accepts_all_three_signatures() {
        for signature in [b"FWS", b"CWS", b"ZWS"] {
            assert_eq!(check(&header(signature, 1000)), Ok(()));
        }
    }

    #[test]
    fn rejects_other_files() {
        assert!(check(b"").is_err());
        assert!(check(b"FWS").is_err());
        assert!(check(b"<!DOCTYPE html>").is_err());
        assert!(check(&header(b"GIF", 1000)).is_err());
    }

    #[test]
    fn rejects_implausible_sizes() {
        assert_eq!(check(&header(b"CWS", MAX_UNCOMPRESSED_LEN)), Ok(()));
        assert!(check(&header(b"CWS", MAX_UNCOMPRESSED_LEN + 1)).is_err());
        assert!(check(&header(b"ZWS", u32::MAX)).is_err());
    }
}
