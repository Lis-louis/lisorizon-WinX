//! 時刻・計算・覚える・クリップボード

use crate::agent::{tool_err, AgentTool, ToolContext, ToolError, ToolOutput, ToolRisk, ToolSpec};
use crate::lang::say;
use async_trait::async_trait;
use chrono::Local;
use serde_json::{json, Value};

pub(crate) fn schema(props: &[(&str, &str, &str)], required: &[&str]) -> Value {
    let mut p = serde_json::Map::new();
    for (name, ty, desc) in props {
        p.insert(name.to_string(), json!({"type": ty, "description": desc}));
    }
    json!({"type": "object", "properties": p, "required": required})
}

pub(crate) fn s<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str)
}

pub struct TimeTool(ToolSpec);
impl Default for TimeTool {
    fn default() -> Self {
        TimeTool(ToolSpec { name: "current_time".into(), description: "Get the current date, time, weekday and time zone.".into(), parameters: schema(&[], &[]), risk: ToolRisk::Read })
    }
}
#[async_trait]
impl AgentTool for TimeTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    fn summary(&self, _a: &Value) -> String {
        say("時刻を見る", "Check the time")
    }
    async fn run(&self, _a: &Value, _c: &ToolContext) -> Result<ToolOutput, ToolError> {
        let now = Local::now();
        Ok(ToolOutput::new(format!("{} (UTC{})", now.format("%Y-%m-%d %A %H:%M:%S"), now.format("%:z"))))
    }
}

pub struct CalculateTool(ToolSpec);
impl Default for CalculateTool {
    fn default() -> Self {
        CalculateTool(ToolSpec {
            name: "calculate".into(),
            description: "Calculate a math expression exactly. Supports + - * / ^ % ( ), sqrt, abs, round, floor, ceil, sin, cos, tan, log (base 10), ln, exp, pi, e.".into(),
            parameters: schema(&[("expression", "string", "For example: (1200 * 1.1) / 3")], &["expression"]),
            risk: ToolRisk::Read,
        })
    }
}
#[async_trait]
impl AgentTool for CalculateTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    fn summary(&self, a: &Value) -> String {
        format!("{}：{}", say("計算する", "Calculate"), s(a, "expression").unwrap_or(""))
    }
    async fn run(&self, a: &Value, _c: &ToolContext) -> Result<ToolOutput, ToolError> {
        let Some(e) = s(a, "expression") else { return tool_err("expression is required.") };
        let v = calculator::evaluate(e)?;
        Ok(ToolOutput::new(calculator::format(v)))
    }
}

/// 四則と関数だけを読む。式を実行しない
pub mod calculator {
    use super::ToolError;

    pub fn evaluate(text: &str) -> Result<f64, ToolError> {
        let cleaned: Vec<char> = text.replace('×', "*").replace('÷', "/").replace(',', "").to_lowercase().chars().collect();
        let mut p = Parser { c: cleaned, i: 0, depth: 0 };
        let v = p.expression()?;
        p.skip();
        if p.i != p.c.len() {
            return Err(ToolError(format!("Could not read the expression near position {}.", p.i + 1)));
        }
        if !v.is_finite() {
            return Err(ToolError("The result is not a finite number.".into()));
        }
        Ok(v)
    }

    pub fn format(v: f64) -> String {
        if v == v.round() && v.abs() < 1e15 {
            return format!("{}", v as i64);
        }
        // 12 桁の有効数字（%.12g と同じ）
        let s = format!("{:.*e}", 11, v);
        let parsed: f64 = s.parse().unwrap_or(v);
        let mut out = format!("{parsed}");
        if out.len() > 20 {
            out = s;
        }
        out
    }

    struct Parser {
        c: Vec<char>,
        i: usize,
        depth: usize,
    }

