//! `PK10` screen for embedded SPICE text and subcircuit port counting (`P1.2`).
//!
//! Embedded text is what a document or command stores: a deck already extracted and flattened by
//! `omnia-parts` (`PD3`). It is therefore held to the stored form, and any deviation is refused:
//!
//! - no byte-order mark anywhere (extraction drops the leading one), no carriage return (CRLF
//!   became LF at extraction; a lone CR is a line break to some simulators and would let a
//!   directive hide from this line-oriented screen) and no NUL byte;
//! - no `PK10` directive (`.control`, `.endc`, `shell`, `system`, `osdi`, `pre_osdi`,
//!   `codemodel`, `.csdf`) as the first token of a line;
//! - no `.include`, `.inc`, `.lib` or `.endl` at all: an embedded deck has no external file
//!   references (`PINV9`).
//!
//! Directive tokens are compared ASCII case-insensitively with any leading dots ignored. A
//! token that starts with a dot is also refused when it merely *starts with* one of these
//! names (`.controlx`, `.libsave`), because simulators commonly match dot-directives by
//! prefix. The first token after the `+` of a continuation line is checked only when it is
//! written with a dot: a bare `+ SYSTEM` continues the previous line (a port, node or model
//! type of that name) and starts nothing. Over-refusal of a bare first token, such as an
//! element named `SHELL`, is accepted: the screen is hostile by default (`P0.3` gap 9).

use std::fmt;

/// `PK10` directive names, without their leading dot, lowercase.
const FORBIDDEN: [&str; 8] = [
    "control",
    "endc",
    "csdf",
    "shell",
    "system",
    "osdi",
    "pre_osdi",
    "codemodel",
];

/// File-reference directives, without their leading dot, lowercase. Embedded text may not
/// carry any of them (`PK10`, embedded rules).
const INCLUDES: [&str; 4] = ["include", "inc", "lib", "endl"];

/// Why embedded SPICE text was refused. Lines are 1-based physical lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScreenError {
    /// A U+FEFF byte-order mark; stored text never carries one (`PD3`).
    ByteOrderMark { line: usize },
    /// A carriage return; stored text uses LF line endings only (`PD3`).
    CarriageReturn { line: usize },
    /// A NUL byte.
    Nul { line: usize },
    /// A `PK10` forbidden directive.
    Forbidden { line: usize, directive: String },
    /// An `.include`/`.inc`/`.lib`/`.endl` directive, which embedded text may not carry.
    Include { line: usize, directive: String },
}

impl ScreenError {
    /// The 1-based physical line the refusal points at.
    pub fn line(&self) -> usize {
        match self {
            ScreenError::ByteOrderMark { line }
            | ScreenError::CarriageReturn { line }
            | ScreenError::Nul { line }
            | ScreenError::Forbidden { line, .. }
            | ScreenError::Include { line, .. } => *line,
        }
    }
}

impl fmt::Display for ScreenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScreenError::ByteOrderMark { line } => {
                write!(f, "line {line}: byte-order mark in embedded SPICE text")
            }
            ScreenError::CarriageReturn { line } => {
                write!(f, "line {line}: carriage return in embedded SPICE text")
            }
            ScreenError::Nul { line } => write!(f, "line {line}: NUL byte in embedded SPICE text"),
            ScreenError::Forbidden { line, directive } => {
                write!(f, "line {line}: forbidden SPICE directive `{directive}`")
            }
            ScreenError::Include { line, directive } => write!(
                f,
                "line {line}: `{directive}` is not allowed in embedded SPICE text"
            ),
        }
    }
}

impl std::error::Error for ScreenError {}

/// Internal workspace fast-path helper for `omnia-parts`: SWAR scan for `\r`, `\0` or UTF-8 BOM
/// lead byte (`0xEF`), checking 32 bytes per iteration. External callers should use
/// [`screen_embedded`] or [`screen_embedded_line`].
#[doc(hidden)]
#[inline]
pub fn has_ctrl_bytes(bytes: &[u8]) -> bool {
    const LO: u64 = 0x0101_0101_0101_0101;
    const HI: u64 = 0x8080_8080_8080_8080;
    const CR: u64 = 0x0D0D_0D0D_0D0D_0D0D;
    const EF: u64 = 0xEFEF_EFEF_EFEF_EFEF;
    #[inline]
    fn has_zero(x: u64) -> u64 {
        x.wrapping_sub(LO) & !x & HI
    }
    let (chunks, rem) = bytes.as_chunks::<32>();
    for chunk in chunks {
        let mut acc = 0u64;
        for word in chunk.as_chunks::<8>().0 {
            let w = u64::from_ne_bytes(*word);
            acc |= has_zero(w) | has_zero(w ^ CR) | has_zero(w ^ EF);
        }
        if acc != 0 {
            return true;
        }
    }
    rem.iter().any(|&b| b == b'\r' || b == 0 || b == 0xEF)
}

