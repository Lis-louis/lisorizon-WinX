//! モデルが出した文を、考える過程・答え・道具の呼び出しに分ける（少しずつ届く文のまま）

use lisorizon_core::openai::{FunctionCall, StopFilter};
use serde_json::{json, Map, Value};

#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    Reasoning(String),
    Text(String),
}

/// テンプレートから読み取った、モデルの書き方
#[derive(Clone, Debug, PartialEq)]
pub struct Format {
    pub think: Option<(String, String)>,
    pub tool: ToolStyle,
    /// これが出たら生成を終える（Gemma 4 は道具を呼んだあと <|tool_response> を書こうとする）
    pub halts: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ToolStyle {
    None,
    /// Gemma 4：<|tool_call>call:name{a:<|"|>x<|"|>}<tool_call|>
    Gemma4,
    /// Qwen・Hermes：<tool_call>{"name":..,"arguments":{..}}</tool_call>
    Hermes,
    /// Mistral：[TOOL_CALLS][{"name":..,"arguments":{..}}] または [TOOL_CALLS]name[ARGS]{..}
    Mistral,
}

impl ToolStyle {
    fn markers(&self) -> Option<(&'static str, Option<&'static str>)> {
        match self {
            ToolStyle::None => None,
            ToolStyle::Gemma4 => Some(("<|tool_call>", Some("<tool_call|>"))),
            ToolStyle::Hermes => Some(("<tool_call>", Some("</tool_call>"))),
            ToolStyle::Mistral => Some(("[TOOL_CALLS]", None)),
        }
    }
}

impl Format {
    pub fn detect(template: &str) -> Format {
        let think = if template.contains("<|channel>") {
            Some(("<|channel>thought".to_string(), "<channel|>".to_string()))
        } else if template.contains("<think>") {
            Some(("<think>".to_string(), "</think>".to_string()))
        } else if template.contains("[THINK]") {
            Some(("[THINK]".to_string(), "[/THINK]".to_string()))
        } else {
            None
        };
        let tool = if template.contains("<|tool_call>") {
            ToolStyle::Gemma4
        } else if template.contains("<tool_call>") {
            ToolStyle::Hermes
        } else if template.contains("[TOOL_CALLS]") {
            ToolStyle::Mistral
        } else {
            ToolStyle::None
        };
        let halts = if tool == ToolStyle::Gemma4 { vec!["<|tool_response>".to_string()] } else { vec![] };
        Format { think, tool, halts }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Answer,
    Reasoning,
    Tool,
}

pub struct OutputRouter {
    format: Format,
    state: State,
    buf: String,
    tool_buf: String,
    calls: Vec<FunctionCall>,
    filter: StopFilter,
    pub halted: bool,
    /// 道具を呼ぶ形を使うか（道具を渡していなければ、印もただの文として出す）
    tools: bool,
}

impl OutputRouter {
    /// - prompt_tail：入力の終わり（考える印で終わっていれば、最初から考えている）
    pub fn new(format: Format, prompt_tail: &str, stops: Vec<String>, tools: bool) -> Self {
        let inside = format.think.as_ref().map(|(start, end)| {
            let t = prompt_tail.trim_end();
            match (t.rfind(start.as_str()), t.rfind(end.as_str())) {
                (Some(s), Some(e)) => s > e,
                (Some(_), None) => true,
                _ => false,
            }
        });
        OutputRouter {
            state: if inside == Some(true) { State::Reasoning } else { State::Answer },
            format,
            buf: String::new(),
            tool_buf: String::new(),
            calls: vec![],
            filter: StopFilter::new(stops),
            halted: false,
            tools,
        }
    }

    pub fn stopped(&self) -> bool {
        self.halted || self.filter.stopped
    }

    pub fn calls(&self) -> &[FunctionCall] {
        &self.calls
    }