    impl Parser {
        fn skip(&mut self) {
            while self.i < self.c.len() && self.c[self.i].is_whitespace() {
                self.i += 1;
            }
        }
        fn eat(&mut self, ch: char) -> bool {
            self.skip();
            if self.i < self.c.len() && self.c[self.i] == ch {
                self.i += 1;
                true
            } else {
                false
            }
        }
        fn expression(&mut self) -> Result<f64, ToolError> {
            self.depth += 1;
            if self.depth >= 100 {
                return Err(ToolError("The expression is too deeply nested.".into()));
            }
            let mut v = self.term()?;
            loop {
                if self.eat('+') {
                    v += self.term()?;
                } else if self.eat('-') {
                    v -= self.term()?;
                } else {
                    self.depth -= 1;
                    return Ok(v);
                }
            }
        }
        fn term(&mut self) -> Result<f64, ToolError> {
            let mut v = self.power()?;
            loop {
                if self.eat('*') {
                    v *= self.power()?;
                } else if self.eat('/') {
                    let d = self.power()?;
                    if d == 0.0 {
                        return Err(ToolError("Division by zero.".into()));
                    }
                    v /= d;
                } else if self.eat('%') {
                    let d = self.power()?;
                    if d == 0.0 {
                        return Err(ToolError("Division by zero.".into()));
                    }
                    v %= d;
                } else {
                    return Ok(v);
                }
            }
        }
        fn power(&mut self) -> Result<f64, ToolError> {
            let b = self.unary()?;
            if self.eat('^') {
                return Ok(b.powf(self.power()?));
            }
            Ok(b)
        }
        fn unary(&mut self) -> Result<f64, ToolError> {
            if self.eat('-') {
                return Ok(-self.unary()?);
            }
            if self.eat('+') {
                return self.unary();
            }
            self.atom()
        }
        fn atom(&mut self) -> Result<f64, ToolError> {
            self.skip();
            if self.eat('(') {
                let v = self.expression()?;
                if !self.eat(')') {
                    return Err(ToolError("Missing ).".into()));
                }
                return Ok(v);
            }
            let start = self.i;
            let c = &self.c;
            if self.i < c.len() && (c[self.i].is_ascii_digit() || c[self.i] == '.') {
                while self.i < c.len() && (c[self.i].is_ascii_digit() || c[self.i] == '.') {
                    self.i += 1;
                }
                if self.i < c.len() && c[self.i] == 'e' && self.i + 1 < c.len() && (c[self.i + 1].is_ascii_digit() || c[self.i + 1] == '-' || c[self.i + 1] == '+') {
                    self.i += 2;
                    while self.i < c.len() && c[self.i].is_ascii_digit() {
                        self.i += 1;
                    }
                }
                let text: String = c[start..self.i].iter().collect();
                return text.parse().map_err(|_| ToolError("Bad number.".into()));
            }
            while self.i < self.c.len() && self.c[self.i].is_alphabetic() {
                self.i += 1;
            }
            let name: String = self.c[start..self.i].iter().collect();
            match name.as_str() {
                "pi" => return Ok(std::f64::consts::PI),
                "e" => return Ok(std::f64::consts::E),
                "" => return Err(ToolError(format!("Expected a number at position {}.", self.i + 1))),
                _ => {}
            }
            if !self.eat('(') {
                return Err(ToolError(format!("Unknown name: {name}")));
            }
            let x = self.expression()?;
            if !self.eat(')') {
                return Err(ToolError("Missing ).".into()));
            }
            Ok(match name.as_str() {
                "sqrt" => x.sqrt(),
                "abs" => x.abs(),
                "round" => x.round(),
                "floor" => x.floor(),
                "ceil" => x.ceil(),
                "sin" => x.sin(),
                "cos" => x.cos(),
                "tan" => x.tan(),
                "log" => x.log10(),
                "ln" => x.ln(),
                "exp" => x.exp(),
                _ => return Err(ToolError(format!("Unknown function: {name}"))),
            })
        }
    }
}

