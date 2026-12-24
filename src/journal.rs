use std::io::Write;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenHit {
    pub kind: String,
    pub name: String,
    pub count: usize,
}

pub fn note(role: &str, text: &str) {
    let Some(text) = sanitize(text) else {
        return;
    };
    let role = sanitize(role).unwrap_or_else(|| "log".to_string());
    append_file("journal.log", &format!("{role} {text}"));
}

pub fn record_open(kind: &str, name: &str) {
    let Some(kind) = sanitize(kind) else {
        return;
    };
    let Some(name) = sanitize(name) else {
        return;
    };
    append_file("opens.log", &format!("{kind} {name}"));
}

pub fn open_stats() -> (Vec<OpenHit>, Vec<OpenHit>) {
    let Ok(text) = std::fs::read_to_string(crate::paths::temp_dir().join("opens.log")) else {
        return (Vec::new(), Vec::new());
    };
    let lines: Vec<String> = text
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| line.to_string())
        .collect();
    summarize(&lines)
}

pub fn open_counts() -> Vec<OpenHit> {
    let Ok(text) = std::fs::read_to_string(crate::paths::temp_dir().join("opens.log")) else {
        return Vec::new();
    };
    let lines: Vec<String> = text
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| line.to_string())
        .collect();
    rank_opens(&parse_open_lines(&lines))
}

pub fn summarize(lines: &[String]) -> (Vec<OpenHit>, Vec<OpenHit>) {
    let parsed = parse_open_lines(lines);
    let top = rank_opens(&parsed).into_iter().take(3).collect();
    let latest = parsed
        .iter()
        .rev()
        .take(2)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|(kind, name)| OpenHit {
            kind: kind.clone(),
            name: name.clone(),
            count: 0,
        })
        .collect();
    (top, latest)
}

fn parse_open_lines(lines: &[String]) -> Vec<(String, String)> {
    let mut parsed = Vec::new();
    for line in lines {
        let Some((kind, name)) = line.split_once(' ') else {
            continue;
        };
        if kind.is_empty() || name.is_empty() {
            continue;
        }
        parsed.push((kind.to_string(), name.to_string()));
    }
    parsed
}

fn rank_opens(parsed: &[(String, String)]) -> Vec<OpenHit> {
    let mut counts: Vec<((String, String), usize, usize)> = Vec::new();
    for (index, (kind, name)) in parsed.iter().enumerate() {
        if let Some(slot) = counts
            .iter_mut()
            .find(|item| item.0.0 == *kind && item.0.1 == *name)
        {
            slot.1 += 1;
            slot.2 = index;
        } else {
            counts.push(((kind.clone(), name.clone()), 1, index));
        }
    }
    counts.sort_by(|left, right| right.1.cmp(&left.1).then(right.2.cmp(&left.2)));
    counts
        .into_iter()
        .map(|((kind, name), count, _)| OpenHit { kind, name, count })
        .collect()
}

pub fn tail(limit: usize) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(crate::paths::temp_dir().join("journal.log")) else {
        return Vec::new();
    };
    let mut lines: Vec<String> = text
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| line.chars().take(96).collect())
        .collect();
    if lines.len() > limit {
        lines.drain(..lines.len() - limit);
    }
    lines
}

fn sanitize(text: &str) -> Option<String> {
    let text: String = text
        .chars()
        .filter(|ch| *ch != '\n' && *ch != '\r')
        .take(42)
        .collect();
    if text.is_empty() || text.contains('\\') || text.contains(":/") {
        None
    } else {
        Some(text)
    }
}

const LOG_KEEP: usize = 150;

fn retain_tail(text: &str, keep: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|line| !line.is_empty()).collect();
    let start = lines.len().saturating_sub(keep);
    let mut body = lines[start..].join("\n");
    if !body.is_empty() {
        body.push('\n');
    }
    body
}

fn append_file(name: &str, line: &str) {
    let dir = crate::paths::temp_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join(name);
    let mut file = match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        Ok(file) => file,
        Err(_) => return,
    };
    let _ = writeln!(file, "{line}");
    drop(file);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let lines = text.lines().filter(|line| !line.is_empty()).count();
    if lines <= LOG_KEEP {
        return;
    }
    let _ = std::fs::write(&path, retain_tail(&text, LOG_KEEP));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_paths_and_keeps_short_notes() {
        assert_eq!(sanitize("open_file").as_deref(), Some("open_file"));
        assert!(sanitize(r"C:\secret\note").is_none());
        assert!(sanitize("https://example.com").is_none());
        assert!(sanitize("   ").is_some());
    }

    #[test]
    fn keeps_three_frequent_and_two_latest_opens() {
        let lines = [
            "文件 a",
            "文件 a",
            "文件 a",
            "动作 b",
            "文件夹 c",
            "应用 d",
            "文件 e",
        ]
        .map(str::to_string);
        let (top, latest) = summarize(&lines);
        assert_eq!(top.len(), 3);
        assert_eq!(top[0].name, "a");
        assert_eq!(top[0].count, 3);
        assert_eq!(
            latest
                .iter()
                .map(|hit| hit.name.as_str())
                .collect::<Vec<_>>(),
            ["d", "e"]
        );
    }

    #[test]
    fn drops_lines_past_the_fixed_cap() {
        let mut text = String::new();
        for index in 0..151 {
            text.push_str(&format!("n {index}\n"));
        }
        let kept = retain_tail(&text, LOG_KEEP);
        let lines: Vec<_> = kept.lines().collect();
        assert_eq!(lines.len(), 150);
        assert_eq!(lines[0], "n 1");
        assert_eq!(lines[149], "n 150");
        assert_eq!(retain_tail("a\nb\n", LOG_KEEP).lines().count(), 2);
    }
}