/// Internal workspace fast-path helper for `omnia-parts`: fast ASCII prefix check proving a token
/// cannot match `FORBIDDEN` or `INCLUDES` (exact or dotted prefix). Returns `true` only when
/// guaranteed safe; `false` falls through to the full parser/matcher.
#[doc(hidden)]
#[inline]
pub fn ascii_prefix_definitely_safe(b: &[u8]) -> bool {
    let Some(&b0) = b.first() else {
        return true;
    };
    if b0 == b'*' {
        return true;
    }
    if !b0.is_ascii_graphic() || matches!(b0, b'+' | b';' | b'$' | b'/' | b'"') {
        return false;
    }
    let rest = if b0 == b'.' {
        let mut i = 1;
        while i < b.len() && b[i] == b'.' {
            i += 1;
        }
        &b[i..]
    } else {
        b
    };
    let Some(&c0) = rest.first() else {
        return true;
    };
    if !c0.is_ascii_graphic() || matches!(c0, b';' | b'"') {
        return false;
    }
    let c0 = c0.to_ascii_lowercase();
    let second_ok = |allowed: &[u8]| -> bool {
        let Some(&c1) = rest.get(1) else {
            return true;
        };
        if !c1.is_ascii_graphic() || matches!(c1, b';' | b'"') {
            return false;
        }
        !allowed.contains(&c1.to_ascii_lowercase())
    };
    match c0 {
        b'c' => second_ok(b"os"),
        b'e' => {
            if second_ok(b"n") {
                return true;
            }
            rest.len() >= 4
                && rest[1].eq_ignore_ascii_case(&b'n')
                && rest[2].eq_ignore_ascii_case(&b'd')
                && rest[3].is_ascii_graphic()
                && !matches!(rest[3], b';' | b'"')
                && !matches!(rest[3].to_ascii_lowercase(), b'c' | b'l')
        }
        b'i' => second_ok(b"n"),
        b'l' => second_ok(b"i"),
        b'o' => second_ok(b"s"),
        b'p' => second_ok(b"r"),
        b's' => second_ok(b"hy"),
        _ => true,
    }
}

/// Internal workspace fast-path helper for `omnia-parts`: screens one physical line under the
/// `PK10` embedded rules (`PD10`, `PINV9`).
///
/// `line` is the 1-based physical line number reported in any [`ScreenError`]. When `check_ctrl`
/// is `false`, the caller must already have verified `raw` contains no `\u{feff}`, `\r` or `\0`
/// via [`has_ctrl_bytes`]. External callers should use [`screen_embedded_line`] instead.
#[doc(hidden)]
#[inline]
pub fn screen_embedded_line_checked(
    line: usize,
    raw: &str,
    check_ctrl: bool,
) -> Result<(), ScreenError> {
    if check_ctrl && has_ctrl_bytes(raw.as_bytes()) {
        if raw.contains('\u{feff}') {
            return Err(ScreenError::ByteOrderMark { line });
        }
        if raw.contains('\r') {
            return Err(ScreenError::CarriageReturn { line });
        }
        if raw.contains('\0') {
            return Err(ScreenError::Nul { line });
        }
    }
    if ascii_prefix_definitely_safe(raw.as_bytes()) {
        return Ok(());
    }
    let Some((first, continuation)) = screened_token(raw) else {
        return Ok(());
    };
    if continuation && !first.starts_with('.') {
        return Ok(());
    }
    if is_directive(first, &FORBIDDEN) {
        return Err(ScreenError::Forbidden {
            line,
            directive: first.to_owned(),
        });
    }
    if is_directive(first, &INCLUDES) {
        return Err(ScreenError::Include {
            line,
            directive: first.to_owned(),
        });
    }
    Ok(())
}

/// Screens one physical line under the `PK10` embedded rules (`PD10`, `PINV9`).
pub fn screen_embedded_line(line: usize, raw: &str) -> Result<(), ScreenError> {
    screen_embedded_line_checked(line, raw, true)
}

