//! Aircraft photos for the HFDL card, looked up by ICAO address on
//! planespotters.net's public photo API. Each address is asked for once per
//! session on its own thread; the card shows the generic airliner until (and
//! unless) a photo arrives. The browser build never fetches.
//!
//! A photo that downloads and decodes is archived under `aircraft_photos/` in
//! the config directory — the image as served plus its credit — and read from
//! there from then on, across restarts, without going back to the network.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui;

/// A photo ready to draw, with the credit planespotters asks to be shown.
pub struct Photo {
    pub texture: egui::TextureHandle,
    pub photographer: String,
    pub link: String,
}

enum Slot {
    Pending,
    Missing,
    Ready(Photo),
}

type Fetched = (String, Option<(egui::ColorImage, String, String)>);

#[derive(Default)]
pub struct PhotoCache {
    slots: HashMap<String, Slot>,
    channel: Option<(Sender<Fetched>, Receiver<Fetched>)>,
}

impl PhotoCache {
    /// The photo for an aircraft, by ICAO address first and registration
    /// second, starting each lookup the first time it is needed. `None` while
    /// one is in flight, and for good when neither finds a photo.
    pub fn get(
        &mut self,
        ctx: &egui::Context,
        icao: Option<&str>,
        reg: Option<&str>,
    ) -> Option<&Photo> {
        let (tx, rx) = self.channel.get_or_insert_with(channel);
        while let Ok((key, result)) = rx.try_recv() {
            let slot = match result {
                Some((image, photographer, link)) => Slot::Ready(Photo {
                    texture: ctx.load_texture(
                        format!("aircraft-photo-{key}"),
                        image,
                        egui::TextureOptions::LINEAR,
                    ),
                    photographer,
                    link,
                }),
                None => Slot::Missing,
            };
            self.slots.insert(key, slot);
        }
        let keys = lookup_keys(icao, reg);
        let mut chosen = None;
        for key in keys {
            if !self.slots.contains_key(&key) {
                self.slots.insert(key.clone(), Slot::Pending);
                spawn_lookup(ctx.clone(), tx.clone(), key.clone());
            }
            if matches!(self.slots.get(&key), Some(Slot::Missing)) {
                continue;
            }
            chosen = Some(key);
            break;
        }
        match self.slots.get(&chosen?) {
            Some(Slot::Ready(photo)) => Some(photo),
            Some(Slot::Pending | Slot::Missing) | None => None,
        }
    }
}

/// The API paths to try, best first: `hex/<ICAO>`, then `reg/<registration>`.
fn lookup_keys(icao: Option<&str>, reg: Option<&str>) -> Vec<String> {
    let clean = |s: &str| s.trim().to_ascii_uppercase();
    let mut keys = Vec::new();
    if let Some(i) = icao.map(clean).filter(|s| is_icao_hex(s)) {
        keys.push(format!("hex/{i}"));
    }
    if let Some(r) = reg.map(clean).filter(|s| is_registration(s)) {
        keys.push(format!("reg/{r}"));
    }
    keys
}

/// A plausible tail number — `N160AN`, `D-AIBD`, `9V-SMA` — and nothing that
/// would need escaping in a URL.
fn is_registration(s: &str) -> bool {
    (3..=10).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && s.bytes().any(|b| b.is_ascii_alphabetic())
}

/// A 24-bit ICAO address as six hex digits — anything else (an alias, a
/// half-parsed field) is not worth a request.
fn is_icao_hex(s: &str) -> bool {
    s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn_lookup(ctx: egui::Context, tx: Sender<Fetched>, key: String) {
    std::thread::Builder::new()
        .name("aircraft-photo".into())
        .spawn(move || {
            let result = fetch(&key);
            let _ = tx.send((key, result));
            ctx.request_repaint();
        })
        .ok();
}

#[cfg(target_arch = "wasm32")]
fn spawn_lookup(_ctx: egui::Context, tx: Sender<Fetched>, key: String) {
    let _ = tx.send((key, None));
}

/// planespotters refuses a server User-Agent without a contact URL.
#[cfg(not(target_arch = "wasm32"))]
const USER_AGENT: &str = concat!(
    "sdroxide/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/dividebysandwich/sdroxide)"
);

/// Where good photos are kept between runs.
#[cfg(not(target_arch = "wasm32"))]
fn archive_dir() -> Option<std::path::PathBuf> {
    sdroxide_config::config_dir().ok().map(|d| d.join("aircraft_photos"))
}

/// The archive's file stem for a lookup key: `hex/3C6444` → `hex_3C6444`.
/// Keys are already restricted to `[A-Z0-9-]` after the prefix.
#[cfg(not(target_arch = "wasm32"))]
fn archive_stem(key: &str) -> String {
    key.replace('/', "_")
}

/// The archived photo for `key`, decoded, with its credit.
#[cfg(not(target_arch = "wasm32"))]
fn load_archived(dir: &std::path::Path, key: &str) -> Option<(egui::ColorImage, String, String)> {
    let stem = archive_stem(key);
    let meta: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join(format!("{stem}.json"))).ok()?).ok()?;
    let bytes = std::fs::read(dir.join(format!("{stem}.img"))).ok()?;
    let image = decode(&bytes)?;
    let photographer = meta.get("photographer")?.as_str()?.to_string();
    let link = meta.get("link")?.as_str()?.to_string();
    Some((image, photographer, link))
}

