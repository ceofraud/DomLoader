//! The bits of the IRC protocol DomLoader reads: the message grammar
//! (RFC 2812 §2.3.1), CTCP framing and mIRC formatting codes.
//!
//! ```bnf
//! message  =  [ "@" tags SPACE ] [ ":" prefix SPACE ] command [ params ] crlf
//! prefix   =  servername / ( nickname [ [ "!" user ] "@" host ] )
//! command  =  1*letter / 3digit
//! params   =  *14( SPACE middle ) [ SPACE ":" trailing ]
//! ```

/// A parsed IRC message.
#[derive(Debug, Clone, Default)]
pub struct IrcMessage {
    /// The optional `:prefix` part (server name or `nick!user@host`).
    pub prefix: Option<String>,
    /// The command: either a name like `NICK` or a 3-digit numeric like `001`.
    pub command: String,
    /// The parameter list. The trailing `:...` parameter, if present, is the
    /// last element and may contain spaces.
    pub params: Vec<String>,
}

impl IrcMessage {
    /// Parse a single IRC message line (with or without a trailing CRLF).
    pub fn parse(line: &str) -> Option<IrcMessage> {
        let line = line.trim_end_matches(['\r', '\n']);
        let mut rest = line;

        // optional IRCv3 "@tags ", skipped: nothing here reads them
        if let Some(stripped) = rest.strip_prefix('@') {
            let idx = stripped.find(' ')?; // no message after tags: malformed
            rest = stripped[idx + 1..].trim_start_matches(' ');
        }

        // optional ":prefix "
        let mut prefix = None;
        if let Some(stripped) = rest.strip_prefix(':') {
            match stripped.find(' ') {
                Some(idx) => {
                    prefix = Some(stripped[..idx].to_string());
                    rest = stripped[idx + 1..].trim_start_matches(' ');
                }
                // prefix with no command
                None => {
                    return None;
                }
            }
        }

        let (command, param_rest) = match rest.find(' ') {
            Some(idx) => (&rest[..idx], &rest[idx + 1..]),
            None => (rest, ""),
        };
        if command.is_empty() {
            return None;
        }

        let mut params = Vec::new();
        let mut cur = param_rest;
        loop {
            // RFC 2812 separates parameters by one space, but a doubled
            // space must not produce an empty middle parameter: a kick
            // written with two spaces before the nick would kick ""
            cur = cur.trim_start_matches(' ');
            if cur.is_empty() {
                break;
            }
            if let Some(trailing) = cur.strip_prefix(':') {
                params.push(trailing.to_string());
                break;
            }
            match cur.find(' ') {
                Some(idx) => {
                    params.push(cur[..idx].to_string());
                    cur = &cur[idx + 1..];
                }
                None => {
                    params.push(cur.to_string());
                    break;
                }
            }
        }

        Some(IrcMessage {
            prefix,
            command: command.to_string(),
            params,
        })
    }
}

/// A line off the wire as text: UTF-8 if it is that, or else Windows-1252,
/// which mIRC and many older bots and servers still send. Decoding those
/// as UTF-8 would turn every accented letter (in a topic, a bot's reply, a
/// filename) into a replacement character.
pub fn decode_line(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| cp1252(b)).collect(),
    }
}

/// One Windows-1252 byte as a char: Latin-1, except for the printable
/// characters it puts in 0x80-0x9F. The five bytes it leaves undefined map
/// to the C1 controls Latin-1 has there.
fn cp1252(b: u8) -> char {
    const HIGH: [char; 32] = [
        '\u{20AC}', '\u{81}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{8D}',
        '\u{017D}', '\u{8F}', '\u{90}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}',
        '\u{2013}', '\u{2014}', '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}',
        '\u{9D}', '\u{017E}', '\u{0178}',
    ];
    match b {
        0x80..=0x9F => HIGH[usize::from(b - 0x80)],
        _ => char::from(b),
    }
}

/// If `text` is CTCP-framed (`\x01COMMAND args\x01`), return the command
/// and its (trimmed) arguments. The closing `\x01` is optional: some
/// clients leave it off, and the message is still CTCP, not chat text.
pub fn parse_ctcp(text: &str) -> Option<(&str, &str)> {
    let inner = text.trim().strip_prefix('\u{1}')?;
    let inner = inner.strip_suffix('\u{1}').unwrap_or(inner);
    let (command, args) = match inner.find(' ') {
        Some(i) => (&inner[..i], inner[i + 1..].trim()),
        None => (inner, ""),
    };
    (!command.is_empty()).then_some((command, args))
}

