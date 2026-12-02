use std::{fmt::Display, io::IsTerminal};

#[derive(Clone, Copy)]
pub enum Style {
    Heading,
    Success,
    Warning,
    Error,
}

pub fn stdout_enabled() -> bool {
    enabled(std::io::stdout().is_terminal())
}

pub fn stderr_enabled() -> bool {
    enabled(std::io::stderr().is_terminal())
}

fn enabled(terminal: bool) -> bool {
    policy(
        terminal,
        std::env::var_os("NO_COLOR").is_some(),
        std::env::var_os("TERM").as_deref() == Some(std::ffi::OsStr::new("dumb")),
    )
}

fn policy(terminal: bool, no_color: bool, dumb_terminal: bool) -> bool {
    terminal && !no_color && !dumb_terminal
}

pub fn paint(value: impl Display, style: Style, enabled: bool) -> String {
    if !enabled {
        return value.to_string();
    }
    let code = match style {
        Style::Heading => "1;36",
        Style::Success => "32",
        Style::Warning => "33",
        Style::Error => "31",
    };
    format!("\x1b[{code}m{value}\x1b[0m")
}

pub fn stdout(value: impl Display, style: Style) -> String {
    paint(value, style, stdout_enabled())
}

pub fn stderr(value: impl Display, style: Style) -> String {
    paint(value, style, stderr_enabled())
}

pub fn hyperlink(url: &url::Url, enabled: bool) -> String {
    if enabled {
        format!("\x1b]8;;{url}\x1b\\{url}\x1b]8;;\x1b\\")
    } else {
        url.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirected_no_color_and_dumb_terminals_disable_styling() {
        assert!(policy(true, false, false));
        assert!(!policy(false, false, false));
        assert!(!policy(true, true, false));
        assert!(!policy(true, false, true));
        assert_eq!(paint("Error: denied", Style::Error, false), "Error: denied");
    }

    #[test]
    fn errors_are_red_and_each_message_resets_terminal_style() {
        assert_eq!(
            paint("Error: denied", Style::Error, true),
            "\x1b[31mError: denied\x1b[0m"
        );
        for style in [Style::Heading, Style::Success, Style::Warning] {
            let colored = paint("message", style, true);
            assert!(colored.starts_with("\x1b["));
            assert!(colored.ends_with("\x1b[0m"));
        }
    }

    #[test]
    fn report_links_are_clickable_in_terminals_and_plain_when_redirected() {
        let url = url::Url::parse("file:///tmp/report%20%23.html").unwrap();
        assert_eq!(hyperlink(&url, false), url.as_str());
        assert_eq!(
            hyperlink(&url, true),
            "\x1b]8;;file:///tmp/report%20%23.html\x1b\\file:///tmp/report%20%23.html\x1b]8;;\x1b\\"
        );
    }
}