/// Keeps a photo that decoded. The credit is written last, through a rename,
/// so a half-written archive entry is never read back as a photo.
#[cfg(not(target_arch = "wasm32"))]
fn archive(
    dir: &std::path::Path,
    key: &str,
    bytes: &[u8],
    photographer: &str,
    link: &str,
) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let stem = archive_stem(key);
    std::fs::write(dir.join(format!("{stem}.img")), bytes)?;
    let meta = serde_json::json!({ "photographer": photographer, "link": link });
    let tmp = dir.join(format!("{stem}.json.tmp"));
    std::fs::write(&tmp, meta.to_string())?;
    std::fs::rename(tmp, dir.join(format!("{stem}.json")))
}

/// An image the card can draw, or `None` for anything that isn't one —
/// including a placeholder too small to be a real photo.
#[cfg(not(target_arch = "wasm32"))]
fn decode(bytes: &[u8]) -> Option<egui::ColorImage> {
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    if img.width() < 64 || img.height() < 32 {
        return None;
    }
    let size = [img.width() as usize, img.height() as usize];
    Some(egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()))
}

/// The largest archived photo: twice the card's 144 × 96 slot, so it stays
/// sharp on a high-DPI screen.
#[cfg(not(target_arch = "wasm32"))]
const ARCHIVE_MAX: (u32, u32) = (288, 192);

/// JPEG quality for the archive — no visible loss at the card's size.
#[cfg(not(target_arch = "wasm32"))]
const ARCHIVE_QUALITY: u8 = 80;

/// The photo as it is worth keeping: shrunk to [`ARCHIVE_MAX`] and
/// re-encoded as JPEG, or the bytes as served when that is not smaller.
#[cfg(not(target_arch = "wasm32"))]
fn compress(bytes: &[u8]) -> Vec<u8> {
    let Ok(img) = image::load_from_memory(bytes) else {
        return bytes.to_vec();
    };
    let (w, h) = ARCHIVE_MAX;
    let img = if img.width() > w || img.height() > h {
        img.resize(w, h, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    let mut out = Vec::new();
    let encoded = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, ARCHIVE_QUALITY)
        .encode_image(&img.to_rgb8());
    if encoded.is_ok() && out.len() < bytes.len() { out } else { bytes.to_vec() }
}

/// The archive first; the network, archiving what it returns, otherwise.
#[cfg(not(target_arch = "wasm32"))]
fn fetch(key: &str) -> Option<(egui::ColorImage, String, String)> {
    let dir = archive_dir();
    if let Some(hit) = dir.as_deref().and_then(|d| load_archived(d, key)) {
        return Some(hit);
    }
    let (bytes, photographer, link) = download(key)?;
    let image = decode(&bytes)?;
    if let Some(d) = &dir
        && let Err(e) = archive(d, key, &compress(&bytes), &photographer, &link)
    {
        tracing::debug!("aircraft photo not archived: {e}");
    }
    Some((image, photographer, link))
}

#[cfg(not(target_arch = "wasm32"))]
fn download(key: &str) -> Option<(Vec<u8>, String, String)> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .user_agent(USER_AGENT)
        .build()
        .into();
    let url = format!("https://api.planespotters.net/pub/photos/{key}");
    let text = agent.get(&url).call().ok()?.body_mut().read_to_string().ok()?;
    let (src, photographer, link) = parse_photo(&text)?;
    let bytes = agent
        .get(&src)
        .call()
        .ok()?
        .body_mut()
        .with_config()
        .limit(4 * 1024 * 1024)
        .read_to_vec()
        .ok()?;
    Some((bytes, photographer, link))
}