    /// いまの状態で探す印（印・次の状態）
    fn markers(&self) -> Vec<(String, Option<State>)> {
        let mut m: Vec<(String, Option<State>)> = vec![];
        match self.state {
            State::Answer => {
                if let Some((s, _)) = &self.format.think {
                    m.push((s.clone(), Some(State::Reasoning)));
                }
                if self.tools {
                    if let Some((s, _)) = self.format.tool.markers() {
                        m.push((s.to_string(), Some(State::Tool)));
                    }
                }
                for h in &self.format.halts {
                    m.push((h.clone(), None));
                }
            }
            State::Reasoning => {
                if let Some((_, e)) = &self.format.think {
                    m.push((e.clone(), Some(State::Answer)));
                }
            }
            State::Tool => {
                if let Some((_, Some(e))) = self.format.tool.markers() {
                    m.push((e.to_string(), Some(State::Answer)));
                }
            }
        }
        m
    }

    pub fn push(&mut self, text: &str) -> Vec<Piece> {
        let mut out = vec![];
        if self.stopped() {
            return out;
        }
        self.buf.push_str(text);
        loop {
            let markers = self.markers();
            // 一番早く出てくる印
            let found = markers.iter().filter_map(|(m, next)| self.buf.find(m.as_str()).map(|i| (i, m.clone(), *next))).min_by_key(|(i, _, _)| *i);
            match found {
                Some((i, m, next)) => {
                    let before = self.buf[..i].to_string();
                    self.buf.drain(..i + m.len());
                    self.emit(&before, &mut out);
                    match next {
                        None => {
                            self.halted = true;
                            self.buf.clear();
                            return out;
                        }
                        Some(State::Answer) if self.state == State::Tool => {
                            let raw = std::mem::take(&mut self.tool_buf);
                            self.parse_calls(&raw);
                            self.state = State::Answer;
                        }
                        Some(s) => {
                            // 考える印のあとの改行は飛ばす
                            if s == State::Reasoning {
                                if self.buf.starts_with('\n') {
                                    self.buf.remove(0);
                                }
                            }
                            self.state = s;
                        }
                    }
                    if self.stopped() {
                        return out;
                    }
                }
                None => {
                    // 印の途中かもしれない終わりは残す
                    let keep = markers.iter().map(|(m, _)| partial_suffix(&self.buf, m)).max().unwrap_or(0);
                    let cut = self.buf.len() - keep;
                    let ready = self.buf[..cut].to_string();
                    self.buf.drain(..cut);
                    self.emit(&ready, &mut out);
                    return out;
                }
            }
        }
    }

    fn emit(&mut self, text: &str, out: &mut Vec<Piece>) {
        if text.is_empty() {
            return;
        }
        match self.state {
            State::Reasoning => push_piece(out, Piece::Reasoning(text.to_string())),
            State::Tool => self.tool_buf.push_str(text),
            State::Answer => {
                let t = self.filter.push(text);
                if !t.is_empty() {
                    push_piece(out, Piece::Text(t));
                }
            }
        }
    }

    pub fn finish(&mut self) -> Vec<Piece> {
        let mut out = vec![];
        let rest = std::mem::take(&mut self.buf);
        if !self.halted {
            self.emit(&rest, &mut out);
        }
        if self.state == State::Tool {
            let raw = std::mem::take(&mut self.tool_buf);
            self.parse_calls(&raw);
        }
        let t = self.filter.finish();
        if !t.is_empty() {
            push_piece(&mut out, Piece::Text(t));
        }
        // 答えの前後の空白を整える
        out
    }