/// Screens embedded SPICE text under the `PK10` embedded rules (`PD10`, `PINV9`).
pub fn screen_embedded(spice: &str) -> Result<(), ScreenError> {
    let check_ctrl = has_ctrl_bytes(spice.as_bytes());
    for (i, raw) in spice.split('\n').enumerate() {
        screen_embedded_line_checked(i + 1, raw, check_ctrl)?;
    }
    Ok(())
}

/// The token the screen checks on one physical line, and whether the line is a continuation:
/// the first token of a normal line, or the first token after the `+` of a continuation line.
/// Comment (`*`) and blank lines have none. Tokens split on any Unicode whitespace, so
/// `shell\u{a0}x` still yields `shell`.
fn screened_token(raw: &str) -> Option<(&str, bool)> {
    let t = raw.trim_start();
    if t.starts_with('*') {
        return None;
    }
    let (body, continuation) = match t.strip_prefix('+') {
        Some(body) => (body, true),
        None => (t, false),
    };
    let b = body.as_bytes();
    if let Some(&first) = b.first()
        && first.is_ascii_graphic()
        && !matches!(first, b';' | b'$' | b'/' | b'"')
    {
        let mut i = 1;
        while i < b.len() {
            let c = b[i];
            if c.is_ascii_whitespace() || c == b';' {
                return Some((&body[..i], continuation));
            }
            if c == b'"' || !c.is_ascii_graphic() {
                break;
            }
            i += 1;
        }
        if i == b.len() {
            return Some((body, continuation));
        }
    }
    code_part(body)
        .split(char::is_whitespace)
        .find(|s| !s.is_empty())
        .map(|token| (token, continuation))
}

/// Whether `token` names one of `names`: exact after dropping leading dots, or, for a token
/// written with a leading dot, a prefix match.
fn is_directive(token: &str, names: &[&str]) -> bool {
    let bare = token.trim_start_matches('.');
    let Some(&first) = bare.as_bytes().first() else {
        return false;
    };
    let first = first.to_ascii_lowercase();
    let dotted = bare.len() != token.len();
    names.iter().any(|name| {
        name.as_bytes()[0] == first
            && (bare.eq_ignore_ascii_case(name)
                || (dotted
                    && bare.len() > name.len()
                    && bare.is_char_boundary(name.len())
                    && bare[..name.len()].eq_ignore_ascii_case(name)))
    })
}

/// Cuts an inline comment: `;` anywhere, `$` or `//` after whitespace (or at the start), with
/// quoted text skipped (`P0.3` gap 6).
fn code_part(s: &str) -> &str {
    let b = s.as_bytes();
    let mut in_quote = false;
    for i in 0..b.len() {
        let c = b[i];
        if c == b'"' {
            in_quote = !in_quote;
            continue;
        }
        if in_quote {
            continue;
        }
        let prev_ws = i == 0 || b[i - 1].is_ascii_whitespace();
        match c {
            b';' => return &s[..i],
            b'$' if prev_ws && (i + 1 == b.len() || b[i + 1].is_ascii_whitespace()) => {
                return &s[..i];
            }
            b'/' if prev_ws && b.get(i + 1) == Some(&b'/') => return &s[..i],
            _ => {}
        }
    }
    s
}

/// Whitespace tokens with `a = b`, `a= b` and `a =b` merged into `a=b` (`P0.3` gap 5).
fn tokens(code: &str) -> Vec<String> {
    let raw: Vec<&str> = code.split_ascii_whitespace().collect();
    let mut out: Vec<String> = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let t = raw[i];
        if t == "=" && !out.is_empty() && i + 1 < raw.len() {
            let last = out.pop().unwrap_or_default();
            out.push(format!("{last}={}", raw[i + 1]));
            i += 2;
        } else if t.ends_with('=') && t.len() > 1 && i + 1 < raw.len() {
            out.push(format!("{t}{}", raw[i + 1]));
            i += 2;
        } else if t.starts_with('=') && t.len() > 1 && !out.is_empty() {
            let last = out.pop().unwrap_or_default();
            out.push(format!("{last}{t}"));
            i += 1;
        } else {
            out.push(t.to_owned());
            i += 1;
        }
    }
    out
}

