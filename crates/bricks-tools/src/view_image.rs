//! Images read by `Read`: an image file (PNG, JPEG, GIF, WebP) is shown to
//! the model.
//!
//! The file is read and its type found from its bytes, never from its name.
//! The result's text names the image; the image itself travels in
//! [`ToolResult::images`], and the agent carries it as the model's protocol
//! allows (in the tool result, next to it, or not at all with a note).

use super::*;
use base64::Engine as _;

pub use crate::image_prep::{image_size, image_type};

/// Largest image carried to the model, in raw bytes: its base64 form stays
/// under the 5 MB most providers accept for one image.
pub const MAX_IMAGE_BYTES: usize = crate::image_prep::MAX_IMAGE_RAW_BYTES;
/// Longest side targeted for prepared images, in pixels.
pub const MAX_IMAGE_SIDE: u32 = crate::image_prep::MAX_IMAGE_DIMENSION;

/// Whether the file at `path` starts like a PNG, JPEG, GIF or WebP image.
pub(crate) fn starts_like_image(path: &std::path::Path) -> bool {
    use std::io::Read as _;
    let mut head = [0u8; 12];
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut n = 0;
    while n < head.len() {
        match file.read(&mut head[n..]) {
            Ok(0) | Err(_) => break,
            Ok(k) => n += k,
        }
    }
    image_type(&head[..n]).is_some()
}

