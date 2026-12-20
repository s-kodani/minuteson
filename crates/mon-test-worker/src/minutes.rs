//! The minutes generation model of the integration tests. It takes llama.cpp's CLI
//! arguments, checks the prompt, schema and system prompt that the product wrote for the
//! `kind` of test, and prints the JSON result. A failed check ends the worker like a
//! failed assertion: a message on standard error and exit code 1.

use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;

struct Failed(String);

type Checked<T> = Result<T, Failed>;

macro_rules! check {
    ($condition:expr) => {
        if !$condition {
            return Err(Failed(stringify!($condition).into()));
        }
    };
}

pub fn run(kind: &str, args: &[String]) -> i32 {
    match model(kind, args) {
        Ok(line) => {
            let mut out = std::io::stdout();
            let _ = writeln!(out, "{line}").and_then(|_| out.flush());
            0
        }
        Err(Failed(message)) => {
            eprintln!("AssertionError: {message}");
            1
        }
    }
}

fn arg<'a>(args: &'a [String], name: &str) -> Checked<&'a str> {
    args.iter()
        .position(|argument| argument == name)
        .and_then(|index| args.get(index + 1))
        .map(String::as_str)
        .ok_or_else(|| Failed(format!("missing {name}")))
}

fn number(args: &[String], name: &str) -> Checked<i64> {
    arg(args, name)?
        .parse()
        .map_err(|_| Failed(format!("{name} is not a number")))
}

fn read(path: &str) -> Checked<String> {
    std::fs::read_to_string(path).map_err(|error| Failed(format!("{path}: {error}")))
}

fn append(path: &Path, text: &str) -> Checked<()> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .map_err(|error| Failed(format!("{}: {error}", path.display())))
}

fn markdown(text: &str) -> String {
    json!({ "markdown": text }).to_string()
}

fn unique(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = Vec::new();
    for item in items {
        if !seen.contains(&item) {
            seen.push(item);
        }
    }
    seen
}

/// Every `A[1-9][0-9]*` in the text, in order.
fn citation_ids(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut found = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == 'A'
            && chars
                .get(index + 1)
                .is_some_and(|c| ('1'..='9').contains(c))
        {
            let mut end = index + 2;
            while chars.get(end).is_some_and(char::is_ascii_digit) {
                end += 1;
            }
            found.push(chars[index..end].iter().collect());
            index = end;
        } else {
            index += 1;
        }
    }
    found
}

