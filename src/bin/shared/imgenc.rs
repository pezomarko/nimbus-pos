//! Image → product_images encoding, shared by the import bins.
//! Mirrors `encode_jpeg()` in src/handlers/products.rs (kept in sync by hand:
//! bins cannot import from the server binary crate).

/// Composite transparency onto white and encode as JPEG, downscaled to `max`px.
pub fn encode_jpeg(img: &image::DynamicImage, max: u32) -> Result<Vec<u8>, String> {
    let resized =
        if img.width() > max || img.height() > max { img.thumbnail(max, max) } else { img.clone() };
    let rgba = resized.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut rgb = image::RgbImage::new(w, h);
    for (x, y, p) in rgba.enumerate_pixels() {
        let a = p[3] as u32;
        let blend = |c: u8| (((c as u32) * a + 255 * (255 - a)) / 255) as u8;
        rgb.put_pixel(x, y, image::Rgb([blend(p[0]), blend(p[1]), blend(p[2])]));
    }
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82)
        .encode_image(&rgb)
        .map_err(|e| format!("JPEG encode: {e}"))?;
    Ok(out)
}

/// Load a file and produce the (thumb, large) pair the app stores per product
/// (same 160/640px sizes as the upload handler).
pub fn encode_pair(path: &std::path::Path) -> Result<(Vec<u8>, Vec<u8>), String> {
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let img = image::load_from_memory(&data)
        .map_err(|e| format!("{}: not a readable image: {e}", path.display()))?;
    Ok((encode_jpeg(&img, 160)?, encode_jpeg(&img, 640)?))
}
