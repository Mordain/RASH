use regex::Regex;
use std::env;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub fn expand(value: &str) -> String {
    if !value.contains('{') {
        return value.to_string();
    }
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from(""));
    let cwd_text = if cwd == home {
        "~".to_string()
    } else if let Ok(relative) = cwd.strip_prefix(&home) {
        format!("~/{}", relative.display())
    } else {
        cwd.display().to_string()
    };

    let mut fields = Vec::from([
        (
            "{user}",
            env::var("USERNAME")
                .or_else(|_| env::var("USER"))
                .unwrap_or_else(|_| "user".into()),
        ),
        (
            "{host}",
            env::var("HOSTNAME").unwrap_or_else(|_| "localhost".into()),
        ),
        ("{cwd}", cwd_text),
        ("{status}", "0".into()),
        ("{esc}", "\u{1b}".into()),
        ("{tab}", "\t".into()),
        ("{nl}", if cfg!(windows) { "\r\n" } else { "\n" }.into()),
        ("{b}", "\u{8}".into()),
    ]);
    fields.push((
        "{venv}",
        env::var("VIRTUAL_ENV")
            .ok()
            .and_then(|p| {
                Path::new(&p)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
            })
            .unwrap_or_default(),
    ));

    let mut result = value.to_string();
    for (name, replacement) in fields {
        result = result.replace(name, &replacement);
    }

    static FIELD_REGEX: OnceLock<Regex> = OnceLock::new();
    let re = FIELD_REGEX.get_or_init(|| {
        Regex::new(r"\{(user|host|cwd|status|esc|tab|nl|b|venv)\}").expect("static regex")
    });
    re.replace_all(&result, |caps: &regex::Captures| {
        match &caps[1].to_lowercase()[..] {
            "esc" => "\u{1b}".into(),
            "tab" => "\t".into(),
            "nl" => if cfg!(windows) { "\r\n" } else { "\n" }.into(),
            "b" => "\u{8}".into(),
            _ => format!("{{{}}}", &caps[1]),
        }
    })
    .into_owned()
}

pub fn strip_ansi_sequences(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            output.push(ch);
            continue;
        }

        match chars.next() {
            Some('[') => {
                for sequence_char in chars.by_ref() {
                    if ('@'..='~').contains(&sequence_char) {
                        break;
                    }
                }
            }
            Some(']') => {
                while let Some(sequence_char) = chars.next() {
                    if sequence_char == '\u{7}' {
                        break;
                    }
                    if sequence_char == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            Some(_) | None => {}
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::{expand, strip_ansi_sequences};

    #[test]
    fn expansion_preserves_text_and_unknown_fields() {
        assert_eq!(expand("ordinary output"), "ordinary output");
        assert_eq!(expand("{unknown}{tab}{status}"), "{unknown}\t0");
    }

    #[test]
    fn strips_control_sequences_and_preserves_visible_prompt_text() {
        assert_eq!(
            strip_ansi_sequences("\u{1b}[1;32muser\u{1b}[0m@\u{1b}]0;title\u{7}host$ "),
            "user@host$ "
        );
    }
}
