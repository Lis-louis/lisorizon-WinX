//! 小さいモデルは、道具を正しく呼ばずに、文の中に JSON や `名前(引数)` を書いてしまうことがある。
//! その書き方から道具の呼び出しを拾う（本物の呼び出しが 1 つもなかったときだけ使う）

use crate::agent::ToolSpec;
use crate::openai::FunctionCall;
use serde_json::{Map, Value};

/// 文から道具の呼び出しを拾う
pub fn salvage(text: &str, tools: &[ToolSpec]) -> Vec<FunctionCall> {
    let mut out = vec![];
    for (before, body) in blocks(text) {
        if let Some(c) = from_block(&before, &body, tools) {
            out.push(c);
        }
    }
    if out.is_empty() {
        out = python_calls(text, tools);
    }
    for (i, c) in out.iter_mut().enumerate() {
        c.id = format!("text_call_{i}");
    }
    out
}

/// 逆引用符 3 つで囲まれたところと、<tool_call>…</tool_call>。(その前の文, 中身)
fn blocks(text: &str) -> Vec<(String, String)> {
    let mut out = vec![];
    let mut rest = text;
    let mut seen = 0;
    while let Some(i) = rest.find("```") {
        let after = &rest[i + 3..];
        let Some(nl) = after.find('\n') else { break };
        let lang = after[..nl].trim().to_lowercase();
        let body_start = nl + 1;
        let Some(end) = after[body_start..].find("```") else {
            // 閉じていない（返事が途中で終わった）ときも、中身を見る
            if lang.is_empty() || lang.contains("json") || lang.contains("tool") {
                out.push((before_text(text, seen + i), after[body_start..].to_string()));
            }
            break;
        };
        if lang.is_empty() || lang.contains("json") || lang.contains("tool") {
            out.push((before_text(text, seen + i), after[body_start..body_start + end].to_string()));
        }
        let used = i + 3 + body_start + end + 3;
        seen += used;
        rest = &rest[used..];
    }
    let mut rest = text;
    let mut seen = 0;
    while let Some(i) = rest.find("<tool_call>") {
        let after = &rest[i + 11..];
        let end = after.find("</tool_call>").unwrap_or(after.len());
        out.push((before_text(text, seen + i), after[..end].to_string()));
        let used = (i + 11 + end + 12).min(rest.len());
        seen += used;
        rest = &rest[used..];
    }
    out
}

/// 位置 i の前の 300 バイトほど（字の途中で切らない）
fn before_text(text: &str, i: usize) -> String {
    let mut s = i.saturating_sub(300);
    while !text.is_char_boundary(s) {
        s += 1;
    }
    text[s..i].to_string()
}

fn from_block(before: &str, body: &str, tools: &[ToolSpec]) -> Option<FunctionCall> {
    let v = lenient(body.trim())?;
    let o = v.as_object()?;
    // {"tool_name": "x", "parameters": {...}} などの形
    for key in ["tool_name", "name", "tool", "function", "action"] {
        let name = match o.get(key) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Object(f)) => match f.get("name") {
                Some(Value::String(s)) => {
                    let args = f.get("arguments").or_else(|| f.get("parameters")).cloned().unwrap_or(Value::Object(Map::new()));
                    if tools.iter().any(|t| &t.name == s) {
                        return Some(call(s, args));
                    }
                    continue;
                }
                _ => continue,
            },
            _ => continue,
        };
        if tools.iter().any(|t| t.name == name) {
            let args = ["parameters", "arguments", "args", "input", "action_input"]
                .iter()
                .find_map(|k| o.get(*k).cloned())
                .unwrap_or_else(|| {
                    let mut m = o.clone();
                    m.remove(key);
                    Value::Object(m)
                });
            return Some(call(&name, args));
        }
    }
    // 引数だけが書いてある：キーの合う道具を探す（前の文に名前があればそれ）
    let fits: Vec<&ToolSpec> = tools.iter().filter(|t| fits(t, o)).collect();
    if let Some(t) = fits.iter().find(|t| before.contains(&t.name)) {
        return Some(call(&t.name, v.clone()));
    }
    if fits.len() == 1 {
        return Some(call(&fits[0].name, v.clone()));
    }
    None
}

