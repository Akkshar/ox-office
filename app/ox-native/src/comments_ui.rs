//! The comments pane: balloons beside the pages, plus the author name and timestamp for new
//! comments.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use ox_display::{Canvas, GlyphCache};
use ox_fonts::FontDb;

use crate::toolbar::UiFonts;

pub const PANE_DIP: f32 = 260.0;
const TEXT_PT: f32 = 12.0;
pub const RANGE_COLOR: u32 = 0xf4b183;

/// One comment drawn in the pane (device pixels).
pub struct Balloon {
    pub id: i64,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Screen y of the anchor, for the connector.
    pub anchor_y: f32,
    pub author: String,
    pub when: String,
    pub lines: Vec<String>,
    pub active: bool,
}

/// Greedy word wrap of `text` (with `\n` paragraph breaks) to `width`.
pub fn wrap(measure: impl Fn(&str) -> f32, text: &str, width: f32) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        for word in para.split_whitespace() {
            let candidate = if line.is_empty() {
                word.to_owned()
            } else {
                format!("{line} {word}")
            };
            if measure(&candidate) <= width || line.is_empty() {
                line = candidate;
            } else {
                out.push(std::mem::replace(&mut line, word.to_owned()));
            }
        }
        out.push(line);
    }
    out
}

pub fn text_size(scale: f32) -> f32 {
    TEXT_PT * scale
}

pub fn line_height(scale: f32) -> f32 {
    text_size(scale) * 1.35
}

/// Height of a balloon with `lines` lines of text.
pub fn balloon_height(lines: usize, scale: f32) -> f32 {
    (10.0 + 18.0 + 6.0) * scale + lines as f32 * line_height(scale)
}

/// "2026-10-14T12:00:00Z" -> "14 Oct 2026".
pub fn short_date(iso: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut p = iso.get(..10).unwrap_or("").split('-');
    match (
        p.next(),
        p.next().and_then(|m| m.parse::<usize>().ok()),
        p.next(),
    ) {
        (Some(y), Some(m @ 1..=12), Some(d)) => {
            format!("{} {} {y}", d.trim_start_matches('0'), MONTHS[m - 1])
        }
        _ => String::new(),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw(
    c: &mut Canvas<'_>,
    db: &FontDb,
    glyphs: &mut GlyphCache,
    ui: &UiFonts,
    x: f32,
    top: f32,
    w: f32,
    h: f32,
    balloons: &[Balloon],
    scale: f32,
) {
    c.fill_rect(x, top, w, h, 0xf3f3f3);
    c.fill_rect(x, top, 1.0, h, 0xd6d6d6);
    let size = text_size(scale);
    for b in balloons {
        // Connector from the page edge to the balloon.
        c.fill_rect(
            x - 14.0 * scale,
            b.anchor_y,
            14.0 * scale + 8.0 * scale,
            1.0,
            RANGE_COLOR,
        );
        if (b.y - b.anchor_y).abs() > 1.0 {
            let (y0, y1) = (b.anchor_y.min(b.y + 10.0), b.anchor_y.max(b.y + 10.0));
            c.fill_rect(x + 8.0 * scale, y0, 1.0, y1 - y0, RANGE_COLOR);
        }
        c.fill_rect(b.x, b.y, b.w, b.h, 0xffffff);
        c.outline(
            b.x,
            b.y,
            b.w,
            b.h,
            if b.active { 0xc55a11 } else { 0xd0d0d0 },
        );
        c.fill_rect(b.x, b.y, 3.0 * scale, b.h, RANGE_COLOR);
        let tx = b.x + 10.0 * scale;
        let mut base = b.y + 8.0 * scale + size;
        ui.bold
            .draw(c, db, glyphs, &b.author, tx, base, size, 0x202020);
        let aw = ui.bold.measure(&b.author, size);
        ui.regular.draw(
            c,
            db,
            glyphs,
            &b.when,
            tx + aw + 8.0 * scale,
            base,
            size * 0.85,
            0x808080,
        );
        base += 6.0 * scale;
        for line in &b.lines {
            base += line_height(scale);
            ui.regular
                .draw(c, db, glyphs, line, tx, base, size, 0x303030);
        }
    }
}

/// The Office user name (as Word records comment authors), else the Windows user name.
pub fn author() -> &'static (String, String) {
    static AUTHOR: OnceLock<(String, String)> = OnceLock::new();
    AUTHOR.get_or_init(|| {
        let office = std::process::Command::new("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Office\Common\UserInfo",
                "/v",
                "UserName",
            ])
            .output()
            .ok()
            .and_then(|o| {
                let s = String::from_utf8_lossy(&o.stdout).into_owned();
                s.lines()
                    .find(|l| l.contains("REG_SZ"))
                    .and_then(|l| l.split("REG_SZ").nth(1))
                    .map(|v| v.trim().to_owned())
            })
            .filter(|n| !n.is_empty());
        let name = office
            .or_else(|| std::env::var("USERNAME").ok())
            .unwrap_or_else(|| "Author".to_owned());
        let initials: String = name
            .split_whitespace()
            .filter_map(|w| w.chars().next())
            .flat_map(char::to_uppercase)
            .collect();
        (name, initials)
    })
}

/// The current UTC time as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn now_iso() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_and_formats() {
        let lines = wrap(|s| s.len() as f32, "aa bb cc\ndd", 5.0);
        assert_eq!(lines, ["aa bb", "cc", "dd"]);
        assert_eq!(short_date("2026-10-04T12:00:00Z"), "4 Oct 2026");
        let now = now_iso();
        assert_eq!(now.len(), 20);
        assert!(now.starts_with("20"));
    }
}
