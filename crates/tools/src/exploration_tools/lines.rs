//! Line matching shared by native streams and bounded namespace reads.
use super::{GrepOptions, Regex, Value, json};

struct Hit {
    line: usize,
    content: String,
    before: Vec<String>,
    after: Vec<String>,
}

pub(super) async fn search_file_content(
    mut reader: impl tokio::io::AsyncBufRead + Unpin,
    visible_path: &str,
    regex: &Regex,
    opts: &GrepOptions,
    matches: &mut Vec<Value>,
    truncated: &mut bool,
) -> std::io::Result<()> {
    use tokio::io::AsyncBufReadExt;

    // Only publish after validating the complete file, including trailing
    // bytes after a hit. A late encoding or read error must leave no prefix.
    let mut found = Vec::<Hit>::new();
    let mut limited = false;
    let mut before = std::collections::VecDeque::new();
    let mut line = String::new();
    let mut number = 0usize;
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            break;
        }
        number += 1;
        if line.ends_with('\n') {
            line.pop();
            if line.ends_with('\r') {
                line.pop();
            }
        }
        if opts.after_context > 0 && !opts.files_only {
            for hit in found.iter_mut().rev() {
                if number - hit.line > opts.after_context {
                    break;
                }
                hit.after.push(line.clone());
            }
        }
        if limited || (opts.files_only && !found.is_empty()) {
            continue;
        }
        if regex.is_match(&line) {
            if matches.len() + found.len() >= opts.limit {
                limited = true;
                continue;
            }
            found.push(Hit {
                line: number,
                content: if opts.files_only {
                    String::new()
                } else {
                    line.clone()
                },
                before: before.iter().cloned().collect(),
                after: Vec::new(),
            });
        }
        if opts.before_context > 0 && !opts.files_only {
            if before.len() == opts.before_context {
                before.pop_front();
            }
            before.push_back(std::mem::take(&mut line));
        }
    }
    *truncated |= limited;
    matches.extend(found.into_iter().map(|hit| {
        if opts.files_only {
            return Value::String(visible_path.to_owned());
        }
        let mut item = json!({"path": visible_path, "line": hit.line});
        item["content"] = Value::String(hit.content);
        if opts.before_context > 0 {
            item["before"] = hit.before.into();
        }
        if opts.after_context > 0 {
            item["after"] = hit.after.into();
        }
        item
    }));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::BufReader;

    #[tokio::test]
    async fn split_unicode_overlapping_context_and_invalid_tail_are_atomic() {
        let opts = GrepOptions {
            glob_filter: None,
            file_type: None,
            before_context: 1,
            after_context: 2,
            files_only: false,
            limit: 2,
            respect_gitignore: false,
        };
        let re = Regex::new("中").unwrap();
        let mut matches = Vec::new();
        let mut truncated = false;
        let input = "p\r\n中\r\n文中\nend\r";
        search_file_content(
            BufReader::with_capacity(2, input.as_bytes()),
            "f",
            &re,
            &opts,
            &mut matches,
            &mut truncated,
        )
        .await
        .unwrap();
        assert_eq!(
            json!(matches),
            json!([
                {"path":"f","line":2,"content":"中","before":["p"],"after":["文中","end\r"]},
                {"path":"f","line":3,"content":"文中","before":["中"],"after":["end\r"]}
            ])
        );
        assert!(!truncated);
        matches.truncate(1);
        let mut invalid = input.as_bytes().to_vec();
        invalid.push(255);
        assert!(
            search_file_content(
                invalid.as_slice(),
                "bad",
                &re,
                &opts,
                &mut matches,
                &mut truncated
            )
            .await
            .is_err()
        );
        assert_eq!(matches.len(), 1);
        assert!(!truncated);
    }
}