/// The number of ports of the top-level `.subckt` named `entry` (ASCII case-insensitive), or
/// `None` if there is none. The header is read as one logical line: `+` continuations are
/// joined, with blank and `*` comment lines allowed between them, and inline comments cut.
/// Ports end at a standalone `PARAMS:` token (any case) or at the first `name=value`, after
/// `a = b` is merged into `a=b`, so a port named `params:out` is a port. Used for terminal
/// counts (`PINV3`, `PINV11`).
pub fn subckt_ports(spice: &str, entry: &str) -> Option<usize> {
    let mut depth = 0usize;
    for logical in logical_lines(spice) {
        let toks = tokens(&logical);
        let Some(head) = toks.first() else {
            continue;
        };
        if head.eq_ignore_ascii_case(".subckt") {
            if depth == 0 && toks.get(1).is_some_and(|n| n.eq_ignore_ascii_case(entry)) {
                let rest = &toks[2..];
                let ports = rest
                    .iter()
                    .position(|t| t.eq_ignore_ascii_case("params:") || t.contains('='))
                    .unwrap_or(rest.len());
                return Some(ports);
            }
            depth += 1;
        } else if head.eq_ignore_ascii_case(".ends") {
            depth = depth.saturating_sub(1);
        }
    }
    None
}

/// Joined logical lines (code only, comments cut). A continuation with no line to continue
/// starts a logical line of its own.
fn logical_lines(spice: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in spice.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let t = raw.trim_start();
        if t.starts_with('*') {
            continue;
        }
        if let Some(body) = t.strip_prefix('+') {
            let code = code_part(body).trim();
            match out.last_mut() {
                Some(cur) => {
                    cur.push(' ');
                    cur.push_str(code);
                }
                None => out.push(code.to_owned()),
            }
            continue;
        }
        let code = code_part(t).trim();
        if !code.is_empty() {
            out.push(code.to_owned());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinv9_every_pk10_directive_is_refused_in_embedded_text() {
        for d in [
            ".control",
            ".endc",
            "shell",
            "system",
            "osdi",
            "pre_osdi",
            "codemodel",
            ".csdf",
        ] {
            for written in [d.to_owned(), d.to_ascii_uppercase(), format!(".{d}")] {
                let text = format!(".model D1 D(IS=1e-14)\n  {written} arg\n");
                assert_eq!(
                    screen_embedded(&text),
                    Err(ScreenError::Forbidden {
                        line: 2,
                        directive: written.clone()
                    }),
                    "{written}"
                );
            }
        }
    }

    #[test]
    fn pinv9_dot_directive_on_a_continuation_is_refused() {
        for (cont, want) in [
            ("+ .control", "forbidden"),
            ("+.ENDC", "forbidden"),
            ("+ .inc x.lib", "include"),
            ("+ .libsave", "include"),
        ] {
            let text = format!(".model D1 D(IS=1e-14\n{cont}\n+ N=1)\n");
            let got = match screen_embedded(&text) {
                Err(ScreenError::Forbidden { line: 2, .. }) => "forbidden",
                Err(ScreenError::Include { line: 2, .. }) => "include",
                other => panic!("{cont}: {other:?}"),
            };
            assert_eq!(got, want, "{cont}");
        }
    }

    /// Review of #142: a bare token on a continuation continues the line; it is not a command.
    #[test]
    fn bare_tokens_on_continuations_are_not_directives() {
        for text in [
            ".subckt AMP in\n+ SYSTEM\n.ends AMP\n",
            ".model\n+ SYSTEM D\n",
            ".model D1 D(IS=1e-14\n+ shell=1 control=2)\n",
            "R1 a b\n+ codemodel\n",
        ] {
            assert_eq!(screen_embedded(text), Ok(()), "{text:?}");
        }
        assert_eq!(
            subckt_ports(".subckt AMP in\n+ SYSTEM\n.ends AMP\n", "amp"),
            Some(2)
        );
    }

    #[test]
    fn pinv9_dot_directives_match_by_prefix_and_unicode_space_splits() {
        for text in [
            ".CONTROLX\n",
            ".endc;\n",
            ".control\u{a0}x\n",
            "\u{a0}.control\n",
        ] {
            assert!(
                matches!(screen_embedded(text), Err(ScreenError::Forbidden { .. })),
                "{text:?}"
            );
        }
        assert!(matches!(
            screen_embedded("shell\u{a0}rm -rf\n"),
            Err(ScreenError::Forbidden { .. })
        ));
    }

    #[test]
    fn pinv9_includes_are_refused_in_embedded_text() {
        for line in [
            ".include x.lib",
            ".INC x.lib",
            ".inc \"a b.lib\"",
            ".lib corners.lib TT",
            ".lib TT",
            ".endl TT",
            ".library x",
        ] {
            let text = format!("* header\n{line}\n");
            assert!(
                matches!(
                    screen_embedded(&text),
                    Err(ScreenError::Include { line: 2, .. })
                ),
                "{line}"
            );
        }
    }

    #[test]
    fn pd3_stored_form_rules() {
        assert_eq!(
            screen_embedded("\u{feff}.model D1 D\n"),
            Err(ScreenError::ByteOrderMark { line: 1 })
        );
        assert_eq!(
            screen_embedded(".model D1 D\r\n"),
            Err(ScreenError::CarriageReturn { line: 1 })
        );
        // A lone CR would be a line break to some simulators: `.control` must not hide behind it.
        assert_eq!(
            screen_embedded("* note\r.control\n"),
            Err(ScreenError::CarriageReturn { line: 1 })
        );
        assert_eq!(
            screen_embedded(".model D1 D\n*\0\n"),
            Err(ScreenError::Nul { line: 2 })
        );
    }

    #[test]
    fn comments_and_ordinary_text_pass() {
        let text = "* .control in a comment is fine\n\
                    .subckt AMP in out PARAMS: gain=2 ; .include in a comment\n\
                    E1 out 0 in 0 {gain} $ shell\n\
                    + ; continuation comment\n\
                    .ends AMP\n\
                    .model shellish D\n\
                    \n";
        assert_eq!(screen_embedded(text), Ok(()));
        assert_eq!(screen_embedded(""), Ok(()));
    }

    #[test]
    fn subckt_ports_counts_header_ports() {
        let text = ".SUBCKT Opamp inp inn vcc vee out\n.ends\n";
        assert_eq!(subckt_ports(text, "OPAMP"), Some(5));
        assert_eq!(subckt_ports(text, "opamp"), Some(5));
        assert_eq!(subckt_ports(text, "other"), None);
    }

    #[test]
    fn subckt_ports_joins_continuations_with_comments_between() {
        let text = ".subckt XTAL\n\
                    * ports on the next lines\n\
                    + a\n\
                    \n\
                    + b ; second port\n\
                    + params: c0=5p\n\
                    C0 a b {c0}\n\
                    .ends XTAL\n";
        assert_eq!(subckt_ports(text, "xtal"), Some(2));
    }

    #[test]
    fn subckt_ports_stops_at_params_or_first_assignment() {
        assert_eq!(
            subckt_ports(".subckt A p n PARAMS: g=1\n.ends\n", "A"),
            Some(2)
        );
        assert_eq!(
            subckt_ports(".subckt A p n PARAMS:g=1\n.ends\n", "A"),
            Some(2)
        );
        assert_eq!(subckt_ports(".subckt A p n g = 1\n.ends\n", "A"), Some(2));
        assert_eq!(subckt_ports(".subckt A p n g =1\n.ends\n", "A"), Some(2));
        assert_eq!(subckt_ports(".subckt A\n.ends\n", "A"), Some(0));
        // Review of #142: `PARAMS:` is a boundary only as a whole token.
        assert_eq!(
            subckt_ports(".subckt A in params:out PARAMS: g=1\n.ends\n", "A"),
            Some(2)
        );
        assert_eq!(subckt_ports(".subckt A params:out\n.ends\n", "A"), Some(1));
    }

    #[test]
    fn subckt_ports_ignores_nested_subcircuits_of_the_same_name() {
        let text = ".subckt OUTER a b\n\
                    .subckt INNER x\n\
                    .ends INNER\n\
                    .ends OUTER\n\
                    .subckt INNER p q r\n\
                    .ends INNER\n";
        assert_eq!(subckt_ports(text, "inner"), Some(3));
        assert_eq!(subckt_ports(text, "outer"), Some(2));
    }

    #[test]
    fn has_ctrl_bytes_matches_scalar_at_all_alignments() {
        let mut clean = vec![b'A'; 96];
        for len in 0..=96 {
            assert!(!has_ctrl_bytes(&clean[..len]), "clean len={len}");
        }
        // Adjacent bytes that must not false-positive in SWAR lane arithmetic.
        for b in [0x01u8, 0x0C, 0x0E, 0x80, 0xEE, 0xF0, 0xFF] {
            clean.fill(b);
            assert!(!has_ctrl_bytes(&clean), "clean byte={b:#x}");
        }
        for target in [0u8, b'\r', 0xEF] {
            for pos in 0..72 {
                let mut buf = vec![b'x'; 72];
                buf[pos] = target;
                assert!(has_ctrl_bytes(&buf), "target={target:#x} pos={pos}");
                assert!(
                    has_ctrl_bytes(&buf[..=pos]),
                    "target={target:#x} tail pos={pos}"
                );
            }
        }
    }
}