fn call(name: &str, args: Value) -> FunctionCall {
    let arguments = match args {
        Value::String(s) => s,
        a => a.to_string(),
    };
    FunctionCall { id: String::new(), name: name.into(), arguments }
}

/// 引数のキーが、道具の決まり（必ず要るものがそろい、知らないキーがない）に合う
fn fits(t: &ToolSpec, o: &Map<String, Value>) -> bool {
    let Some(props) = t.parameters.get("properties").and_then(Value::as_object) else { return false };
    if o.is_empty() || props.is_empty() {
        return false;
    }
    let required: Vec<&str> = t.parameters.get("required").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    required.iter().all(|r| o.contains_key(*r)) && o.keys().all(|k| props.contains_key(k))
}

/// JSON を、ゆるく読む（文字列の中のそのままの改行やタブを許す）
fn lenient(s: &str) -> Option<Value> {
    if let Ok(v) = serde_json::from_str(s) {
        return Some(v);
    }
    let mut fixed = String::with_capacity(s.len());
    let mut in_str = false;
    let mut esc = false;
    for c in s.chars() {
        if in_str {
            if esc {
                esc = false;
                fixed.push(c);
                continue;
            }
            match c {
                '\\' => {
                    esc = true;
                    fixed.push(c);
                }
                '"' => {
                    in_str = false;
                    fixed.push(c);
                }
                '\n' => fixed += "\\n",
                '\r' => {}
                '\t' => fixed += "\\t",
                c => fixed.push(c),
            }
        } else {
            if c == '"' {
                in_str = true;
            }
            fixed.push(c);
        }
    }
    if let Ok(v) = serde_json::from_str(&fixed) {
        return Some(v);
    }
    // 後ろに余計な字がある：最初の { から、釣り合う } まで
    let start = fixed.find('{')?;
    let end = matching(&fixed[start..])?;
    serde_json::from_str(&fixed[start..start + end + 1]).ok()
}

/// 先頭の括弧に釣り合う閉じ括弧の位置
fn matching(s: &str) -> Option<usize> {
    let close = match s.chars().next()? {
        '{' => '}',
        '(' => ')',
        '[' => ']',
        _ => return None,
    };
    let mut depth = 0;
    let mut in_str: Option<char> = None;
    let mut esc = false;
    for (i, c) in s.char_indices() {
        if let Some(q) = in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == q {
                in_str = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => in_str = Some(c),
            '{' | '[' | '(' => depth += 1,
            '}' | ']' | ')' => {
                depth -= 1;
                if depth == 0 {
                    return if c == close { Some(i) } else { None };
                }
            }
            _ => {}
        }
    }
    None
}

/// `update_plan(steps=[...])` や `write_file({"path": ...})` のような書き方
fn python_calls(text: &str, tools: &[ToolSpec]) -> Vec<FunctionCall> {
    let mut out = vec![];
    for t in tools {
        let pat = format!("{}(", t.name);
        let mut rest = text;
        while let Some(i) = rest.find(&pat) {
            // 名前の途中でないこと
            let prev = rest[..i].chars().next_back();
            let tail = &rest[i + pat.len() - 1..];
            rest = &rest[i + pat.len()..];
            if prev.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let Some(end) = matching(tail) else { continue };
            let inner = tail[1..end].trim();
            let args = if inner.starts_with('{') {
                lenient(inner)
            } else {
                kwargs(inner)
            };
            if let Some(a) = args.filter(Value::is_object) {
                out.push(call(&t.name, a));
            }
        }
    }
    out
}

/// key=value, key2=value2 を JSON に（値は Python の書き方でもよい）
fn kwargs(s: &str) -> Option<Value> {
    let mut m = Map::new();
    let mut rest = s.trim();
    while !rest.is_empty() {
        let eq = rest.find('=')?;
        let key = rest[..eq].trim().trim_start_matches(',').trim();
        if key.is_empty() || !key.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        let vs = rest[eq + 1..].trim_start();
        // 値の終わり：釣り合う括弧か、次の最上位のカンマ
        let len = value_len(vs);
        let raw = vs[..len].trim();
        m.insert(key.into(), py_value(raw)?);
        rest = vs[len..].trim_start().trim_start_matches(',').trim_start();
    }
    if m.is_empty() { None } else { Some(Value::Object(m)) }
}