pub struct RememberTool(ToolSpec);
impl Default for RememberTool {
    fn default() -> Self {
        RememberTool(ToolSpec {
            name: "remember".into(),
            description: "Save a short fact about the user for future conversations (only when the user asks you to remember something, or clearly would want it kept). The user must approve.".into(),
            parameters: schema(&[("text", "string", "The fact to remember, in one short sentence.")], &["text"]),
            risk: ToolRisk::Memory,
        })
    }
}
#[async_trait]
impl AgentTool for RememberTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    fn summary(&self, a: &Value) -> String {
        format!("{}：{}", say("覚える", "Remember"), s(a, "text").unwrap_or(""))
    }
    async fn run(&self, a: &Value, c: &ToolContext) -> Result<ToolOutput, ToolError> {
        let Some(t) = s(a, "text").filter(|t| !t.is_empty()) else { return tool_err("text is required.") };
        let Some(m) = &c.memory else { return tool_err("Memory is turned off.") };
        m.add(t).map_err(|e| ToolError(e.to_string()))?;
        Ok(ToolOutput::new("Remembered."))
    }
}

pub struct ClipboardReadTool(ToolSpec);
impl Default for ClipboardReadTool {
    fn default() -> Self {
        ClipboardReadTool(ToolSpec { name: "clipboard_read".into(), description: "Read the text on the clipboard.".into(), parameters: schema(&[], &[]), risk: ToolRisk::Personal })
    }
}
#[async_trait]
impl AgentTool for ClipboardReadTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    fn summary(&self, _a: &Value) -> String {
        say("クリップボードを読む", "Read the clipboard")
    }
    async fn run(&self, _a: &Value, _c: &ToolContext) -> Result<ToolOutput, ToolError> {
        let t = tokio::task::spawn_blocking(|| arboard::Clipboard::new().and_then(|mut c| c.get_text()).ok()).await.ok().flatten();
        Ok(ToolOutput::new(t.map(|t| t.chars().take(20_000).collect::<String>()).unwrap_or_else(|| "(the clipboard has no text)".into())))
    }
}

pub struct ClipboardWriteTool(ToolSpec);
impl Default for ClipboardWriteTool {
    fn default() -> Self {
        ClipboardWriteTool(ToolSpec {
            name: "clipboard_write".into(),
            description: "Put text on the clipboard so the user can paste it.".into(),
            parameters: schema(&[("text", "string", "Text to copy.")], &["text"]),
            risk: ToolRisk::Write,
        })
    }
}
#[async_trait]
impl AgentTool for ClipboardWriteTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    fn summary(&self, a: &Value) -> String {
        format!("{}：{}", say("クリップボードに入れる", "Copy to the clipboard"), s(a, "text").unwrap_or("").chars().take(60).collect::<String>())
    }
    async fn run(&self, a: &Value, _c: &ToolContext) -> Result<ToolOutput, ToolError> {
        let Some(t) = s(a, "text").map(String::from) else { return tool_err("text is required.") };
        tokio::task::spawn_blocking(move || arboard::Clipboard::new().and_then(|mut c| c.set_text(t)))
            .await
            .map_err(|e| ToolError(e.to_string()))?
            .map_err(|e| ToolError(e.to_string()))?;
        Ok(ToolOutput::new("Copied."))
    }
}

#[cfg(test)]
mod tests {
    use super::calculator::*;

    #[test]
    fn calculates() {
        assert_eq!(format(evaluate("(1200 * 1.1) / 3").unwrap()), "440");
        assert_eq!(format(evaluate("2^3^2").unwrap()), "512");
        assert_eq!(format(evaluate("-3 + 10 % 4").unwrap()), "-1");
        assert_eq!(format(evaluate("sqrt(2)").unwrap()), "1.41421356237");
        assert_eq!(format(evaluate("1,000 × 3").unwrap()), "3000");
        assert!(evaluate("1/0").is_err());
        assert!(evaluate("foo(1)").is_err());
        assert!(evaluate("1 +").is_err());
        assert!(evaluate(&"(".repeat(200)).is_err());
    }
}