    fn parse_calls(&mut self, raw: &str) {
        let found = match self.format.tool {
            ToolStyle::Gemma4 => parse_gemma4(raw).into_iter().collect(),
            ToolStyle::Hermes => parse_json_call(raw.trim()).into_iter().collect(),
            ToolStyle::Mistral => parse_mistral(raw.trim()),
            ToolStyle::None => vec![],
        };
        for (name, args) in found {
            let n = self.calls.len();
            self.calls.push(FunctionCall { id: format!("call_{}_{}", short_id(), n), name, arguments: args.to_string() });
        }
    }
}

fn short_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}

fn push_piece(out: &mut Vec<Piece>, p: Piece) {
    match (out.last_mut(), &p) {
        (Some(Piece::Text(a)), Piece::Text(b)) => a.push_str(b),
        (Some(Piece::Reasoning(a)), Piece::Reasoning(b)) => a.push_str(b),
        _ => out.push(p),
    }
}

/// 文の終わりが、印の頭と同じ長さ（印の途中で切れているかもしれない）
fn partial_suffix(buf: &str, marker: &str) -> usize {
    let max = marker.len().saturating_sub(1).min(buf.len());
    for n in (1..=max).rev() {
        if !buf.is_char_boundary(buf.len() - n) {
            continue;
        }
        if marker.as_bytes().starts_with(&buf.as_bytes()[buf.len() - n..]) {
            return n;
        }
    }
    0
}

fn parse_json_call(raw: &str) -> Option<(String, Value)> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let name = v["name"].as_str()?.to_string();
    let mut args = v.get("arguments").or_else(|| v.get("parameters")).cloned().unwrap_or(json!({}));
    if let Some(s) = args.as_str() {
        args = serde_json::from_str(s).unwrap_or(json!({}));
    }
    Some((name, args))
}

fn parse_mistral(raw: &str) -> Vec<(String, Value)> {
    if raw.starts_with('[') {
        if let Ok(Value::Array(list)) = serde_json::from_str::<Value>(raw) {
            return list.iter().filter_map(|c| parse_json_call(&c.to_string())).collect();
        }
    }
    // name[ARGS]{...}
    if let Some((name, args)) = raw.split_once("[ARGS]") {
        let args: Value = serde_json::from_str(args.trim()).unwrap_or(json!({}));
        return vec![(name.trim().to_string(), args)];
    }
    vec![]
}

// MARK: Gemma 4 の書き方

const Q: &str = "<|\"|>";

/// call:name{key:value,...}
pub fn parse_gemma4(raw: &str) -> Option<(String, Value)> {
    let raw = raw.trim();
    let rest = raw.strip_prefix("call:")?;
    let brace = rest.find('{')?;
    let name = rest[..brace].trim().to_string();
    let mut p = G { s: &rest[brace..], i: 0 };
    let args = p.value()?;
    Some((name, if args.is_object() { args } else { json!({}) }))
}

struct G<'a> {
    s: &'a str,
    i: usize,
}

