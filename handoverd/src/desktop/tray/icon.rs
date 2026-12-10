//! ARGB32 pixmap rendering for the StatusNotifierItem tray icon.

pub(super) type IconPixmapEntry = (i32, i32, Vec<u8>);

/// Renders a crisp 32x32 ARGB32 (network byte order) smartphone tray icon.
/// Uses a light foreground with a subtle dark halo so it stays legible on both
/// dark (Quickshell/Hyprland) and light panels.
pub(super) fn render_tray_icon(connected: bool, unread: bool) -> Vec<IconPixmapEntry> {
    const SIZE: usize = 32;
    let mut pixels = vec![0u8; SIZE * SIZE * 4];
    let mut put = |x: usize, y: usize, a: u8, r: u8, g: u8, b: u8| {
        if x < SIZE && y < SIZE {
            let idx = (y * SIZE + x) * 4;
            pixels[idx] = a;
            pixels[idx + 1] = r;
            pixels[idx + 2] = g;
            pixels[idx + 3] = b;
        }
    };

    // Phone silhouette centered in 32x32: x in 7..25, y in 3..29.
    let (fg_r, fg_g, fg_b) = if connected {
        (0xf0, 0xf4, 0xf8)
    } else {
        (0x9a, 0xa4, 0xb2)
    };
    let (bg_a, bg_r, bg_g, bg_b) = (0xd0, 0x16, 0x1b, 0x22);

    for y in 3..29usize {
        for x in 7..25usize {
            // Round the 4 outer corners by skipping corner pixels.
            let corner = (x == 7 || x == 24) && (y == 3 || y == 28);
            if corner {
                continue;
            }
            let border = x == 7
                || x == 8
                || x == 23
                || x == 24
                || y == 3
                || y == 4
                || y == 27
                || y == 28
                || ((x == 9 || x == 22) && (y == 5 || y == 26));
            if border {
                put(x, y, 0xff, fg_r, fg_g, fg_b);
            } else {
                put(x, y, bg_a, bg_r, bg_g, bg_b);
            }
        }
    }

    // Speaker notch at top (y = 6, x = 14..18) and home bar at bottom (y = 25, x = 13..19).
    for x in 14..18 {
        put(x, 6, 0xff, fg_r, fg_g, fg_b);
    }
    for x in 13..19 {
        put(x, 25, 0xff, fg_r, fg_g, fg_b);
    }

    // Status badge in top-right corner: accent dot for unread messages, green dot when connected.
    if unread || connected {
        let (dr, dg, db) = if unread {
            (0x38, 0xbd, 0xf8)
        } else {
            (0x4a, 0xde, 0x80)
        };
        let cx = 24i32;
        let cy = 7i32;
        for dy in -4..=4i32 {
            for dx in -4..=4i32 {
                let dist2 = dx * dx + dy * dy;
                let px = (cx + dx) as usize;
                let py = (cy + dy) as usize;
                if dist2 <= 9 {
                    put(px, py, 0xff, dr, dg, db);
                } else if dist2 <= 16 {
                    put(px, py, 0xe0, 0x16, 0x1b, 0x22);
                }
            }
        }
    }

    vec![(SIZE as i32, SIZE as i32, pixels)]
}