/// The first photo's image URL, photographer and page link from the API's
/// answer — `{"photos":[]}` when it has none.
#[cfg(not(target_arch = "wasm32"))]
fn parse_photo(json: &str) -> Option<(String, String, String)> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let p = v.get("photos")?.as_array()?.first()?;
    let src =
        p.pointer("/thumbnail_large/src").or_else(|| p.pointer("/thumbnail/src"))?.as_str()?;
    let link = p.get("link")?.as_str()?;
    let photographer = p.get("photographer").and_then(|v| v.as_str()).unwrap_or("unknown");
    Some((src.to_string(), photographer.to_string(), link.to_string()))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn only_six_hex_digits_are_looked_up() {
        assert!(is_icao_hex("3C6444"));
        assert!(!is_icao_hex("#12"));
        assert!(!is_icao_hex("3C644"));
        assert!(!is_icao_hex("BAW123"));
    }

    #[test]
    fn the_icao_is_tried_before_the_registration() {
        assert_eq!(lookup_keys(Some("3c6444"), Some("d-aibd")), ["hex/3C6444", "reg/D-AIBD"]);
        assert_eq!(lookup_keys(Some("#12"), Some("N160AN")), ["reg/N160AN"]);
        assert!(lookup_keys(None, Some("../x")).is_empty());
        assert!(lookup_keys(None, None).is_empty());
    }

    #[test]
    fn the_first_photo_and_its_credit_are_read() {
        let json = r#"{"photos":[{"id":"1","thumbnail":{"src":"https://t/1_t.jpg"},
            "thumbnail_large":{"src":"https://t/1_280.jpg"},
            "link":"https://www.planespotters.net/photo/1/x","photographer":"A. Spotter"}]}"#;
        let (src, by, link) = parse_photo(json).unwrap();
        assert_eq!(src, "https://t/1_280.jpg");
        assert_eq!(by, "A. Spotter");
        assert_eq!(link, "https://www.planespotters.net/photo/1/x");
        assert!(parse_photo(r#"{"photos":[]}"#).is_none());
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([10, 20, 30, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn an_archived_photo_comes_back_with_its_credit() {
        let dir = std::env::temp_dir().join(format!("sdroxide-photos-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(load_archived(&dir, "hex/3C6444").is_none());
        archive(&dir, "hex/3C6444", &png(280, 180), "A. Spotter", "https://p/1").unwrap();
        let (img, by, link) = load_archived(&dir, "hex/3C6444").expect("archived");
        assert_eq!(img.size, [280, 180]);
        assert_eq!((by.as_str(), link.as_str()), ("A. Spotter", "https://p/1"));
        assert!(load_archived(&dir, "reg/D-AIBD").is_none(), "keys don't collide");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn archived_photos_are_shrunk_and_recompressed() {
        let img = image::RgbaImage::from_fn(1024, 683, |x, y| {
            image::Rgba([(x % 256) as u8, (y % 256) as u8, ((x ^ y) % 256) as u8, 255])
        });
        let mut big = std::io::Cursor::new(Vec::new());
        img.write_to(&mut big, image::ImageFormat::Png).unwrap();
        let big = big.into_inner();
        let small = compress(&big);
        assert!(small.len() < big.len() / 4, "{} -> {} bytes", big.len(), small.len());
        let back = image::load_from_memory(&small).unwrap();
        assert_eq!(image::guess_format(&small).unwrap(), image::ImageFormat::Jpeg);
        assert!(back.width() <= ARCHIVE_MAX.0 && back.height() <= ARCHIVE_MAX.1);
        assert_eq!(back.width(), 288, "aspect kept, width-bound");
        // Already small: never grown.
        let tiny = png(100, 60);
        assert!(compress(&tiny).len() <= tiny.len());
        assert_eq!(compress(b"junk"), b"junk");
    }

    /// Point `SDROXIDE_PHOTO_SAMPLE` at a real planespotters thumbnail to see
    /// what the archive saves on it.
    #[test]
    #[ignore = "reads a real photo via SDROXIDE_PHOTO_SAMPLE"]
    fn report_real_photo_saving() {
        let raw = std::fs::read(std::env::var("SDROXIDE_PHOTO_SAMPLE").unwrap()).unwrap();
        let out = compress(&raw);
        let d = image::load_from_memory(&out).unwrap();
        println!("{} -> {} bytes, {}x{}", raw.len(), out.len(), d.width(), d.height());
    }

    #[test]
    fn placeholders_and_junk_are_not_photos() {
        assert!(decode(&png(280, 180)).is_some());
        assert!(decode(&png(16, 16)).is_none());
        assert!(decode(b"<html>not found</html>").is_none());
    }
}