/// 作業の計画（手順の一覧）を書き出し、進むたびに直す。小さいモデルが長い作業で迷わないように
pub struct UpdatePlanTool(ToolSpec);
impl Default for UpdatePlanTool {
    fn default() -> Self {
        UpdatePlanTool(ToolSpec {
            name: "update_plan".into(),
            description: "Write or update your plan for a task with several steps. Give every step each time, with its status. Keep exactly one step in_progress until all are done.".into(),
            parameters: json!({"type": "object", "properties": {
                "steps": {"type": "array", "description": "All steps in order.", "items": {"type": "object", "properties": {
                    "step": {"type": "string", "description": "What to do, briefly."},
                    "status": {"type": "string", "enum": ["pending", "in_progress", "done"]}
                }, "required": ["step", "status"]}}
            }, "required": ["steps"]}),
            risk: ToolRisk::Read,
        })
    }
}

/// 計画の 1 つの手順
pub fn plan_lines(a: &Value) -> Vec<(String, String)> {
    let steps = match a.get("steps") {
        Some(Value::Array(v)) => v.clone(),
        // 文字列で渡すモデルもある
        Some(Value::String(s)) => serde_json::from_str::<Vec<Value>>(s).unwrap_or_else(|_| s.lines().map(|l| json!({"step": l, "status": "pending"})).collect()),
        _ => vec![],
    };
    steps
        .iter()
        .filter_map(|st| {
            let (text, status) = match st {
                Value::String(t) => (t.clone(), "pending".to_string()),
                o => (o["step"].as_str().unwrap_or("").to_string(), o["status"].as_str().unwrap_or("pending").to_string()),
            };
            let text = text.trim().to_string();
            let status = match status.as_str() {
                "done" | "completed" | "complete" => "done",
                "in_progress" | "in-progress" | "doing" | "active" => "in_progress",
                _ => "pending",
            };
            (!text.is_empty()).then(|| (text, status.to_string()))
        })
        .take(30)
        .collect()
}

#[async_trait]
impl AgentTool for UpdatePlanTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    fn summary(&self, a: &Value) -> String {
        let l = plan_lines(a);
        let done = l.iter().filter(|(_, s)| s == "done").count();
        format!("{}（{done}/{}）", say("計画", "Plan"), l.len())
    }
    async fn run(&self, a: &Value, _c: &ToolContext) -> Result<ToolOutput, ToolError> {
        let l = plan_lines(a);
        if l.is_empty() {
            return tool_err("steps is required: a list of {step, status}.");
        }
        let mut text: String = l
            .iter()
            .map(|(t, s)| format!("- [{}] {t}", match s.as_str() { "done" => "x", "in_progress" => ">", _ => " " }))
            .collect::<Vec<_>>()
            .join("\n");
        let next = l.iter().find(|(_, s)| s != "done");
        text += &match next {
            Some((t, _)) => format!("\n\nPlan saved. Now work on: {t}"),
            None => "\n\nAll steps are done. Tell the user what you did.".to_string(),
        };
        Ok(ToolOutput::new(text))
    }
}

#[cfg(test)]
mod plan_tests {
    use super::*;

    #[tokio::test]
    async fn plan_is_written_as_a_checklist() {
        let a = json!({"steps": [{"step": "Read", "status": "done"}, {"step": "Fix", "status": "in_progress"}, {"step": "Test", "status": "pending"}]});
        let out = UpdatePlanTool::default().run(&a, &ToolContext::default()).await.unwrap().text;
        assert!(out.starts_with("- [x] Read\n- [>] Fix\n- [ ] Test"));
        assert!(out.contains("Now work on: Fix"));
        // 文字列で渡されても読む
        assert_eq!(plan_lines(&json!({"steps": "one\ntwo"})).len(), 2);
    }
}