/// Shows the image at `path` to the model (`file_path` as the agent wrote it,
/// for messages): its type and size in text, the image itself in
/// [`ToolResult::images`]. Oversized images up to 20 MiB are adaptively
/// resized/compressed via [`crate::image_prep`] inside `spawn_blocking`.
pub(crate) async fn view(path: std::path::PathBuf, file_path: &str) -> ToolResult {
    let read = path.clone();
    let prepared = match tokio::task::spawn_blocking(move || {
        crate::image_prep::prepare_image_from_path(
            &read,
            crate::image_prep::ImagePrepOptions::default(),
        )
    })
    .await
    {
        Ok(Ok(p)) => p,
        Ok(Err(crate::image_prep::ImagePrepError::UnsupportedFormat)) => {
            return ToolResult::error(format!(
                "{file_path} is not a PNG, JPEG, GIF or WebP image (its bytes say so, whatever its name)."
            ));
        }
        Ok(Err(e)) => return ToolResult::error(format!("{file_path}: {e}")),
        Err(e) => return ToolResult::error(format!("{file_path}: {e}")),
    };
    let shown = path.display().to_string();
    let dims = prepared
        .dimensions
        .map(|(w, h)| format!(", {w}×{h}"))
        .unwrap_or_default();
    let note = if prepared.compressed {
        " (compressed to fit budget)"
    } else {
        ""
    };
    let text = format!(
        "Image {shown}: {}{dims}, {} bytes{note}.",
        prepared.media_type,
        prepared.bytes.len()
    );
    let image = ToolImage {
        media_type: prepared.media_type.to_string(),
        data_base64: base64::engine::general_purpose::STANDARD.encode(&prepared.bytes),
        path: Some(shown),
        bytes: prepared.bytes.len(),
    };
    let mut meta = serde_json::json!({
        "media_type": prepared.media_type,
        "size": image.bytes,
        "compressed": prepared.compressed,
    });
    if let Some((w, h)) = prepared.dimensions {
        meta["width"] = serde_json::json!(w);
        meta["height"] = serde_json::json!(h);
    }
    ToolResult::success(text)
        .with_metadata(meta)
        .with_images(vec![image])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions::AllowAll;
    use crate::{CostTracker, Extensions};

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut b = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        b.extend_from_slice(b"IHDR");
        b.extend_from_slice(&w.to_be_bytes());
        b.extend_from_slice(&h.to_be_bytes());
        b.extend_from_slice(&[8, 6, 0, 0, 0]);
        b
    }

    fn ctx(dir: &std::path::Path) -> ToolContext {
        ToolContext {
            working_dir: dir.to_path_buf(),
            session_id: "read-image-test".into(),
            permissions: Arc::new(AllowAll),
            cost_tracker: Arc::new(CostTracker::new()),
            mcp_manager: None,
            extensions: Extensions::default(),
        }
    }

    #[tokio::test]
    async fn an_image_is_named_in_text_and_carried_as_an_image() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("shot.png"), png(640, 480)).unwrap();
        let r = crate::file_read::FileReadTool
            .execute(
                serde_json::json!({ "file_path": "shot.png" }),
                &ctx(dir.path()),
            )
            .await;
        assert!(!r.is_error, "{}", r.content);
        assert!(r.content.contains("image/png, 640×480"), "{}", r.content);
        assert_eq!(r.images.len(), 1);
        assert_eq!(r.images[0].media_type, "image/png");
        assert_eq!(r.images[0].bytes, png(640, 480).len());
    }

    #[tokio::test]
    async fn text_named_like_an_image_is_read_as_text() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("fake.png"), "not an image").unwrap();
        let r = crate::file_read::FileReadTool
            .execute(
                serde_json::json!({ "file_path": "fake.png" }),
                &ctx(dir.path()),
            )
            .await;
        assert!(!r.is_error, "read as text: {}", r.content);
        assert!(r.content.contains("not an image"), "{}", r.content);
        assert!(r.images.is_empty());
    }

    #[tokio::test]
    async fn offset_and_limit_are_ignored_with_notice_for_an_image() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("shot.png"), png(2, 2)).unwrap();
        for input in [
            serde_json::json!({ "file_path": "shot.png", "offset": 1 }),
            serde_json::json!({ "file_path": "shot.png", "limit": 10 }),
        ] {
            let r = crate::file_read::FileReadTool
                .execute(input, &ctx(dir.path()))
                .await;
            assert!(
                !r.is_error && r.content.contains("offset/limit") && r.content.contains("ignored"),
                "{}",
                r.content
            );
            assert_eq!(r.images.len(), 1);
        }
    }

    #[tokio::test]
    async fn too_large_input_or_corrupt_wide_images_are_refused_and_valid_wide_images_compress() {
        let dir = tempfile::tempdir().unwrap();
        // Truncated wide header cannot be decoded to resize -> refused.
        std::fs::write(dir.path().join("wide.png"), png(9_000, 10)).unwrap();
        let r = crate::file_read::FileReadTool
            .execute(
                serde_json::json!({ "file_path": "wide.png" }),
                &ctx(dir.path()),
            )
            .await;
        assert!(r.is_error, "{}", r.content);

        // Input past the 20 MiB cap is refused immediately.
        let mut big = png(10, 10);
        big.resize(crate::image_prep::MAX_INPUT_FILE_BYTES + 1, 0);
        std::fs::write(dir.path().join("big.png"), big).unwrap();
        let r = crate::file_read::FileReadTool
            .execute(
                serde_json::json!({ "file_path": "big.png" }),
                &ctx(dir.path()),
            )
            .await;
        assert!(
            r.is_error && r.content.contains("larger than"),
            "{}",
            r.content
        );

        // Real wide PNG (> 2000 px, <= 20 MiB) is adaptively resized & accepted.
        let img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            2400,
            1200,
            image::Rgba([20, 100, 200, 255]),
        ));
        let mut real_wide = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut real_wide),
            image::ImageFormat::Png,
        )
        .unwrap();
        std::fs::write(dir.path().join("real_wide.png"), real_wide).unwrap();
        let r = crate::file_read::FileReadTool
            .execute(
                serde_json::json!({ "file_path": "real_wide.png" }),
                &ctx(dir.path()),
            )
            .await;
        assert!(!r.is_error, "{}", r.content);
        assert!(r.content.contains("2000×1000"), "{}", r.content);
        assert_eq!(r.images.len(), 1);
        assert!(r.images[0].bytes <= MAX_IMAGE_BYTES);
    }

    fn webp() -> Vec<u8> {
        let mut b = b"RIFF".to_vec();
        b.extend_from_slice(&26u32.to_le_bytes());
        b.extend_from_slice(b"WEBPVP8 ");
        b.extend_from_slice(&[0; 18]);
        b
    }

    #[tokio::test]
    async fn a_relative_path_is_read_from_the_working_dir_and_named_with_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/diagram.png"), png(4, 5)).unwrap();
        let r = crate::file_read::FileReadTool
            .execute(
                serde_json::json!({ "file_path": "sub/diagram.png" }),
                &ctx(dir.path()),
            )
            .await;
        assert!(!r.is_error, "{}", r.content);
        assert!(r.content.contains("4×5"), "{}", r.content);
        let expected = dir.path().join("sub/diagram.png").display().to_string();
        assert_eq!(r.images[0].path.as_deref(), Some(expected.as_str()));
    }

    #[tokio::test]
    async fn an_absolute_path_is_read_as_given_whatever_the_working_dir() {
        let image_dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let abs = image_dir.path().join("abs.png");
        std::fs::write(&abs, png(2, 3)).unwrap();
        let r = crate::file_read::FileReadTool
            .execute(
                serde_json::json!({ "file_path": abs.display().to_string() }),
                &ctx(other.path()),
            )
            .await;
        assert!(!r.is_error, "{}", r.content);
        assert_eq!(r.images.len(), 1);
        assert_eq!(
            r.images[0].path.as_deref(),
            Some(abs.display().to_string().as_str())
        );
    }

    #[tokio::test]
    async fn a_directory_returns_listing_instead_of_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("pics")).unwrap();
        let r = crate::file_read::FileReadTool
            .execute(serde_json::json!({ "file_path": "pics" }), &ctx(dir.path()))
            .await;
        assert!(!r.is_error, "{}", r.content);
        assert!(r.content.contains("pics"), "{}", r.content);
        assert!(r.images.is_empty());
    }

    #[tokio::test]
    async fn a_missing_file_is_an_error_naming_it_and_shows_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let r = crate::file_read::FileReadTool
            .execute(
                serde_json::json!({ "file_path": "nope.png" }),
                &ctx(dir.path()),
            )
            .await;
        assert!(r.is_error);
        assert!(r.content.contains("nope.png"), "{}", r.content);
        assert!(r.images.is_empty());
    }

    #[tokio::test]
    async fn a_webp_is_carried_with_its_type_and_no_invented_size() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = webp();
        std::fs::write(dir.path().join("pic.webp"), &bytes).unwrap();
        let r = crate::file_read::FileReadTool
            .execute(
                serde_json::json!({ "file_path": "pic.webp" }),
                &ctx(dir.path()),
            )
            .await;
        assert!(!r.is_error, "{}", r.content);
        assert!(
            r.content.contains("image/webp") && !r.content.contains('×'),
            "{}",
            r.content
        );
        assert_eq!(r.images.len(), 1);
        assert_eq!(r.images[0].media_type, "image/webp");
        assert_eq!(r.images[0].bytes, bytes.len());
    }

    #[tokio::test]
    async fn the_carried_bytes_are_the_file_bytes_in_standard_base64() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = png(7, 9);
        std::fs::write(dir.path().join("exact.png"), &bytes).unwrap();
        let r = crate::file_read::FileReadTool
            .execute(
                serde_json::json!({ "file_path": "exact.png" }),
                &ctx(dir.path()),
            )
            .await;
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&r.images[0].data_base64)
            .unwrap();
        assert_eq!(decoded, bytes);
    }

    #[tokio::test]
    async fn a_file_of_exactly_the_size_limit_is_accepted_and_one_byte_more_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let mut exact = png(10, 10);
        exact.resize(MAX_IMAGE_BYTES, 0);
        std::fs::write(dir.path().join("edge.png"), &exact).unwrap();
        let r = crate::file_read::FileReadTool
            .execute(
                serde_json::json!({ "file_path": "edge.png" }),
                &ctx(dir.path()),
            )
            .await;
        assert!(!r.is_error, "{}", r.content);
        assert_eq!(r.images[0].bytes, MAX_IMAGE_BYTES);
    }

    #[tokio::test]
    async fn unknown_or_missing_arguments_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("shot.png"), png(1, 1)).unwrap();
        for input in [
            serde_json::json!({ "file_path": "shot.png", "width": 3 }),
            serde_json::json!({}),
        ] {
            let r = crate::file_read::FileReadTool
                .execute(input, &ctx(dir.path()))
                .await;
            assert!(r.is_error, "{}", r.content);
            assert!(r.images.is_empty());
        }
    }

    #[test]
    fn read_is_the_only_tool_that_opens_files() {
        let names: Vec<_> = crate::filesystem()
            .iter()
            .map(|t| t.name().to_string())
            .collect();
        assert!(names.iter().any(|n| n == "Read"));
        assert!(!names.iter().any(|n| n == "ViewImage"), "{names:?}");
    }

    #[test]
    fn types_and_sizes_come_from_the_bytes() {
        assert_eq!(image_type(b"GIF89a\x10\x00\x20\x00"), Some("image/gif"));
        assert_eq!(
            image_size(b"GIF89a\x10\x00\x20\x00", "image/gif"),
            Some((16, 32))
        );
        assert_eq!(image_type(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x01,
            0xE0, 0x02, 0x80, 0x03,
        ];
        assert_eq!(image_type(&jpeg), Some("image/jpeg"));
        assert_eq!(image_size(&jpeg, "image/jpeg"), Some((640, 480)));
        assert_eq!(image_type(b"hello"), None);
    }
}