/// Remove mIRC formatting codes (bold, color, italic, underline, reverse,
/// reset), keeping only the visible text.
pub fn strip_mirc_codes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{2}' | '\u{1d}' | '\u{1f}' | '\u{16}' | '\u{0f}' | '\u{11}' | '\u{1e}' => {}
            '\u{4}' => skip_hex_color(&mut chars),
            '\u{3}' => {
                let had_fg = skip_color_number(&mut chars);
                if continues_with_bg(&chars, had_fg) {
                    chars.next();
                    skip_color_number(&mut chars);
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// Skip the up to two digits of a `\x03` color number; whether there were any.
fn skip_color_number(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> bool {
    let mut skipped = 0;
    while skipped < 2 && chars.next_if(char::is_ascii_digit).is_some() {
        skipped += 1;
    }
    skipped > 0
}

/// Skip the arguments of a `\x04` hex color code (`RRGGBB[,RRGGBB]`). A
/// `\x04` without six hex digits is a bare reset and has none.
fn skip_hex_color(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    fn hex6(chars: &std::iter::Peekable<std::str::Chars<'_>>, skip: usize) -> bool {
        let mut ahead = chars.clone().skip(skip);
        (0..6).all(|_| ahead.next().is_some_and(|c| c.is_ascii_hexdigit()))
    }
    if !hex6(chars, 0) {
        return;
    }
    chars.by_ref().take(6).for_each(drop);
    let mut ahead = chars.clone();
    if ahead.next() == Some(',') && hex6(chars, 1) {
        chars.by_ref().take(7).for_each(drop);
    }
}

/// Whether a `\x03` color code goes on to a `,<bg>` part: only after a
/// foreground, and only when a digit follows the comma. Otherwise the comma
/// is ordinary text — `"\x0304red\x03, blue"` keeps its comma.
fn continues_with_bg(chars: &std::iter::Peekable<std::str::Chars<'_>>, had_fg: bool) -> bool {
    let mut ahead = chars.clone();
    had_fg && ahead.next() == Some(',') && ahead.next().is_some_and(|d| d.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_decode_as_utf8_or_else_windows_1252() {
        assert_eq!(
            decode_line("caf\u{e9} \u{2014} ok".as_bytes()),
            "caf\u{e9} \u{2014} ok"
        );
        // the same in Windows-1252: é is 0xE9, the dash 0x97, € 0x80
        assert_eq!(
            decode_line(b"caf\xe9 \x97 \x80"),
            "caf\u{e9} \u{2014} \u{20ac}"
        );
    }

    #[test]
    fn repeated_spaces_make_no_empty_parameters() {
        let m = IrcMessage::parse(":op!o@h KICK #c  bob :bye\r\n").unwrap();
        assert_eq!(m.params, vec!["#c", "bob", "bye"]);
        let m = IrcMessage::parse("PRIVMSG  #c   :two  spaces kept\r\n").unwrap();
        assert_eq!(m.params, vec!["#c", "two  spaces kept"]);
        let m = IrcMessage::parse("PING x \r\n").unwrap();
        assert_eq!(m.params, vec!["x"]);
    }

    #[test]
    fn an_empty_trailing_parameter_is_kept() {
        let m = IrcMessage::parse("TOPIC #c :\r\n").unwrap();
        assert_eq!(m.params, vec!["#c", ""]);
        let m = IrcMessage::parse(":a!b@c CMD x :").unwrap();
        assert_eq!(m.params, vec!["x", ""]);
    }

    #[test]
    fn parses_prefix_command_and_trailing() {
        let m = IrcMessage::parse(":WiZ!jto@tolsun.oulu.fi PRIVMSG #chan :Hello, world!").unwrap();
        assert_eq!(m.prefix.as_deref(), Some("WiZ!jto@tolsun.oulu.fi"));
        assert_eq!(m.command, "PRIVMSG");
        assert_eq!(m.params, vec!["#chan", "Hello, world!"]);
        let m = IrcMessage::parse("PING").unwrap();
        assert_eq!(m.command, "PING");
        assert!(m.params.is_empty());
        assert!(m.prefix.is_none());
    }

    #[test]
    fn malformed_or_empty_lines_return_none() {
        assert!(IrcMessage::parse("").is_none());
        assert!(IrcMessage::parse(":prefix-only").is_none());
        assert!(IrcMessage::parse("   ").is_none());
        assert!(IrcMessage::parse("@only=tags").is_none());
    }

    #[test]
    fn a_tag_block_is_skipped() {
        let m = IrcMessage::parse(
            "@time=2026-08-30T12:34:56.789Z;msgid=x  :nick!u@h PRIVMSG #chan :hi",
        )
        .unwrap();
        assert_eq!(m.prefix.as_deref(), Some("nick!u@h"));
        assert_eq!(m.command, "PRIVMSG");
        assert_eq!(m.params, vec!["#chan", "hi"]);
        let m = IrcMessage::parse("@aaa=bbb PING :token").unwrap();
        assert!(m.prefix.is_none());
        assert_eq!(m.command, "PING");
    }

    #[test]
    fn reads_a_dcc_send_offer() {
        assert_eq!(
            parse_ctcp("\u{1}DCC SEND file.mkv 3232235777 5000 1024\u{1}"),
            Some(("DCC", "SEND file.mkv 3232235777 5000 1024"))
        );
    }

    #[test]
    fn the_closing_ctcp_delimiter_is_optional() {
        assert_eq!(parse_ctcp("\u{1}VERSION"), Some(("VERSION", "")));
        assert_eq!(parse_ctcp("\u{1}PING 123 \u{1}"), Some(("PING", "123")));
    }

    #[test]
    fn plain_or_empty_text_is_not_ctcp() {
        assert_eq!(parse_ctcp("DCC SEND x 1 2 3"), None);
        assert_eq!(parse_ctcp("\u{1}\u{1}"), None);
        assert_eq!(parse_ctcp(""), None);
    }

    #[test]
    fn strips_toggles_and_colors() {
        assert_eq!(
            strip_mirc_codes("\u{2}** \u{3}04,01Queue\u{f} full \u{1f}try\u{1d} later"),
            "** Queue full try later"
        );
        assert_eq!(strip_mirc_codes("\u{4}ff0000,00ff00hex\u{4}"), "hex");
    }

    #[test]
    fn a_comma_after_a_color_is_kept_unless_a_background_follows() {
        assert_eq!(strip_mirc_codes("\u{3}04red\u{3}, blue"), "red, blue");
        assert_eq!(strip_mirc_codes("\u{3},5x"), ",5x");
        assert_eq!(strip_mirc_codes("\u{3}4,5x"), "x");
    }

    #[test]
    fn digits_after_a_two_digit_color_are_text() {
        assert_eq!(strip_mirc_codes("\u{3}04123 packs"), "123 packs");
    }
}
