//! Tools and prompts a plugin gives to AI agents the user connects over MCP, and the arguments
//! agents call them with. The plugin declares what it takes ([`ParamDecl`]); Mostik makes the JSON
//! Schema agents see and checks every call against it, so a plugin gets only what it declared.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::limits::{MAX_ARGUMENT, MAX_ARGUMENT_ITEMS, MAX_FILLED, MAX_OUTGOING};

/// A tool an AI agent may call. It answers with a text ([`PluginReply::Tool`](crate::PluginReply)).
/// A plugin's code writes the fields it needs and `..ToolDecl::default()`, so a field added later does not
/// keep it from building; the same goes for the other declarations.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolDecl {
    /// 1 to 32 lowercase Latin letters, digits and `_`, starting with a letter.
    pub name: String,
    /// For people: Preferences and the window of consent show it.
    pub title: String,
    /// For the agent: what the tool does, when to call it, what it answers with.
    pub description: String,
    #[serde(default)]
    pub params: Vec<ParamDecl>,
    /// What it may answer with instead of a text ([`PluginReply::Message`](crate::PluginReply)).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writes: Option<Writes>,
    /// It asks the user for access to chats ([`PluginReply::Access`](crate::PluginReply::Access)). Needs
    /// [`Permission::AskAccess`](crate::Permission::AskAccess).
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub asks_access: bool,
    /// The ID of a switch of [`Manifest::settings`](crate::Manifest::settings): the tool is there
    /// only while it is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
}

/// What becomes of the message a tool answers with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Writes {
    /// It is sent in the user's name. Needs
    /// [`Permission::SendMessages`](crate::Permission::SendMessages).
    Message,
    /// It is offered above the message field of its chat; nothing is sent. Needs
    /// [`Permission::Drafts`](crate::Permission::Drafts).
    Draft,
}

/// A parameter of a tool.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ParamDecl {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub required: bool,
    pub kind: ParamKind,
}

/// What a parameter takes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ParamKind {
    /// A string.
    #[default]
    Text,
    /// A string of up to [`MAX_OUTGOING`] characters with line breaks, as it is written: one with
    /// anything hidden in it is refused, not cleaned.
    LongText,
    /// A list of strings.
    Texts,
    /// A whole number from `min` to `max`.
    Integer { min: i64, max: i64 },
    /// `true` or `false`.
    Flag,
    /// One of `values`.
    Choice { values: Vec<String> },
    /// A list of some of `values`.
    Choices { values: Vec<String> },
}

/// A text the user gives an agent as their own words, picked by its name in the agent's client:
/// a way of working with the tools. Mostik fills it in; the plugin is not called.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptDecl {
    /// As a tool's name.
    pub name: String,
    pub title: String,
    pub description: String,
    #[serde(default)]
    pub params: Vec<PromptParam>,
    /// The text: `{name}` of a parameter is replaced with what the user gave for it (nothing when
    /// they gave none), any other brace stays.
    pub text: String,
    /// As a tool's switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
}

/// A parameter of a prompt: always a string.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptParam {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub required: bool,
}

/// The time of a call: a plugin has no clock of its own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Clock {
    /// Now, in microseconds, as messages are timed ([`MessageView::ts`](crate::MessageView)).
    pub ts: u64,
    /// How far the user's clock is ahead of UTC, in minutes.
    #[serde(default)]
    pub utc_offset_min: i32,
}

/// The date and the time of the user's clock ([`Clock::local`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Local {
    pub year: i64,
    /// 1 to 12.
    pub month: u8,
    /// 1 to 31.
    pub day: u8,
    /// 0 to 23.
    pub hour: u8,
    pub minute: u8,
}

impl Clock {
    /// The date and the time as the user's clock shows them.
    pub fn local(self) -> Local {
        let secs = (self.ts / 1_000_000) as i64 + i64::from(self.utc_offset_min) * 60;
        let (days, of_day) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
        // Years from March, in eras of 400 of them: the leap day is the last of its year.
        let z = days + 719_468;
        let (era, of_era) = (z.div_euclid(146_097), z.rem_euclid(146_097));
        let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
        let of_year = of_era - (365 * year + year / 4 - year / 100);
        let from_march = (5 * of_year + 2) / 153;
        let month = if from_march < 10 {
            from_march + 3
        } else {
            from_march - 9
        };
        Local {
            year: era * 400 + year + i64::from(month <= 2),
            month: month as u8,
            day: (of_year - (153 * from_march + 2) / 5 + 1) as u8,
            hour: (of_day / 3600) as u8,
            minute: (of_day / 60 % 60) as u8,
        }
    }
}

