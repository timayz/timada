//! The sample shop's pictures: none is stored, each is drawn when a page
//! asks for it. A picture's id says what it looks like (its shape and its
//! tint), so the store records it as it records an uploaded one and the
//! host answers `{media}/{400|1200}/{id}.webp` with a drawing of that
//! shape: an SVG, whatever the name says, which a browser shows by what the
//! answer declares.
//!
//! The shapes differ on purpose (tall, wide, square): a page that holds
//! with these holds with a merchant's own pictures.

use timada_core::{Picture, Rendition, RenditionFile};

/// A picture `width` by `height`, tinted `hue` (0 to 359); `n` tells apart
/// two of the same look. Its id, and what the store records of it.
pub(crate) fn drawn(hue: u16, width: u32, height: u32, n: u32) -> (String, Picture) {
    let id = format!("sample-{hue}-{width}-{height}-{n}");
    let rendition = |rendition: Rendition| {
        let (width, height) = fit(width, height, rendition.max_side());
        RenditionFile {
            width,
            height,
            // Nothing is on disk to weigh or to check: a size and a digest
            // that say so, as a record needs both.
            size: 1,
            sha256: [0; 32],
        }
    };
    let picture = Picture {
        width,
        height,
        listing: rendition(Rendition::Listing),
        page: rendition(Rendition::Page),
    };
    (id, picture)
}

/// `width` by `height` brought within `max_side`, its shape kept.
fn fit(width: u32, height: u32, max_side: u32) -> (u32, u32) {
    let longest = width.max(height).max(1);
    if longest <= max_side {
        return (width, height);
    }
    let scaled = |side: u32| (u64::from(side) * u64::from(max_side) / u64::from(longest)) as u32;
    (scaled(width).max(1), scaled(height).max(1))
}

/// The drawing of the file `{dir}/{id}.webp` asks for, as SVG: `None` for a
/// path that names no sample picture.
pub(crate) fn svg(path: &str) -> Option<String> {
    let (dir, file) = path.split_once('/')?;
    let rendition = Rendition::from_dir(dir)?;
    let id = file.strip_suffix(".webp")?;
    let mut parts = id.strip_prefix("sample-")?.split('-');
    let hue: u16 = parts.next()?.parse().ok()?;
    let width: u32 = parts.next()?.parse().ok()?;
    let height: u32 = parts.next()?.parse().ok()?;
    let n: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || hue >= 360 || width == 0 || height == 0 {
        return None;
    }
    let (w, h) = fit(width.min(4000), height.min(4000), rendition.max_side());
    // A soft ground and two shapes that move with `n`, so the pictures of a
    // gallery are told apart at a glance.
    let (cx, cy) = (w * (30 + n % 5 * 10) / 100, h * (35 + n % 3 * 10) / 100);
    let radius = w.min(h) * 22 / 100;
    let label = format!("{width} × {height}");
    let size = (w.min(h) / 12).max(10);
    Some(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" role="img" aria-label="{label}"><rect width="{w}" height="{h}" fill="hsl({hue} 35% 86%)"/><circle cx="{cx}" cy="{cy}" r="{radius}" fill="hsl({hue} 40% 72%)"/><rect x="{rx}" y="{ry}" width="{rw}" height="{rh}" rx="{rr}" fill="hsl({hue} 30% 58%)"/><text x="{tx}" y="{ty}" font-family="system-ui,sans-serif" font-size="{size}" text-anchor="middle" fill="hsl({hue} 30% 30%)">{label}</text></svg>"##,
        rx = w * 45 / 100,
        ry = h * 50 / 100,
        rw = w * 35 / 100,
        rh = h * 30 / 100,
        rr = w.min(h) * 3 / 100,
        tx = w / 2,
        ty = h * 93 / 100,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recorded_picture_is_drawn_in_both_sizes() {
        let (id, picture) = drawn(210, 1600, 2000, 3);
        assert!(picture.is_valid());
        assert_eq!((picture.listing.width, picture.listing.height), (320, 400));
        assert_eq!((picture.page.width, picture.page.height), (960, 1200));
        let listing = svg(&Picture::file(&id, Rendition::Listing)).unwrap();
        assert!(listing.contains(r#"width="320" height="400""#));
        let page = svg(&Picture::file(&id, Rendition::Page)).unwrap();
        assert!(page.contains(r#"width="960" height="1200""#));
    }

    #[test]
    fn a_path_that_names_no_sample_picture_is_none() {
        for path in [
            "400/01ARZ3NDEKTSV4RRFFQ69G5FAV.webp",
            "800/sample-1-2-3-4.webp",
            "400/sample-999-2-3-4.webp",
            "400/sample-1-0-3-4.webp",
            "400/sample-1-2-3-4-5.webp",
            "400/sample-1-2-3-4.png",
            "sample-1-2-3-4.webp",
        ] {
            assert_eq!(svg(path), None, "{path}");
        }
    }
}
