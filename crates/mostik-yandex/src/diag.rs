//! Content-free diagnostics: response structure (keys and types) and identifier patterns.
//! Used to check protocol parsing without storing any conversation.

use serde_json::{Map, Value, json};

/// JSON structure: objects become keys with types, arrays become a length and the merged item structure.
pub fn shape(v: &Value) -> Value {
    shape_depth(v, 0)
}

fn shape_depth(v: &Value, depth: usize) -> Value {
    if depth > 8 {
        return json!("…");
    }
    match v {
        Value::Null => json!("null"),
        Value::Bool(_) => json!("bool"),
        Value::Number(_) => json!("number"),
        Value::String(_) => json!("string"),
        Value::Array(items) => {
            let mut merged = Value::Null;
            for item in items.iter().take(50) {
                merged = merge(merged, shape_depth(item, depth + 1));
            }
            json!({ "len": items.len(), "item": merged })
        }
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, val) in map {
                out.insert(k.clone(), shape_depth(val, depth + 1));
            }
            Value::Object(out)
        }
    }
}

fn merge(a: Value, b: Value) -> Value {
    match (a, b) {
        (Value::Null, b) => b,
        (Value::Object(mut a), Value::Object(b)) => {
            for (k, v) in b {
                let merged = merge(a.remove(&k).unwrap_or(Value::Null), v);
                a.insert(k, merged);
            }
            Value::Object(a)
        }
        (a, _) => a,
    }
}

/// Identifier pattern: alphanumeric runs are replaced by their class,
/// for example `0/0/<hex36>` or `<hex36>_<hex36>`.
pub fn id_pattern(id: &str) -> String {
    let mut out = String::new();
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.is_empty() {
            return;
        }
        if run.len() <= 2 && run.chars().all(|c| c.is_ascii_digit()) {
            out.push_str(run);
        } else if run.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
            out.push_str(&format!("<hex{}>", run.len()));
        } else {
            out.push_str(&format!("<str{}>", run.len()));
        }
        run.clear();
    };
    for ch in id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' {
            run.push(ch);
        } else {
            flush(&mut run, &mut out);
            out.push(ch);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// Whether `MOSTIK_PUSH_LOG=<file>` asks for a traffic log (protocol research only: the file
/// holds message texts and names). Debug builds only: a release build does not read the variable.
pub fn traffic_logging() -> bool {
    #[cfg(debug_assertions)]
    {
        traffic_file().is_some()
    }
    #[cfg(not(debug_assertions))]
    false
}

#[cfg(debug_assertions)]
fn open_log(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.create(true).append(true).open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if file.metadata()?.permissions().mode() & 0o077 != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "traffic log permissions allow group or other access, use mode 0600",
            ));
        }
    }
    Ok(file)
}

#[cfg(debug_assertions)]
fn traffic_file() -> Option<&'static std::sync::Mutex<std::fs::File>> {
    use std::sync::{Mutex, OnceLock};
    static LOG: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();
    LOG.get_or_init(|| {
        let path = std::env::var_os("MOSTIK_PUSH_LOG")?;
        open_log(path.as_ref())
            .inspect_err(|e| eprintln!("MOSTIK_PUSH_LOG disabled: {e}"))
            .ok()
            .map(Mutex::new)
    })
    .as_ref()
}

/// Appends one record to the traffic log, with the time in ms; does nothing without one (see
/// [`traffic_logging`]).
pub fn traffic_log(record: Value) {
    #[cfg(debug_assertions)]
    if let Some(log) = traffic_file() {
        use std::io::Write as _;
        let mut record = record;
        record["t"] = json!(crate::clock::now_ms());
        let line = format!("{record}\n");
        if let Ok(mut file) = log.lock() {
            let _ = file.write_all(line.as_bytes());
        }
    }
    #[cfg(not(debug_assertions))]
    let _ = record;
}

/// A short sample of a frame that could not be decoded.
pub fn hex_sample(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut sample = String::new();
    for byte in bytes.iter().take(256) {
        let _ = write!(sample, "{byte:02x}");
    }
    sample
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_prefix_of_bad_frames_is_logged() {
        assert_eq!(hex_sample(&[0, 0xab]), "00ab");
        assert_eq!(hex_sample(&[255; 1024]), "ff".repeat(256));
    }

    // A child process tests the real variable without changing the environment of other tests.
    #[test]
    fn traffic_log_environment() {
        const CHILD: &str = "MOSTIK_TRAFFIC_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            assert_eq!(traffic_logging(), cfg!(debug_assertions));
            traffic_log(json!({ "body": "a message" }));
            return;
        }
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "diag::tests::traffic_log_environment", "--nocapture"])
            .env(CHILD, "1")
            .env("MOSTIK_PUSH_LOG", &path)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success()
                && stdout
                    .lines()
                    .any(|line| line.starts_with("test result: ok. 1 passed;")),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let written = std::fs::read_to_string(&path);
        let _ = std::fs::remove_file(&path);
        if cfg!(debug_assertions) {
            assert!(written.unwrap().contains("a message"));
        } else {
            assert_eq!(written.unwrap_err().kind(), std::io::ErrorKind::NotFound);
        }
    }

    #[cfg(all(unix, debug_assertions))]
    #[test]
    fn traffic_logs_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let file = open_log(&path).unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        file.set_permissions(std::fs::Permissions::from_mode(0o644)).unwrap();
        let error = open_log(&path).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("0600"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn shape_hides_values_and_merges_items() {
        let v = json!({"a": "secret", "list": [{"x": 1}, {"y": true}]});
        assert_eq!(
            shape(&v),
            json!({"a": "string", "list": {"len": 2, "item": {"x": "number", "y": "bool"}}})
        );
    }

    #[test]
    fn id_patterns() {
        assert_eq!(id_pattern("0/0/00000000-0000-4000-8000-000000000001"), "0/0/<hex36>");
        assert_eq!(id_pattern("abc_def"), "<hex3>_<hex3>");
        assert_eq!(id_pattern("chat_x9"), "<str4>_<str2>");
    }
}
