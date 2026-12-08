//! モデルの GGUF に入っている会話のテンプレート（Jinja）で、頼みを 1 つの文にする

use lisorizon_core::error::APIError;
use lisorizon_core::openai::ChatRequest;
use minijinja::{context, Environment, Error, ErrorKind, Value as J};
use serde_json::{json, Map, Value};

/// テンプレートの無いモデルのための、ふつうの形（ChatML）
const CHATML: &str = "{% for m in messages %}<|im_start|>{{ m.role }}\n{{ m.content }}<|im_end|>\n{% endfor %}{% if add_generation_prompt %}<|im_start|>assistant\n{% endif %}";

/// 画像を置く場所（mtmd の既定の印）
pub const MEDIA_MARKER: &str = "<__media__>";

pub struct ChatTemplate {
    env: Environment<'static>,
    pub source: String,
    pub bos: String,
    pub eos: String,
    /// 道具を呼んだ発言の文を、結果のあとに置く形か（Gemma 4）
    answers_after_tools: bool,
}

fn raise_exception(msg: String) -> Result<J, Error> {
    Err(Error::new(ErrorKind::InvalidOperation, msg))
}

fn strftime_now(fmt: String) -> String {
    chrono::Local::now().format(&fmt).to_string()
}

impl ChatTemplate {
    pub fn new(source: Option<&str>, bos: &str, eos: &str) -> anyhow::Result<Self> {
        let source = source.filter(|s| !s.trim().is_empty()).unwrap_or(CHATML).to_string();
        let mut env = Environment::new();
        minijinja_contrib::add_to_environment(&mut env);
        env.set_unknown_method_callback(minijinja_contrib::pycompat::unknown_method_callback);
        env.add_function("raise_exception", raise_exception);
        env.add_function("strftime_now", strftime_now);
        // HF のテンプレートは、前後の空白を Python の Jinja と同じに扱う
        env.set_trim_blocks(true);
        env.set_lstrip_blocks(true);
        env.add_template_owned("chat", source.clone())?;
        let answers_after_tools = source.contains("<|tool_response>");
        Ok(ChatTemplate { env, source, bos: bos.into(), eos: eos.into(), answers_after_tools })
    }

    /// 考える過程を切り替える印を持つか
    pub fn knows_thinking(&self) -> bool {
        self.source.contains("enable_thinking")
    }

    /// 頼みを 1 つの文にする。画像は MEDIA_MARKER に置き換える（数を返す）
    pub fn render(&self, request: &ChatRequest) -> Result<(String, usize), APIError> {
        let mut images = 0;
        let mut messages: Vec<Value> = vec![];
        for t in &request.messages {
            let mut m = Map::new();
            m.insert("role".into(), json!(t.role));
            let mut content = t.content.clone();
            // Gemma 4 の形は、道具を呼んだ発言の文を「道具の結果のあとの答え」として置き、発言を閉じてしまう。
            // 呼ぶ前の前置きは渡さず、結果のあとをモデルに続けさせる
            if self.answers_after_tools && !t.tool_calls.is_empty() {
                content.clear();
            }
            if !t.images.is_empty() {
                // 画像は文の前に置く
                let marks: String = t.images.iter().map(|_| format!("{MEDIA_MARKER}\n")).collect();
                content = marks + &content;
                images += t.images.len();
            }
            m.insert("content".into(), json!(content));
            if !t.tool_calls.is_empty() {
                // arguments はテンプレートが読めるよう物に戻す
                let calls: Vec<Value> = t
                    .tool_calls
                    .iter()
                    .map(|c| {
                        let args: Value = serde_json::from_str(&c.arguments).ok().filter(Value::is_object).unwrap_or(json!({}));
                        json!({"id": c.id, "type": "function", "function": {"name": c.name, "arguments": args}})
                    })
                    .collect();
                m.insert("tool_calls".into(), json!(calls));
            }
            if let Some(id) = &t.tool_call_id {
                m.insert("tool_call_id".into(), json!(id));
            }
            if let Some(n) = &t.name {
                m.insert("name".into(), json!(n));
            }
            messages.push(Value::Object(m));
        }
        let tools = if request.tools.is_empty() { J::from(()) } else { J::from_serialize(&request.tools) };
        let extra = &request.template_context;
        let ctx = context! {
            messages => J::from_serialize(&messages),
            tools => tools,
            add_generation_prompt => true,
            bos_token => self.bos.clone(),
            eos_token => self.eos.clone(),
            ..J::from_serialize(extra)
        };
        let tmpl = self.env.get_template("chat").map_err(|e| APIError::new(500, format!("bad chat template: {e}")))?;
        let text = tmpl.render(ctx).map_err(|e| APIError::new(400, format!("the chat template failed: {e:#}")))?;
        Ok((text, images))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lisorizon_core::openai::{ChatTurn, FunctionCall};

    fn req(messages: Vec<ChatTurn>, tools: Vec<Value>) -> ChatRequest {
        let mut r = ChatRequest::from_value(&json!({"messages": [{"role": "user", "content": "x"}]})).unwrap();
        r.messages = messages;
        r.tools = tools;
        r
    }

    fn turn(role: &str, content: &str) -> ChatTurn {
        ChatTurn { role: role.into(), content: content.into(), images: vec![], tool_calls: vec![], tool_call_id: None, name: None }
    }

    #[test]
    fn chatml_fallback() {
        let t = ChatTemplate::new(None, "", "").unwrap();
        let (s, _) = t.render(&req(vec![turn("user", "hi")], vec![])).unwrap();
        assert_eq!(s, "<|im_start|>user\nhi<|im_end|>\n<|im_start|>assistant\n");
    }

    #[test]
    fn gemma4_template_renders_tools() {
        let Ok(src) = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/gemma4.jinja")) else { return };
        let t = ChatTemplate::new(Some(&src), "<bos>", "<eos>").unwrap();
        let mut a = turn("assistant", "Let me calculate.");
        a.tool_calls = vec![FunctionCall { id: "c1".into(), name: "calculate".into(), arguments: r#"{"expression":"1+2"}"#.into() }];
        let mut tool = turn("tool", "3");
        tool.tool_call_id = Some("c1".into());
        let tools = vec![json!({"type": "function", "function": {"name": "calculate", "description": "Calc", "parameters": {"type": "object", "properties": {"expression": {"type": "string", "description": "e"}}, "required": ["expression"]}}})];
        let (s, _) = t.render(&req(vec![turn("system", "sys"), turn("user", "1+2?"), a, tool], tools)).unwrap();
        assert!(s.starts_with("<bos><|turn>system\nsys<|tool>declaration:calculate"), "{s}");
        assert!(s.contains("<|tool_call>call:calculate{expression:<|\"|>1+2<|\"|>}<tool_call|><|tool_response>response:calculate{value:<|\"|>3<|\"|>}<tool_response|>"), "{s}");
        // 前置きは結果のあとに置かず、発言を開いたままにする
        assert!(s.ends_with("<tool_response|>"), "{s}");
    }
}