fn value_len(s: &str) -> usize {
    if let Some(e) = matching(s) {
        return e + 1;
    }
    let mut in_str: Option<char> = None;
    let mut esc = false;
    for (i, c) in s.char_indices() {
        if let Some(q) = in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == q {
                in_str = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => in_str = Some(c),
            ',' => return i,
            _ => {}
        }
    }
    s.len()
}

/// Python の値（'文字列'、True、None など）を JSON にする
fn py_value(s: &str) -> Option<Value> {
    if let Some(v) = lenient(s).or_else(|| serde_json::from_str(s).ok()) {
        return Some(v);
    }
    let mut j = String::new();
    let mut in_str: Option<char> = None;
    let mut esc = false;
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = in_str {
            if esc {
                esc = false;
                if c == '\'' { j.pop(); }
                j.push(c);
            } else if c == '\\' {
                esc = true;
                j.push(c);
            } else if c == q {
                in_str = None;
                j.push('"');
            } else if c == '"' {
                j += "\\\"";
            } else if c == '\n' {
                j += "\\n";
            } else {
                j.push(c);
            }
        } else if c == '\'' || c == '"' {
            in_str = Some(c);
            j.push('"');
        } else {
            let word: String = chars[i..].iter().take_while(|c| c.is_alphabetic()).collect();
            match word.as_str() {
                "True" => { j += "true"; i += 4; continue; }
                "False" => { j += "false"; i += 5; continue; }
                "None" => { j += "null"; i += 4; continue; }
                _ => j.push(c),
            }
        }
        i += 1;
    }
    serde_json::from_str(&j).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::ToolRisk;
    use serde_json::json;

    fn tools() -> Vec<ToolSpec> {
        let t = |name: &str, props: Value, req: Value| ToolSpec {
            name: name.into(),
            description: String::new(),
            parameters: json!({"type": "object", "properties": props, "required": req}),
            risk: ToolRisk::Read,
        };
        vec![
            t("write_file", json!({"path": {}, "content": {}}), json!(["path", "content"])),
            t("read_file", json!({"path": {}}), json!(["path"])),
            t("update_plan", json!({"steps": {}}), json!(["steps"])),
        ]
    }

    #[test]
    fn named_json_block() {
        let c = salvage("作ります。\n```json\n{\"tool_name\": \"write_file\", \"parameters\": {\"path\": \"a.txt\", \"content\": \"hi\"}}\n```\n", &tools());
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].name, "write_file");
        assert_eq!(serde_json::from_str::<Value>(&c[0].arguments).unwrap()["path"], "a.txt");
    }

    #[test]
    fn args_only_with_raw_newline() {
        // 文字列の中にそのままの改行がある（よくある崩れ）
        let c = salvage("write_fileツールを使用します。\n```json\n{\n  \"path\": \"janken.py\",\n  \"content\": \"print(1)\n  x\"\n}\n```", &tools());
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].name, "write_file");
        let a: Value = serde_json::from_str(&c[0].arguments).unwrap();
        assert_eq!(a["content"], "print(1)\n  x");
    }

    #[test]
    fn args_only_by_keys() {
        let c = salvage("計画です。\n```json\n{\"steps\": [{\"step\": \"a\", \"status\": \"pending\"}]}\n```", &tools());
        assert_eq!(c[0].name, "update_plan");
    }

    #[test]
    fn python_style() {
        let c = salvage("update_plan(steps=[{'step': 'zz に hi と書く', 'status': 'pending'}])", &tools());
        assert_eq!(c.len(), 1);
        let a: Value = serde_json::from_str(&c[0].arguments).unwrap();
        assert_eq!(a["steps"][0]["status"], "pending");
    }

    #[test]
    fn code_is_not_a_call() {
        assert!(salvage("```python\nprint('hi')\n```", &tools()).is_empty());
        assert!(salvage("```json\n{\"name\": \"太郎\", \"age\": 3}\n```", &tools()).is_empty());
        assert!(salvage("ふつうの返事です。", &tools()).is_empty());
    }
}
