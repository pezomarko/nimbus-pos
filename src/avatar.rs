//! Operator avatars: colored initials circles. One tone per person, stored
//! on the user row, so the same coworker looks the same in the POS switch
//! strip, the operator dialog, the sidebar context and the admin roster.

/// Number of tones defined in `app.css` (`.av-0` … `.av-{TONES-1}`).
/// `users.avatar_tone` is assigned least-used-first among coworkers (see
/// `save_user` in handlers/admin.rs), so one register's roster stays distinct.
pub const TONES: i16 = 10;

/// Palette index for a stored `users.avatar_tone` value.
pub fn tone(stored: i16) -> u8 {
    stored.rem_euclid(TONES) as u8
}

/// "Ana Kovačević" → "AK"; single-word names give one letter; "" → "?".
/// First and last word only, so middle names don't crowd the circle.
pub fn initials(full: &str) -> String {
    let mut words = full.split_whitespace();
    let Some(first) = words.next() else { return "?".into() };
    let mut out: String = first.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
    if let Some(c) = words.next_back().and_then(|w| w.chars().next()) {
        out.extend(c.to_uppercase());
    }
    out
}

/// "Ana Kovačević" → "Ana K." — fits under a tile; single-word names pass through.
pub fn short_name(full: &str) -> String {
    let mut words = full.split_whitespace();
    let first = words.next().unwrap_or("?");
    match words.next_back().and_then(|w| w.chars().next()) {
        Some(c) => format!("{first} {}.", c.to_uppercase()),
        None => first.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(initials("Ana Kovačević"), "AK");
        assert_eq!(initials("ana marija kovačević"), "AK");
        assert_eq!(initials("žana"), "Ž");
        assert_eq!(initials("  "), "?");
        assert_eq!(short_name("Ana Marija Kovačević"), "Ana K.");
        assert_eq!(short_name("Ana"), "Ana");
        assert_eq!(short_name("ana šarić"), "ana Š.");
    }

    #[test]
    fn tones_cycle() {
        assert_eq!(tone(0), 0);
        assert_eq!(tone(9), 9);
        assert_eq!(tone(11), 1);
        assert_eq!(tone(-1), 9);
    }
}