impl G<'_> {
    fn rest(&self) -> &str {
        &self.s[self.i..]
    }
    fn ws(&mut self) {
        while let Some(c) = self.rest().chars().next() {
            if c.is_whitespace() {
                self.i += c.len_utf8();
            } else {
                break;
            }
        }
    }
    fn eat(&mut self, t: &str) -> bool {
        self.ws();
        if self.rest().starts_with(t) {
            self.i += t.len();
            true
        } else {
            false
        }
    }
    fn value(&mut self) -> Option<Value> {
        self.ws();
        let r = self.rest();
        if r.starts_with(Q) {
            self.i += Q.len();
            let end = self.rest().find(Q)?;
            let s = self.rest()[..end].to_string();
            self.i += end + Q.len();
            return Some(Value::String(s));
        }
        if r.starts_with('{') {
            self.i += 1;
            let mut m = Map::new();
            if self.eat("}") {
                return Some(Value::Object(m));
            }
            loop {
                let key = self.key()?;
                if !self.eat(":") {
                    return None;
                }
                let v = self.value()?;
                m.insert(key, v);
                if self.eat(",") {
                    continue;
                }
                if self.eat("}") {
                    return Some(Value::Object(m));
                }
                return None;
            }
        }
        if r.starts_with('[') {
            self.i += 1;
            let mut a = vec![];
            if self.eat("]") {
                return Some(Value::Array(a));
            }
            loop {
                a.push(self.value()?);
                if self.eat(",") {
                    continue;
                }
                if self.eat("]") {
                    return Some(Value::Array(a));
                }
                return None;
            }
        }
        // 数・true・false・null（区切りまで）
        let end = r.find([',', '}', ']']).unwrap_or(r.len());
        let word = r[..end].trim().to_string();
        self.i += end;
        Some(match word.as_str() {
            "true" => json!(true),
            "false" => json!(false),
            "null" => Value::Null,
            w => serde_json::from_str::<Value>(w).unwrap_or(Value::String(w.to_string())),
        })
    }
    fn key(&mut self) -> Option<String> {
        self.ws();
        if self.rest().starts_with(Q) {
            if let Some(Value::String(s)) = self.value() {
                return Some(s);
            }
            return None;
        }
        let end = self.rest().find(':')?;
        let k = self.rest()[..end].trim().to_string();
        self.i += end;
        Some(k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(format: Format, chunks: &[&str], tools: bool) -> (Vec<Piece>, Vec<FunctionCall>, bool) {
        let mut r = OutputRouter::new(format, "", vec![], tools);
        let mut out = vec![];
        for c in chunks {
            for p in r.push(c) {
                push_piece(&mut out, p);
            }
        }
        for p in r.finish() {
            push_piece(&mut out, p);
        }
        (out, r.calls().to_vec(), r.halted)
    }

    fn gemma() -> Format {
        Format::detect("<|channel> <|tool_call> enable_thinking")
    }

    #[test]
    fn gemma4_reasoning_and_answer() {
        let (out, calls, _) = run(gemma(), &["<|chan", "nel>thought\nLet me", " think<chan", "nel|>The answer", " is 3."], true);
        assert_eq!(out, vec![Piece::Reasoning("Let me think".into()), Piece::Text("The answer is 3.".into())]);
        assert!(calls.is_empty());
    }

    #[test]
    fn gemma4_tool_call() {
        let (out, calls, halted) = run(gemma(), &["Sure.", "<|tool_call>call:calc", "ulate{expression:<|\"|>1+", "2<|\"|>,n:3,deep:{a:[1,<|\"|>x<|\"|>]}}<tool_call|><|tool_response>junk"], true);
        assert_eq!(out, vec![Piece::Text("Sure.".into())]);
        assert!(halted);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "calculate");
        let args: Value = serde_json::from_str(&calls[0].arguments).unwrap();
        assert_eq!(args, json!({"expression": "1+2", "n": 3, "deep": {"a": [1, "x"]}}));
    }

    #[test]
    fn hermes_tool_call_and_think() {
        let f = Format::detect("<think> <tool_call>");
        let (out, calls, _) = run(f, &["<think>\nhmm</think>\n\n", "<tool_call>\n{\"name\": \"time\", \"arguments\": {}}\n</tool_call>"], true);
        assert_eq!(out, vec![Piece::Reasoning("hmm".into()), Piece::Text("\n\n".into())]);
        assert_eq!(calls[0].name, "time");
    }

    #[test]
    fn primed_reasoning() {
        let f = Format::detect("<think>");
        let mut r = OutputRouter::new(f, "<|im_start|>assistant\n<think>\n", vec![], false);
        let mut out = r.push("plan</think>Answer");
        out.extend(r.finish());
        assert_eq!(out, vec![Piece::Reasoning("plan".into()), Piece::Text("Answer".into())]);
    }

    #[test]
    fn mistral_calls() {
        let f = Format::detect("[TOOL_CALLS]");
        let (_, calls, _) = run(f, &["[TOOL_CALLS]get[ARGS]{\"a\": 1}"], true);
        assert_eq!(calls[0].name, "get");
    }

    #[test]
    fn stop_words() {
        let mut r = OutputRouter::new(Format::detect(""), "", vec!["STOP".into()], false);
        let mut out = r.push("abc ST");
        out.extend(r.push("OP more"));
        out.extend(r.finish());
        assert_eq!(out, vec![Piece::Text("abc ".into())]);
        assert!(r.stopped());
    }
}