fn text_of(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// An extraction gets the creation prompt. A merge gets the product's merge
/// instruction first and then the same creation prompt.
fn starts_with_creation(system: &str, merge: bool, creation: &str) -> bool {
    if merge {
        system.starts_with("これは、長い会議を分けて作った議事録の下書き（drafts）を")
            && system.contains(&format!("【議事録作成の指示】\n\n{creation}"))
    } else {
        system.starts_with(creation)
    }
}

fn model(kind: &str, args: &[String]) -> Checked<String> {
    let base = Path::new(arg(args, "--model")?)
        .parent()
        .ok_or_else(|| Failed("the model has no folder".into()))?
        .to_path_buf();
    append(&base.join("calls"), "call\n")?;
    let prompt_path = arg(args, "--file")?;
    let p: Value = serde_json::from_str(&read(prompt_path)?)
        .map_err(|error| Failed(format!("prompt JSON: {error}")))?;
    let schema: Value = serde_json::from_str(&read(arg(args, "--json-schema-file")?)?)
        .map_err(|error| Failed(format!("schema JSON: {error}")))?;
    let properties = schema["properties"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    check!(properties.len() == 1 && properties.contains_key("markdown"));
    let dumped = p.to_string();
    check!(!dumped.contains("utteranceId") && !dumped.contains("speakerId"));
    let has = |key: &str| p.get(key).is_some();
    let utterances = p["utterances"].as_array().cloned().unwrap_or_default();
    let drafts: Vec<String> = p["drafts"]
        .as_array()
        .map(|drafts| drafts.iter().map(text_of).collect())
        .unwrap_or_default();
    let system_text = || read(arg(args, "--system-prompt-file")?);
    let system_bytes = || -> Checked<i64> { Ok(system_text()?.len() as i64) };
    let prompt_bytes = || -> Checked<i64> { Ok(read(prompt_path)?.len() as i64) };
    let no_max_length = || {
        properties["markdown"]
            .as_object()
            .is_none_or(|markdown| !markdown.contains_key("maxLength"))
    };
    match kind {
        "citations" | "citation_warnings" => {
            let system = system_text()?;
            check!(system.contains("citationId") && system.contains("sourceCitationIds"));
            check!(system.contains("[[A2]]") && system.contains("{{A2}}"));
            if kind == "citation_warnings" {
                check!(starts_with_creation(
                    &system,
                    has("drafts"),
                    "CUSTOM_CITATION_EXTRACT"
                ));
            }
            let marker = |id: &str| format!("[[{id}]]");
            let ids = if has("utterances") {
                check!(utterances
                    .iter()
                    .all(|u| u.get("citationId").is_some() && u.get("audioLink").is_none()));
                unique(utterances.iter().map(|u| text_of(&u["citationId"])))
            } else {
                let mut ids = citation_ids(&drafts.join(" "));
                if let Some(sources) = p["sourceCitationIds"].as_array() {
                    ids.extend(sources.iter().map(text_of));
                }
                check!(!has("sourceLinks") && !dumped.contains("audio:"));
                unique(ids)
            };
            let mut text = String::from("# 点検会議\n\n確認しました。");
            for id in &ids {
                text.push_str(&marker(id));
            }
            if kind == "citation_warnings" {
                text.push_str(&marker("A9999"));
                text.push_str("\n\n- [00:01:14–00:01:25] を確認。");
            }
            Ok(markdown(&text))
        }
        "no_citations" => {
            let system = system_text()?;
            check!(starts_with_creation(
                &system,
                has("drafts"),
                "CUSTOM_CITATION_EXTRACT"
            ));
            check!(!system.contains("citationId") && !system.contains("引用"));
            check!(!system.contains("{{A") && !system.contains("[[A"));
            check!(system.contains("partial=true") && system.contains("speakers"));
            check!(utterances
                .iter()
                .all(|u| u.get("citationId").is_none() && u.get("audioLink").is_none()));
            check!(!has("sourceLinks") && !has("sourceCitationIds"));
            check!(!dumped.contains("{{A") && !dumped.contains("[[A"));
            Ok(markdown(
                "# 点検会議\n\n確認しました。{{A1}}[[A2]]\n\n- 実施します。{{A9999}}",
            ))
        }
        "custom" => {
            let system = system_text()?;
            check!(starts_with_creation(
                &system,
                has("drafts"),
                "CUSTOM_EXTRACT_"
            ));
            check!(!system.contains("簡潔") && !system.contains("500文字"));
            append(
                &base.join("systems"),
                &format!("{}\n", serde_json::to_string(&system).unwrap()),
            )?;
            let text = format!(
                "# 自由な文書\n\n| 項目 | 内容 |\n| --- | --- |\n| 状況 | 確認中 |\n\n## 要約\n{}",
                "長い文章。".repeat(140)
            );
            Ok(markdown(&text))
        }
        "concise" => {
            let system = system_text()?;
            check!(system.contains("500文字以内"));
            let link = text_of(&utterances.first().cloned().unwrap_or_default()["audioLink"]);
            let text = format!(
                "# 議事録\n\n## 要約\n{}\n\n## 決定事項\n- 決定事項はそのまま保持する。{link}\n\n## ToDo\n- 作業を確認する。{link}",
                format!("確認する。{link}").repeat(160)
            );
            Ok(markdown(&text))
        }
        "invalid" => Ok(json!({ "items": [] }).to_string()),
        "truncated" => Ok("{\"markdown\":\"unfinished".into()),
        "budget" => {
            let expected =
                8192.min(number(args, "--ctx-size")? - system_bytes()? - prompt_bytes()? - 512);
            check!(number(args, "--predict")? == expected && expected > 2048);
            check!(no_max_length());
            Ok(markdown(&format!(
                "# 点検会議\n{}",
                "- 確認する事項\n".repeat(100)
            )))
        }
        "model_maximum" => {
            let (system, prompt) = (system_bytes()?, prompt_bytes()?);
            check!(number(args, "--ctx-size")? == 32768);
            check!(number(args, "--predict")? == 8192);
            check!(system + prompt + 512 + 8192 <= 32768);
            Ok(markdown("# モデル上限で生成\n- 確認事項を統合しました。"))
        }
        "model_adaptive" => {
            let (system, prompt) = (system_bytes()?, prompt_bytes()?);
            let expected = 32768.min(40960 - system - prompt - 512);
            check!(number(args, "--ctx-size")? == 40960);
            check!(number(args, "--predict")? == expected && expected >= 8192);
            check!(no_max_length());
            append(
                &base.join("allocations"),
                &format!(
                    "{}\n",
                    json!({"output": expected, "input": system + prompt + 512, "merge": has("drafts")})
                ),
            )?;
            let left = "左".repeat(1092);
            let right = format!("{}x", "右".repeat(2196));
            let text = if has("utterances") {
                let calls = std::fs::read_to_string(base.join("calls")).unwrap_or_default();
                if calls.lines().count() == 1 {
                    left
                } else {
                    right
                }
            } else {
                check!(drafts == [left.clone(), right.clone()]);
                "# 統合した議事録\n- 左右の確認事項を統合しました。".into()
            };
            Ok(markdown(&text))
        }
        "inline_evidence" | "compact_evidence" => {
            let system = system_text()?;
            check!(
                system.contains("要約（続）")
                    && system.contains("直後")
                    && system.contains("再生区間セクション")
            );
            let text = if has("utterances") {
                for u in &utterances {
                    let link = text_of(&u["audioLink"]);
                    if kind == "inline_evidence" {
                        let (start, end) = (text_of(&u["start"]), text_of(&u["end"]));
                        check!(link == format!("[{start}–{end}](audio:{start}-{end})"));
                    } else {
                        check!(u.get("start").is_none() && u.get("end").is_none());
                        check!(u
                            .get("partial")
                            .is_none_or(|partial| partial == &Value::Bool(true)));
                        check!(!link.contains('.'));
                    }
                }
                format!(
                    "# 議事録\n\n## 要約\n範囲を確認する。{}",
                    text_of(&utterances.first().cloned().unwrap_or_default()["audioLink"])
                )
            } else {
                check!(drafts
                    .iter()
                    .all(|draft| draft.contains("## 要約\n") && draft.contains("](audio:")));
                drafts.first().cloned().unwrap_or_default()
            };
            Ok(markdown(&text))
        }
        _ => {
            let text = if kind == "wide" && has("utterances") {
                "異なる確認事項\n".repeat(500)
            } else {
                " \n# 点検会議\n- 点検日\n[区間](audio:00:00:00.100001-00:00:00.799999)\n".into()
            };
            Ok(markdown(&text))
        }
    }
}