/// The name of a tool, a prompt or a parameter: 1 to 32 lowercase Latin letters, digits and `_`,
/// starting with a letter.
pub(crate) fn tool_name_ok(s: &str) -> bool {
    (1..=crate::limits::MAX_COMMAND).contains(&s.len())
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

impl ToolDecl {
    /// The JSON Schema of the tool's arguments, for agents.
    pub fn input_schema(&self) -> Map<String, Value> {
        let properties: Map<String, Value> = self.params.iter().map(|p| (p.name.clone(), p.schema())).collect();
        let required: Vec<&str> = self
            .params
            .iter()
            .filter(|p| p.required)
            .map(|p| p.name.as_str())
            .collect();
        let mut schema = Map::new();
        schema.insert("type".into(), json!("object"));
        schema.insert("properties".into(), Value::Object(properties));
        if !required.is_empty() {
            schema.insert("required".into(), json!(required));
        }
        schema.insert("additionalProperties".into(), json!(false));
        schema
    }

    /// `arguments` as the plugin gets them: only declared ones, of their kinds and within the
    /// limits; a `null` is an argument not given, a lone string for a list is a list of one. The
    /// error says what is wrong in words for the agent.
    pub fn checked(&self, arguments: Map<String, Value>) -> Result<Map<String, Value>, String> {
        let mut out = Map::new();
        for (name, value) in arguments {
            let Some(param) = self.params.iter().find(|p| p.name == name) else {
                let known: Vec<&str> = self.params.iter().map(|p| p.name.as_str()).collect();
                return Err(format!(
                    "no parameter {}; the tool takes: {}",
                    crate::quoted(&name),
                    known.join(", ")
                ));
            };
            if value.is_null() {
                continue;
            }
            out.insert(name, param.checked(value)?);
        }
        if let Some(missing) = self.params.iter().find(|p| p.required && !out.contains_key(&p.name)) {
            return Err(format!("the parameter {:?} is required", missing.name));
        }
        Ok(out)
    }
}

impl ParamDecl {
    fn schema(&self) -> Value {
        let mut schema = match &self.kind {
            ParamKind::Text => json!({ "type": "string", "maxLength": MAX_ARGUMENT }),
            ParamKind::LongText => json!({ "type": "string", "maxLength": MAX_OUTGOING }),
            ParamKind::Texts => json!({
                "type": "array",
                "items": { "type": "string", "maxLength": MAX_ARGUMENT },
                "maxItems": MAX_ARGUMENT_ITEMS
            }),
            ParamKind::Integer { min, max } => json!({ "type": "integer", "minimum": min, "maximum": max }),
            ParamKind::Flag => json!({ "type": "boolean" }),
            ParamKind::Choice { values } => json!({ "type": "string", "enum": values }),
            ParamKind::Choices { values } => json!({
                "type": "array",
                "items": { "type": "string", "enum": values },
                "maxItems": values.len().min(MAX_ARGUMENT_ITEMS)
            }),
        };
        schema["description"] = json!(self.description);
        schema
    }

    fn checked(&self, value: Value) -> Result<Value, String> {
        let name = &self.name;
        let text = |v: &Value| text_argument(name, v);
        // Of choices, each once: counted once too.
        let list = |v: &Value, once: bool| -> Result<Vec<String>, String> {
            let mut items: Vec<String> = match v {
                Value::String(_) => vec![text(v)?],
                Value::Array(items) => items.iter().map(text).collect::<Result<_, _>>()?,
                _ => return Err(format!("{name:?} must be a list of strings")),
            };
            if once {
                let mut seen = std::collections::BTreeSet::new();
                items.retain(|s| seen.insert(s.clone()));
            }
            if items.len() > MAX_ARGUMENT_ITEMS {
                return Err(format!("{name:?} has more than {MAX_ARGUMENT_ITEMS} items"));
            }
            Ok(items)
        };
        let one_of = |s: &String, values: &[String]| {
            if values.contains(s) {
                Ok(())
            } else {
                Err(format!("{name:?} takes: {}", values.join(", ")))
            }
        };
        match &self.kind {
            ParamKind::Text => text(&value).map(Value::String),
            ParamKind::LongText => {
                let s = value.as_str().ok_or(format!("{name:?} must be a string"))?;
                let s = s.replace("\r\n", "\n");
                if s.chars().count() > MAX_OUTGOING {
                    return Err(format!("{name:?} is over {MAX_OUTGOING} characters"));
                }
                match crate::text_problem(&s, true) {
                    Some(problem) => Err(format!("{name:?}: {problem}")),
                    None => Ok(Value::String(s)),
                }
            }
            ParamKind::Texts => list(&value, false).map(|v| json!(v)),
            ParamKind::Integer { min, max } => {
                // A whole number also when the agent wrote it as `5.0` or `"5"`.
                let n = value
                    .as_i64()
                    .or_else(|| {
                        // Only where a float is exact: past it the cast would make another number.
                        let exact = |f: &f64| f.fract() == 0.0 && f.abs() < (1u64 << 53) as f64;
                        value.as_f64().filter(exact).map(|f| f as i64)
                    })
                    .or_else(|| value.as_str().and_then(|s| s.trim().parse().ok()))
                    .ok_or(format!("{name:?} must be a whole number"))?;
                if !(*min..=*max).contains(&n) {
                    return Err(format!("{name:?} must be from {min} to {max}"));
                }
                Ok(json!(n))
            }
            ParamKind::Flag => match &value {
                Value::Bool(b) => Ok(json!(b)),
                _ => Err(format!("{name:?} must be true or false")),
            },
            ParamKind::Choice { values } => {
                let s = text(&value)?;
                one_of(&s, values)?;
                Ok(json!(s))
            }
            ParamKind::Choices { values } => {
                let items = list(&value, true)?;
                for s in &items {
                    one_of(s, values)?;
                }
                Ok(json!(items))
            }
        }
    }
}

/// The text given for parameter `name`: cleaned, and refused rather than cut when it is too long, or its end would
/// be lost with no word of it.
fn text_argument(name: &str, value: &Value) -> Result<String, String> {
    let s = value.as_str().ok_or(format!("{name:?} must be a string"))?;
    if s.chars().count() > MAX_ARGUMENT {
        return Err(format!("{name:?} is over {MAX_ARGUMENT} characters"));
    }
    Ok(crate::cleaned(s, true, MAX_ARGUMENT))
}

impl PromptDecl {
    /// The prompt's text with what the user gave for its parameters.
    pub fn filled(&self, given: &Map<String, Value>) -> Result<String, String> {
        if let Some(name) = given.keys().find(|n| !self.params.iter().any(|p| &p.name == *n)) {
            return Err(format!("no parameter {}", crate::quoted(name)));
        }
        let value = |p: &PromptParam| -> Result<String, String> {
            let s = match given.get(&p.name) {
                None | Some(Value::Null) => String::new(),
                Some(value) => text_argument(&p.name, value)?,
            };
            if p.required && s.trim().is_empty() {
                return Err(format!("the parameter {:?} is required", p.name));
            }
            Ok(s)
        };
        let values: Vec<(String, String)> = self
            .params
            .iter()
            .map(|p| Ok((format!("{{{}}}", p.name), value(p)?)))
            .collect::<Result<_, String>>()?;
        // In one pass, so a value that reads as another parameter's mark is not filled in again.
        let mut out = String::with_capacity(self.text.len());
        let mut rest = self.text.as_str();
        while let Some(at) = rest.find('{') {
            if out.len() > MAX_FILLED {
                return Err("the prompt gets too long with these parameters".into());
            }
            out.push_str(&rest[..at]);
            rest = &rest[at..];
            match values.iter().find(|(mark, _)| rest.starts_with(mark.as_str())) {
                Some((mark, v)) => {
                    out.push_str(v);
                    rest = &rest[mark.len()..];
                }
                None => {
                    out.push('{');
                    rest = &rest[1..];
                }
            }
        }
        out.push_str(rest);
        if out.len() > MAX_FILLED {
            return Err("the prompt gets too long with these parameters".into());
        }
        Ok(out)
    }
}

/// The arguments of a tool call, as declared and checked: what a plugin reads them with.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolArgs(pub Map<String, Value>);

impl ToolArgs {
    /// A string, when given and not blank.
    pub fn text(&self, name: &str) -> Option<&str> {
        self.0
            .get(name)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// A list of strings without the blank ones; empty when not given.
    pub fn texts(&self, name: &str) -> Vec<&str> {
        self.0
            .get(name)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect()
    }

    pub fn integer(&self, name: &str) -> Option<i64> {
        self.0.get(name).and_then(Value::as_i64)
    }

    pub fn flag(&self, name: &str) -> bool {
        self.0.get(name).and_then(Value::as_bool).unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool() -> ToolDecl {
        let param = |name: &str, required, kind| ParamDecl {
            name: name.into(),
            description: format!("The {name}"),
            required,
            kind,
        };
        ToolDecl {
            name: "find".into(),
            title: "Find".into(),
            description: "Finds".into(),
            params: vec![
                param("query", true, ParamKind::Texts),
                param("chat", false, ParamKind::Text),
                param("limit", false, ParamKind::Integer { min: 1, max: 50 }),
                param("deep", false, ParamKind::Flag),
                param(
                    "sort",
                    false,
                    ParamKind::Choice {
                        values: vec!["new".into(), "old".into()],
                    },
                ),
                param(
                    "kinds",
                    false,
                    ParamKind::Choices {
                        values: vec!["a".into(), "b".into()],
                    },
                ),
                param("text", false, ParamKind::LongText),
            ],
            writes: None,
            asks_access: false,
            when: None,
        }
    }

    fn args(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    /// The date by the user's own clock, over the ends of days, months and leap years.
    #[test]
    fn a_clock_shows_the_users_date() {
        let at = |secs: i64, utc_offset_min| {
            let l = Clock {
                ts: secs as u64 * 1_000_000,
                utc_offset_min,
            }
            .local();
            (l.year, l.month, l.day, l.hour, l.minute)
        };
        assert_eq!(at(0, 0), (1970, 1, 1, 0, 0));
        assert_eq!(at(0, -90), (1969, 12, 31, 22, 30));
        // 29 February 2024, 23:59 UTC: the first of March in Moscow.
        assert_eq!(at(1_709_251_140, 0), (2024, 2, 29, 23, 59));
        assert_eq!(at(1_709_251_140, 180), (2024, 3, 1, 2, 59));
        assert_eq!(at(1_798_761_600, 0), (2027, 1, 1, 0, 0));
    }

    #[test]
    fn a_long_text_is_taken_as_it_is_written_or_not_at_all() {
        let checked = |s: String| tool().checked(args(json!({ "query": "q", "text": s })));
        let text = "One\r\n  two  spaces\n```\ncode\n```";
        assert_eq!(checked(text.into()).unwrap()["text"], json!(text.replace('\r', "")));
        assert!(checked("x".repeat(MAX_OUTGOING)).is_ok());
        assert!(checked("x".repeat(MAX_OUTGOING + 1)).is_err());
        assert!(checked("hid\u{200B}den".into()).is_err());
        assert!(tool().checked(args(json!({ "query": "q", "text": ["a"] }))).is_err());
    }

    #[test]
    fn the_schema_says_what_the_tool_takes() {
        let schema = Value::Object(tool().input_schema());
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["required"], json!(["query"]));
        assert_eq!(schema["additionalProperties"], json!(false));
        assert_eq!(schema["properties"]["limit"]["maximum"], json!(50));
        assert_eq!(schema["properties"]["sort"]["enum"], json!(["new", "old"]));
        assert_eq!(schema["properties"]["query"]["type"], "array");
        assert_eq!(schema["properties"]["chat"]["description"], "The chat");
        // A list of choices has each once, and no more of them than any list.
        assert_eq!(schema["properties"]["kinds"]["maxItems"], json!(2));
        let mut wide = tool().params.remove(5);
        wide.kind = ParamKind::Choices {
            values: (0..crate::limits::MAX_CHOICES).map(|i| format!("v{i}")).collect(),
        };
        assert_eq!(wide.schema()["maxItems"], json!(MAX_ARGUMENT_ITEMS));
    }

    #[test]
    fn only_declared_arguments_of_their_kinds_pass() {
        let good = tool()
            .checked(args(json!({
                "query": "login", "chat": null, "limit": "7", "deep": true, "sort": "old", "kinds": ["b", "b", "a"]
            })))
            .unwrap();
        assert_eq!(
            Value::Object(good.clone()),
            json!({"query": ["login"], "limit": 7, "deep": true, "sort": "old", "kinds": ["b", "a"]})
        );
        let read = ToolArgs(good);
        assert_eq!(read.texts("query"), ["login"]);
        assert_eq!(
            (read.text("chat"), read.integer("limit"), read.flag("deep")),
            (None, Some(7), true)
        );
        for bad in [
            json!({}),
            json!({"query": ["x"], "other": 1}),
            json!({"query": 5}),
            json!({"query": [5]}),
            json!({"query": ["x"], "limit": 0}),
            json!({"query": ["x"], "limit": 1.5}),
            json!({"query": ["x"], "limit": u64::MAX}),
            json!({"query": ["x"], "limit": 1e300}),
            json!({"query": ["x"], "deep": "yes"}),
            json!({"query": ["x"], "sort": "random"}),
            json!({"query": ["x"], "kinds": ["c"]}),
            json!({"query": vec!["x"; MAX_ARGUMENT_ITEMS + 1]}),
            json!({"query": ["x"], "chat": "a".repeat(MAX_ARGUMENT + 1)}),
        ] {
            assert!(tool().checked(args(bad.clone())).is_err(), "{bad}");
        }
        // Choices are counted once each.
        let twice = tool().checked(args(json!({"query": "q", "kinds": vec!["a"; MAX_ARGUMENT_ITEMS + 1]})));
        assert_eq!(twice.unwrap()["kinds"], json!(["a"]));
        // Hidden characters of an argument do not reach the plugin.
        let hidden = tool().checked(args(json!({"query": ["a\u{202E}b\u{200B}"]}))).unwrap();
        assert_eq!(hidden["query"], json!(["ab"]));
    }

    #[test]
    fn a_prompt_is_filled_once() {
        let prompt = PromptDecl {
            name: "p".into(),
            title: "P".into(),
            description: String::new(),
            params: vec![
                PromptParam {
                    name: "task".into(),
                    description: String::new(),
                    required: true,
                },
                PromptParam {
                    name: "chats".into(),
                    description: String::new(),
                    required: false,
                },
            ],
            text: "Do {task} in {chats}. Keep {this} and {".into(),
            when: None,
        };
        assert_eq!(
            prompt.filled(&args(json!({"task": "{chats}"}))).unwrap(),
            "Do {chats} in . Keep {this} and {"
        );
        assert!(prompt.filled(&args(json!({}))).is_err());
        assert!(prompt.filled(&args(json!({"task": "x", "other": "y"}))).is_err());
        assert!(prompt.filled(&args(json!({"task": 1}))).is_err());
        // Too long, it is refused: cut, it would lose its end with no word of it.
        assert!(prompt.filled(&args(json!({"task": "x".repeat(MAX_ARGUMENT)}))).is_ok());
        assert!(
            prompt
                .filled(&args(json!({"task": "x".repeat(MAX_ARGUMENT + 1)})))
                .is_err()
        );
        // However often it names a parameter, what it gets to is bounded.
        let many = PromptDecl {
            text: "{task}".repeat(1000),
            ..prompt
        };
        let long = "\u{1F600}".repeat(MAX_ARGUMENT);
        assert!(many.filled(&args(json!({"task": "short"}))).is_ok());
        assert!(many.filled(&args(json!({"task": long}))).is_err());
    }

    #[test]
    fn names_are_plain() {
        assert!(tool_name_ok("find_discussions2"));
        for bad in ["", "Find", "2find", "find-it", "find it", "найти", &"a".repeat(33)] {
            assert!(!tool_name_ok(bad), "{bad}");
        }
    }
}
