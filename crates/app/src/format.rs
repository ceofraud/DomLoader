//! How sizes, rates and times read on screen.

/// `900 B`, `1.5 MB`, …
pub fn format_size(bytes: u64) -> String {
    const K: f64 = 1024.0;
    let b = bytes as f64;
    if b < K {
        format!("{bytes} B")
    } else if b < K * K {
        format!("{:.1} KB", b / K)
    } else if b < K * K * K {
        format!("{:.1} MB", b / K / K)
    } else {
        format!("{:.2} GB", b / K / K / K)
    }
}

/// `9s`, `4m 12s`, `1h 02m`; empty without a rate to estimate from.
pub fn format_eta(remaining: u64, rate: f64) -> String {
    if !rate.is_finite() || rate <= 0.0 || remaining == 0 {
        return String::new();
    }
    let secs = (remaining as f64 / rate).round() as u64;
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}

/// An elapsed time, coarsely: `45s`, `3m`, `5h`, `12d`, `3mo`, `2y`.
pub fn format_age(secs: u64) -> String {
    const MIN: u64 = 60;
    const HOUR: u64 = 60 * MIN;
    const DAY: u64 = 24 * HOUR;
    match secs {
        s if s < MIN => format!("{s}s"),
        s if s < HOUR => format!("{}m", s / MIN),
        s if s < DAY => format!("{}h", s / HOUR),
        s if s < 60 * DAY => format!("{}d", s / DAY),
        s if s < 365 * DAY => format!("{}mo", s / (30 * DAY)),
        s => format!("{}y", s / (365 * DAY)),
    }
}

/// Now, in Unix seconds.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(format_size(900), "900 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_eta(100, 10.0), "10s");
        assert_eq!(format_eta(100, 0.0), "");
        assert_eq!(format_age(200), "3m");
        assert_eq!(format_age(3 * 86_400), "3d");
    }
}
