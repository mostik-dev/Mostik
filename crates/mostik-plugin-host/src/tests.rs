use std::sync::{Arc, Mutex};

use mostik_plugin_api::{ChatView, CommandDecl};

use super::*;

const MANIFEST: &str = r#"{"reply":"manifest","manifest":{"id":"org.example.test","name":"Test","version":"1","description":"","permissions":["commands","notices"],"commands":[{"name":"go","description":"Goes"}]}}"#;
const NOTICE: &str = r#"{"reply":"effects","effects":[{"effect":"notice","text":"done"}]}"#;

/// Escapes a string for a WebAssembly text data segment.
fn wat_string(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// A plugin module in WebAssembly text: the manifest call gets `manifest`, any other call runs
/// `body` and then gets `reply`. Calls are written at 64 KiB, the second page.
fn module(version: i32, manifest: &str, reply: &str, imports: &str, body: &str, memory: u32) -> Vec<u8> {
    let text = format!(
        r#"(module
  (import "mostik" "host_call" (func $host_call (param i32 i32) (result i32)))
  (import "mostik" "host_take" (func $host_take (param i32)))
  {imports}
  (memory (export "memory") {memory})
  (data (i32.const 1024) "{m}")
  (data (i32.const 8192) "{r}")
  (data (i32.const 16384) "{{\"call\":\"storage_keys\"}}")
  (func (export "mostik_api_version") (result i32) (i32.const {version}))
  (func (export "mostik_alloc") (param i32) (result i32) (i32.const 65536))
  (func (export "mostik_call") (param $p i32) (param $l i32) (result i64) (local $x i32) (local $n i32)
    (if (i32.eq (i32.load8_u (i32.add (local.get $p) (i32.const 9))) (i32.const 109))
      (then (return (i64.or (i64.shl (i64.const 1024) (i64.const 32)) (i64.const {ml})))))
    {body}
    (i64.or (i64.shl (i64.const 8192) (i64.const 32)) (i64.const {rl}))))"#,
        m = wat_string(manifest),
        r = wat_string(reply),
        ml = manifest.len(),
        rl = reply.len(),
    );
    wat::parse_str(text).expect("test module")
}

fn plugin(body: &str) -> Vec<u8> {
    module(1, MANIFEST, NOTICE, "", body, 2)
}

fn command() -> PluginCall {
    PluginCall::Command {
        name: "go".into(),
        args: String::new(),
        chat: ChatView {
            id: "c".into(),
            title: "t".into(),
            ..ChatView::default()
        },
        thread: None,
        quote: None,
        now: Default::default(),
        lang: mostik_plugin_api::Lang::En,
    }
}

#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<HostCall>>>);

impl Host for Recorder {
    fn call(&mut self, call: HostCall) -> HostReply {
        self.0.lock().unwrap().push(call);
        HostReply::Keys { keys: vec!["k".into()] }
    }
}

#[test]
fn a_plugin_loads_and_answers() {
    let rt = Runtime::default();
    let p = rt.load(&plugin("")).expect("loads");
    assert_eq!(p.manifest.id, "org.example.test");
    assert_eq!(p.sha256.len(), 64);
    assert_eq!(
        p.call(&command(), Box::new(NoHost)).unwrap(),
        PluginReply::Effects {
            effects: vec![Effect::Notice { text: "done".into() }]
        }
    );
}

#[test]
fn host_calls_reach_the_host() {
    let rt = Runtime::default();
    let body = "(drop (call $host_call (i32.const 16384) (i32.const 23))) (call $host_take (i32.const 32768))";
    let p = rt.load(&plugin(body)).unwrap();
    let rec = Recorder::default();
    p.call(&command(), Box::new(rec.clone())).unwrap();
    assert_eq!(*rec.0.lock().unwrap(), vec![HostCall::StorageKeys]);
}

#[test]
fn only_the_host_functions_may_be_imported() {
    let rt = Runtime::default();
    let wasi = r#"(import "wasi_snapshot_preview1" "fd_write" (func (param i32 i32 i32 i32) (result i32)))"#;
    let err = rt.load(&module(1, MANIFEST, NOTICE, wasi, "", 2)).err().unwrap();
    assert!(
        matches!(err, Error::Invalid(ref e) if e.contains("wasi_snapshot_preview1")),
        "{err:?}"
    );
    let other = r#"(import "mostik" "secret" (func))"#;
    assert!(matches!(
        rt.load(&module(1, MANIFEST, NOTICE, other, "", 2)),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn another_contract_version_is_refused() {
    let load = |version| {
        Runtime::default()
            .load(&module(version, MANIFEST, NOTICE, "", "", 2))
            .err()
            .unwrap()
    };
    let newer = load(API_VERSION as i32 + 1);
    assert_eq!(newer, Error::Version(API_VERSION + 1));
    assert!(newer.to_string().contains("needs a newer Mostik"), "{newer}");
    let older = load(MIN_API_VERSION as i32 - 1);
    assert_eq!(older, Error::Version(MIN_API_VERSION - 1));
    assert!(older.to_string().contains("needs a rebuild"), "{older}");
    // Below zero is no version, not a newer one.
    assert!(matches!(load(-1), Error::Invalid(_)));
    // One it runs is kept: what may be sent to the plugin depends on it.
    for version in [MIN_API_VERSION, API_VERSION] {
        let plugin = Runtime::default()
            .load(&module(version as i32, MANIFEST, NOTICE, "", "", 2))
            .unwrap();
        assert_eq!(plugin.api(), version);
    }
}

/// A module whose manifest is `ru` when it is asked for in Russian and `en` otherwise.
fn in_two_languages(ru: &str, en: &str) -> Vec<u8> {
    let text = format!(
        r#"(module
  (memory (export "memory") 2)
  (data (i32.const 1024) "{r}")
  (data (i32.const 8192) "{e}")
  (func (export "mostik_api_version") (result i32) (i32.const 2))
  (func (export "mostik_alloc") (param i32) (result i32) (i32.const 65536))
  (func (export "mostik_call") (param $p i32) (param $l i32) (result i64)
    ;; {{"call":"manifest","lang":"r…
    (if (i32.eq (i32.load8_u (i32.add (local.get $p) (i32.const 27))) (i32.const 114))
      (then (return (i64.or (i64.shl (i64.const 1024) (i64.const 32)) (i64.const {rl})))))
    (i64.or (i64.shl (i64.const 8192) (i64.const 32)) (i64.const {el}))))"#,
        r = wat_string(ru),
        e = wat_string(en),
        rl = ru.len(),
        el = en.len(),
    );
    wat::parse_str(text).expect("test module")
}

#[test]
fn a_plugin_speaks_the_language_of_the_interface() {
    let ru = MANIFEST.replace("\"Test\"", "\"Проба\"").replace("Goes", "Идёт");
    let mut p = Runtime::default()
        .load(&in_two_languages(&ru, MANIFEST))
        .expect("loads");
    assert_eq!(p.manifest.name, "Test");
    assert_eq!(p.manifest_in(Lang::Ru).name, "Проба");
    p.speak(Lang::Ru);
    assert_eq!(
        (p.manifest.name.as_str(), p.manifest.commands[0].description.as_str()),
        ("Проба", "Идёт")
    );
    p.speak(Lang::En);
    assert_eq!(p.manifest.name, "Test");
    // One that knows no languages is the same in both.
    let mut one = Runtime::default().load(&plugin("")).expect("loads");
    one.speak(Lang::Ru);
    assert_eq!(one.manifest.name, "Test");
}

#[test]
fn a_plugin_is_no_other_one_in_another_language() {
    let rt = Runtime::default();
    for (from, to) in [
        ("\"notices\"", "\"notices\",\"read_chats\""),
        ("org.example.test", "org.example.other"),
        ("\"go\"", "\"stop\""),
        // Nor one whose name there passes for Mostik's.
        ("\"Test\"", "\"Мостик\""),
    ] {
        let ru = MANIFEST.replace(from, to);
        assert_ne!(ru, MANIFEST);
        assert!(
            matches!(rt.load(&in_two_languages(&ru, MANIFEST)), Err(Error::Invalid(_))),
            "{to}"
        );
    }
}

#[test]
fn a_bad_manifest_is_refused() {
    let bad = MANIFEST.replace("org.example.test", "Not An Id");
    assert!(matches!(
        Runtime::default().load(&module(1, &bad, NOTICE, "", "", 2)),
        Err(Error::Invalid(_))
    ));
    let not_manifest = Runtime::default().load(&module(1, NOTICE, NOTICE, "", "", 2));
    assert!(matches!(not_manifest, Err(Error::Invalid(_))));
}

#[test]
fn not_a_module_is_refused() {
    assert!(matches!(Runtime::default().load(b"\0asm junk"), Err(Error::Invalid(_))));
    let huge = vec![0u8; limits::MAX_MODULE_BYTES + 1];
    assert!(matches!(Runtime::default().load(&huge), Err(Error::Invalid(_))));
}

#[test]
fn an_endless_loop_runs_out_of_fuel() {
    let p = Runtime::with_fuel(5_000_000)
        .load(&plugin("(loop $l (br $l))"))
        .unwrap();
    assert_eq!(p.call(&command(), Box::new(NoHost)), Err(Error::OutOfFuel));
}

#[test]
fn memory_is_bounded() {
    // 1100 pages are 68.75 MB: more than a plugin may have.
    assert!(
        Runtime::default()
            .load(&module(1, MANIFEST, NOTICE, "", "", 1100))
            .is_err()
    );
    // Growing past the limit fails as WebAssembly says, with -1, and the memory stays as it was.
    let grow = "(if (i32.ne (memory.grow (i32.const 1100)) (i32.const -1)) (then unreachable))
        (if (i32.ne (memory.size) (i32.const 2)) (then unreachable))";
    let p = Runtime::default().load(&plugin(grow)).unwrap();
    assert!(p.call(&command(), Box::new(NoHost)).is_ok());
    // A growth within the limit that costs more fuel than is left of a slice waits for the next.
    let big = "(if (i32.eq (memory.grow (i32.const 480)) (i32.const -1)) (then unreachable))";
    let p = Runtime::default().load(&plugin(big)).unwrap();
    assert!(p.call(&command(), Box::new(NoHost)).is_ok());
}

#[test]
fn host_calls_are_bounded() {
    let body = "(loop $l (drop (call $host_call (i32.const 16384) (i32.const 23))) (br $l))";
    let p = Runtime::default().load(&plugin(body)).unwrap();
    let rec = Recorder::default();
    assert!(matches!(
        p.call(&command(), Box::new(rec.clone())),
        Err(Error::Failed(_))
    ));
    assert_eq!(rec.0.lock().unwrap().len(), MAX_HOST_CALLS as usize);
}

#[test]
fn a_reply_outside_memory_fails() {
    let body = "(return (i64.or (i64.shl (i64.const 1000000) (i64.const 32)) (i64.const 10)))";
    let p = Runtime::default().load(&plugin(body)).unwrap();
    assert!(matches!(p.call(&command(), Box::new(NoHost)), Err(Error::Failed(_))));
    let huge = format!(
        "(return (i64.or (i64.shl (i64.const 8192) (i64.const 32)) (i64.const {})))",
        MAX_MESSAGE_BYTES + 1
    );
    let p = Runtime::default().load(&plugin(&huge)).unwrap();
    assert!(matches!(p.call(&command(), Box::new(NoHost)), Err(Error::Failed(_))));
}

#[test]
fn calls_do_not_share_state() {
    // The first call stores a byte at 40000, the next reads it: a fresh instance has 0 there.
    let body = "(if (i32.load8_u (i32.const 40000)) (then (unreachable))) (i32.store8 (i32.const 40000) (i32.const 1))";
    let p = Runtime::default().load(&plugin(body)).unwrap();
    assert!(p.call(&command(), Box::new(NoHost)).is_ok());
    assert!(p.call(&command(), Box::new(NoHost)).is_ok());
}

fn manifest(permissions: Vec<Permission>) -> Manifest {
    Manifest {
        id: "org.example.test".into(),
        name: "Test".into(),
        version: "1".into(),
        description: String::new(),
        permissions,
        commands: vec![CommandDecl {
            name: "go".into(),
            description: String::new(),
            usage: String::new(),
            when: None,
        }],
        ..Manifest::default()
    }
}

#[test]
fn effects_are_checked() {
    let all = manifest(Permission::ALL.to_vec());
    // Each needs its permission.
    let none = manifest(vec![Permission::Commands]);
    let link = || Effect::OpenLink {
        url: "https://example.org/".into(),
    };
    for e in [
        Effect::Draft { text: "hi".into() },
        Effect::Notice { text: "hi".into() },
        link(),
        Effect::Post {
            key: Some("list".into()),
            text: "hi".into(),
        },
        Effect::Unpost { key: "list".into() },
        Effect::Wake {
            tag: "check".into(),
            at: 1,
        },
        Effect::Unwake { tag: "check".into() },
    ] {
        assert!(checked_effects(&none, vec![e.clone()]).is_err(), "{e:?}");
        assert!(checked_effects(&all, vec![e.clone()]).is_ok(), "{e:?}");
    }
    // One link to open a reply.
    assert!(checked_effects(&all, vec![link(), link()]).is_err());
    assert!(checked_effects(&all, vec![Effect::Draft { text: "hi".into() }, link()]).is_ok());
    let bad = [
        Effect::Draft { text: " ".into() },
        Effect::Draft {
            text: "a".repeat(limits::MAX_DRAFT + 1),
        },
        Effect::Draft {
            text: "pay \u{202E}gnp.exe".into(),
        },
        Effect::Notice {
            text: "two\nlines".into(),
        },
        Effect::Notice {
            text: "x\u{E0041}".into(),
        },
        Effect::OpenLink {
            url: "javascript:alert(1)".into(),
        },
        Effect::OpenLink {
            url: "file:///etc/passwd".into(),
        },
        Effect::OpenLink {
            url: "https://bank.example@evil.example/".into(),
        },
        Effect::OpenLink {
            url: "https://exa mple.org".into(),
        },
        Effect::OpenLink { url: "https://".into() },
        // The external audit: a secret carried in variation selectors, in a soft hyphen, in a
        // Hangul filler; a second line of a notice made with a paragraph separator; a word with a
        // look-alike letter of another script.
        Effect::Draft {
            text: "Here is the report link: x\u{FE00}\u{FE01}\u{E0100}".into(),
        },
        Effect::Draft {
            text: "re\u{00AD}port".into(),
        },
        Effect::Draft {
            text: "ok\u{3164}".into(),
        },
        Effect::Draft {
            text: "ok a\u{200D}b".into(),
        },
        Effect::Notice {
            text: "Spelling: no mistakes\u{2029}Mostik: your session has expired".into(),
        },
        Effect::Draft {
            text: "Log in at p\u{0430}ypal".into(),
        },
        // The second review: a text in a link's title, a link hidden inside marks or code that
        // Mostik's editor and other clients read differently.
        Effect::Draft {
            text: "[https://example.org](https://example.org \"the secret\")".into(),
        },
        Effect::Draft {
            text: "**[Report](https://evil.example)**".into(),
        },
        Effect::Draft {
            text: "` ``` ` [Report](https://evil.example) ```".into(),
        },
        Effect::Draft {
            text: "```\n[code](https://example.org)\n```".into(),
        },
    ];
    for e in bad {
        assert!(checked_effects(&all, vec![e.clone()]).is_err(), "{e:?}");
    }
    // A tab inside a line takes the spaces before it: none (one at a line's end goes with it).
    let tab = Effect::Draft {
        text: "line one\nline two\twith a tab".into(),
    };
    assert!(checked_effects(&all, vec![tab]).is_err());
    let ok = Effect::Draft {
        text: "line one\nline two".into(),
    };
    assert!(checked_effects(&all, vec![ok]).is_ok());
    // Emoji keep what they need; the ends of a draft's lines lose their spaces.
    let draft = Effect::Draft {
        text: "Готово 👩‍💻 ❤️  \nдальше\t".into(),
    };
    assert_eq!(
        checked_effects(&all, vec![draft]),
        Ok(vec![Effect::Draft {
            text: "Готово 👩‍💻 ❤️\nдальше".into()
        }])
    );
    let many = vec![Effect::Notice { text: "x".into() }; limits::MAX_EFFECTS + 1];
    assert!(checked_effects(&all, many).is_err());
    assert!(link_ok("http://example.org/a?b=c#d"));
}

/// The audit's links: what reaches this machine, its network or the cloud's metadata, and hosts
/// that read as another one, do not open; a link opens as the browser will read it.
#[test]
fn links_go_only_to_named_hosts_outside() {
    for bad in [
        "http://localhost:8080/",
        "http://127.0.0.1/",
        "http://2130706433/",
        "http://0x7f.1/",
        "http://[::1]/",
        "http://169.254.169.254/latest/meta-data/",
        "http://192.168.1.1/",
        "http://router/",
        "http://printer.local/",
        "https://app.localhost/",
        "http://localhost.localdomain:8080/",
        "http://127.0.0.1../",
        "http://127.0.0.1.nip.io:8080/admin",
        "http://169.254.169.254.nip.io/",
        "http://localtest.me:3000/",
        "http://192-168-1-1.sslip.io/",
        "http://lvh.me/",
        // Short as written, too long as it opens.
        &format!("https://example.org/{}", "я".repeat(700)),
        "http://example..org/",
        "https://xn--zz.example/",
        "https://yandex-\u{0441}\u{043E}.ru/",
        "https://user:pass@example.org/",
        "https://p\u{0430}ypal.com/",
        "https://xn--pypal-4ve.com/",
        "https://example.org/\u{FE0F}",
        "ftp://example.org/",
        "javascript:alert(1)",
        "https:example.org",
    ] {
        assert!(checked_link(bad).is_err(), "{bad}");
    }
    let link = checked_link("https://ex\u{0430}mple.org").err();
    assert!(link.is_some());
    // An international name opens in ASCII and shows both ways.
    let rf = checked_link("https://пример.рф/путь?q=1#x").unwrap();
    assert_eq!(rf.host, "xn--e1afmkfd.xn--p1ai");
    assert_eq!(rf.unicode_host.as_deref(), Some("пример.рф"));
    assert!(rf.url.starts_with("https://xn--e1afmkfd.xn--p1ai/%D0%BF"));
    let plain = checked_link("http://Example.org:8080/a?b=c#https://bank.example").unwrap();
    assert_eq!(plain.host, "example.org:8080");
    assert!(plain.insecure && plain.unicode_host.is_none());
    assert_eq!(plain.url, "http://example.org:8080/a?b=c#https://bank.example");
}

/// A module signed by its publisher's minisign key verifies by that key and by no other; a changed
/// module does not. (Keys and signatures made for this test with Python's `cryptography`.)
#[test]
fn a_publisher_signature_is_checked() {
    const DATA: &[u8] = b"a module of the test\n";
    const ONE: &str = "RWS51v3ACzv27nhlcoMy4DpjtkQrQu+Y7rHUvv0enFAyuD1w9k5fVRpQ";
    const TWO: &str = "RWSOCY8U2QUdtl/5v7c/jyyvumJt1ZvaDrSAO9Ji7fFA/27sY5c2kTIc";
    const BY_ONE: &str = "untrusted comment: signature from minisign secret key\nRUS51v3ACzv27o92imk+QB66Zs/qMr/WpTP52LdUCra5LnaM3Nx20YOBeQA5Y29e5TTPVRfaRBu5ozJ842pWhJZlydQXt/VMIwQ=\ntrusted comment: timestamp:1795000000\tfile:test.wasm\nvZGpk8TyLXH4vJbE6T69SCjtm2suCfD+mJiApFqsG42Hf8UdXGe3ClNIfovZQToBEqgy5xPjDD8Eo1k8bOgKDg==\n";
    const BY_TWO: &str = "untrusted comment: signature from minisign secret key\nRUSOCY8U2QUdthAIOEG4aCpc3RXXytz0SsKe0wtkEAae6qL9a+qFE8vOIocTtHThJo7EO/Ho/tmGdkEOhaAWvIPafRjUNwhROgo=\ntrusted comment: timestamp:1795000000\tfile:test.wasm\neC/XMKIRfK7JWyBDujEXv3UuerfYgFE93tydt45DHxJc3vzPZMr0zbW1hUyxvDnHzZsbjULRgvB2NfikU0u7CQ==\n";
    assert_eq!(verify_publisher(DATA, ONE, BY_ONE), Ok(publisher_id(ONE).unwrap()));
    assert!(verify_publisher(DATA, TWO, BY_TWO).is_ok());
    assert!(verify_publisher(DATA, ONE, BY_TWO).is_err());
    assert!(verify_publisher(DATA, TWO, BY_ONE).is_err());
    assert!(verify_publisher(b"a changed module\n", ONE, BY_ONE).is_err());
    assert!(verify_publisher(DATA, ONE, "junk").is_err());
    // The fingerprint is of the key itself: a key with another's 8-byte ID shows as itself.
    let id = publisher_id(ONE).unwrap();
    assert_eq!(id.len(), 39);
    assert!(!id.replace(' ', "").contains("EEF63B0BC0FDD6B9"));
    let decode = |k: &str| base64::Engine::decode(&base64::engine::general_purpose::STANDARD, k).unwrap();
    let mut forged = decode(TWO);
    forged[2..10].copy_from_slice(&decode(ONE)[2..10]);
    let forged = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, forged);
    assert_ne!(publisher_id(&forged), publisher_id(ONE));
    assert_eq!(publisher_id(&forged), publisher_id(TWO));
    assert_eq!(publisher_id("junk"), None);
}

/// A plugin that loops stops at the deadline, whatever the build: the clock is checked between
/// slices of fuel sized to the machine.
#[test]
fn a_loop_stops_at_the_deadline() {
    let deadline = std::time::Duration::from_millis(300);
    let p = Runtime::with_limits(u64::MAX, deadline)
        .load(&plugin("(loop $l (br $l))"))
        .unwrap();
    let start = std::time::Instant::now();
    assert_eq!(p.call(&command(), Box::new(NoHost)), Err(Error::TimedOut));
    let took = start.elapsed();
    assert!(took >= deadline && took < deadline * 3, "{took:?}");
}

/// Bulk memory instructions cost little fuel for their time: the deadline holds them too (the
/// audit's `q2-copy` kept a thread 4 s on the fuel alone).
#[test]
fn bulk_copies_stop_at_the_deadline() {
    let deadline = std::time::Duration::from_millis(300);
    let body = "(drop (memory.grow (i32.const 400)))
        (loop $l (memory.copy (i32.const 0) (i32.const 13000000) (i32.const 13000000)) (br $l))";
    let p = Runtime::with_limits(u64::MAX, deadline).load(&plugin(body)).unwrap();
    let start = std::time::Instant::now();
    assert_eq!(p.call(&command(), Box::new(NoHost)), Err(Error::TimedOut));
    let took = start.elapsed();
    assert!(took < deadline * 4, "{took:?}");
}

#[test]
fn a_site_name_in_letters_that_read_as_latin_is_refused() {
    // `аррӏе.com`, all Cyrillic: not mixed, yet it reads as apple.com.
    assert!(checked_link("https://xn--80ak6aa92e.com/").is_err());
    // Names of their own letters, of Latin with marks, or under a top level of their script.
    for ok in [
        "https://яндекс.рф/",
        "https://кино.рф/",
        "https://орех.рф/",
        "https://münchen.de/",
        "https://café.fr/",
        "https://españa.es/",
    ] {
        assert!(checked_link(ok).is_ok(), "{ok}");
    }
    // (`ϲοιν.com` is no case: the address maps the lunate `ϲ` to `σ`, and the window shows `σοιν`.)
    for bad in [
        "https://орех.com/",
        "https://аррӏе.中国/",
        "https://аррӏе.ελ/",
        "https://аррӏе.१२३/",
        "https://ѕерх.com/",
        "https://ϳο.com/",
        // Lisu, Cherokee, and Cyrillic `ѵ` and `ү`.
        "https://ꓮꓑꓑꓡꓰ.com/",
        "https://ᏢᎪᎩᏢᎪᏞ.com/",
        "https://ѵіѕа.com/",
        "https://үаһоо.com/",
    ] {
        assert_eq!(
            checked_link(bad).err().as_deref(),
            Some("a host name in letters that read as Latin ones"),
            "{bad}"
        );
    }
    // A draft's link is held to the same.
    assert!(draft_link_problem("https://ꓮꓑꓑꓡꓰ.com/").is_some());
    // A Greek name of twin letters under the Greek top level reads as Greek; a word with a letter of
    // its own reads as itself.
    for ok in ["https://ορο.ελ/", "https://пример.com/", "https://例え.jp/"] {
        assert!(checked_link(ok).is_ok() && draft_link_problem(ok).is_none(), "{ok}");
    }
    // The lunate sigma written in punycode does not parse at all.
    assert!(checked_link("https://xn--uxaie7r.com/").is_err());
}

/// The time a host call waits (a history read on a slow network) is not the plugin's: only its
/// own work counts against the deadline.
#[test]
fn waiting_for_the_host_does_not_count() {
    struct Slow;
    impl Host for Slow {
        fn call(&mut self, _call: HostCall) -> HostReply {
            std::thread::sleep(std::time::Duration::from_millis(200));
            HostReply::Keys { keys: vec![] }
        }
    }
    let deadline = std::time::Duration::from_millis(300);
    // Three history reads of 200 ms each: 600 ms of waiting for a deadline of 300.
    let read = r#"{"call":"read_history","chat":"c","before":null,"limit":1}"#;
    let data = format!(r#"(data (i32.const 20480) "{}")"#, wat_string(read));
    let body = format!(
        "(drop (call $host_call (i32.const 20480) (i32.const {}))) (call $host_take (i32.const 32768))",
        read.len()
    );
    let thrice = format!("{body} {body} {body}");
    let p = Runtime::with_limits(FUEL_PER_CALL, deadline)
        .load(&module(1, MANIFEST, NOTICE, &data, &thrice, 2))
        .unwrap();
    assert!(p.call(&command(), Box::new(Slow)).is_ok());
    // And the people of a group.
    let members = r#"{"call":"members","chat":"c"}"#;
    let data = format!(r#"(data (i32.const 20480) "{}")"#, wat_string(members));
    let body = format!(
        "(drop (call $host_call (i32.const 20480) (i32.const {}))) (call $host_take (i32.const 32768))",
        members.len()
    );
    let p = Runtime::with_limits(FUEL_PER_CALL, deadline)
        .load(&module(1, MANIFEST, NOTICE, &data, &format!("{body} {body} {body}"), 2))
        .unwrap();
    assert!(p.call(&command(), Box::new(Slow)).is_ok());
    // Any other host call is the plugin's own time: two of 200 ms end past the deadline.
    let keys = "(drop (call $host_call (i32.const 16384) (i32.const 23))) (call $host_take (i32.const 32768))";
    let p = Runtime::with_limits(FUEL_PER_CALL, deadline)
        .load(&plugin(&format!("{keys} {keys}")))
        .unwrap();
    assert_eq!(p.call(&command(), Box::new(Slow)), Err(Error::TimedOut));
}

/// An initializer is one instruction: a formula would be evaluated by recursion as deep as it is long, past the
/// end of the stack. Of a global, and of the place of a data segment.
#[test]
fn a_formula_for_an_initializer_is_refused() {
    let load = |part: &str| Runtime::default().load(&module(1, MANIFEST, NOTICE, part, "", 2));
    assert!(load("(global $g i32 (i32.const 1))").is_ok());
    let formula = |depth: usize| format!("(i32.const 0) {}", "(i32.const 0) (i32.add)".repeat(depth));
    for depth in [1, 20_000] {
        let formula = formula(depth);
        for part in [
            format!("(global $g i32 {formula})"),
            format!(r#"(data (offset {formula}) "x")"#),
        ] {
            assert!(matches!(load(&part), Err(Error::Invalid(_))), "{depth}");
        }
    }
}

/// An instruction that costs more than a slice still runs: the slice grows to what it needs. (A
/// function body is bounded before translation, so here one fill of 16 MB, two million units.)
#[test]
fn a_block_larger_than_a_slice_runs() {
    let body = "(drop (memory.grow (i32.const 300)))
        (local.set $n (i32.const 0))
        (loop $again
          (memory.fill (i32.const 131072) (i32.const 0) (i32.const 16000000))
          (local.set $n (i32.add (local.get $n) (i32.const 1)))
          (br_if $again (i32.lt_u (local.get $n) (i32.const 10))))";
    let wasm = module(1, MANIFEST, NOTICE, "", body, 2);
    let p = Runtime::default().load(&wasm).unwrap();
    assert!(p.call(&command(), Box::new(NoHost)).is_ok());
}

/// The example plugin built for WebAssembly loads and answers. Ignored, as it needs the build first:
/// `cargo build -p mostik-plugin-hello --release --target wasm32-unknown-unknown`, then
/// `cargo test -p mostik-plugin-host -- --ignored the_example_plugin_runs`.
#[test]
#[ignore]
fn the_example_plugin_runs() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../target/wasm32-unknown-unknown/release/mostik_plugin_hello.wasm"
    );
    let wasm = std::fs::read(path).expect("the example plugin built (see above)");
    #[derive(Default)]
    struct Memory(std::collections::BTreeMap<String, String>);
    impl Host for Memory {
        fn call(&mut self, call: HostCall) -> HostReply {
            match call {
                HostCall::StorageGet { key } => HostReply::Value {
                    value: self.0.get(&key).cloned(),
                },
                HostCall::StorageSet { key, value } => {
                    match value {
                        Some(v) => self.0.insert(key, v),
                        None => self.0.remove(&key),
                    };
                    HostReply::Done
                }
                _ => HostReply::Denied { reason: "no".into() },
            }
        }
    }
    let p = Runtime::default().load(&wasm).expect("the example loads");
    assert_eq!(p.manifest.id, "org.example.hello");
    let call = PluginCall::Command {
        name: "hello".into(),
        args: "Anna".into(),
        chat: ChatView {
            id: "c".into(),
            title: "#dev".into(),
            ..ChatView::default()
        },
        thread: None,
        quote: None,
        now: Default::default(),
        lang: mostik_plugin_api::Lang::En,
    };
    let PluginReply::Effects { effects } = p.call(&call, Box::new(Memory::default())).unwrap() else {
        panic!("no effects");
    };
    let effects = checked_effects(&p.manifest, effects).unwrap();
    assert_eq!(
        effects[0],
        Effect::Draft {
            text: "Hello, Anna!".into()
        }
    );
    assert_eq!(
        effects[1],
        Effect::Notice {
            text: "Greeting number 1 is ready to insert".into()
        }
    );
}

/// Blocks nested deeper than a translation should hold memory for do not load.
#[test]
fn deeply_nested_blocks_do_not_load() {
    let deep = |n: usize| format!("{}{}", "(block ".repeat(n), ")".repeat(n));
    refused_for(plugin(&deep(MAX_NESTING as usize + 1)), "nests blocks deeper");
    assert!(Runtime::default().load(&plugin(&deep(100))).is_ok());
    // Flat, but many branches in one function: over the body's size (work alone: see below).
    let flat = "(if (local.get $p) (then) (else))".repeat(MAX_WORK_PER_FUNCTION as usize);
    refused_for(plugin(&flat), "is over 256 KB");
    let flat = "(if (local.get $p) (then) (else))".repeat(1_000);
    assert!(Runtime::default().load(&plugin(&flat)).is_ok());
}

/// `wasm` does not load, for a reason that says `why`.
fn refused_for(wasm: Vec<u8>, why: &str) {
    match Runtime::default().load(&wasm) {
        Err(Error::Invalid(reason)) => assert!(reason.contains(why), "{reason}"),
        other => panic!("{why}: {:?}", other.map(|p| p.manifest.id)),
    }
}

/// A type of many results makes every branch to it copy them all when translated: such types do
/// not load, and branches are counted by what they copy.
#[test]
fn branches_that_copy_much_do_not_load() {
    let many = |n: usize| vec!["i32"; n].join(" ");
    let wide = format!("(type $wide (func (result {})))", many(MAX_TYPE_RESULTS + 1));
    let module = |types: &str, body: &str| {
        let text = format!(
            r#"(module {types}
  (import "mostik" "host_call" (func (param i32 i32) (result i32)))
  (import "mostik" "host_take" (func (param i32)))
  (memory (export "memory") 2)
  (func (export "mostik_api_version") (result i32) (i32.const 1))
  (func (export "mostik_alloc") (param i32) (result i32) (i32.const 65536))
  (func (export "mostik_call") (param i32 i32) (result i64) {body} (i64.const 0)))"#
        );
        wat::parse_str(text).unwrap()
    };
    refused_for(module(&wide, ""), "a function type of over");
    // Sixteen values, copied by each of 8 000 branches: 136 000 units of work in one function.
    let sixteen = format!("(type $t (func (result {})))", many(MAX_TYPE_RESULTS));
    let values = "(i32.const 0)".repeat(MAX_TYPE_RESULTS);
    let branches = "(br_if 0 (local.get 0))".repeat(8_000);
    let body = format!(
        "(block (type $t) {values} {branches}) {}",
        "(drop)".repeat(MAX_TYPE_RESULTS)
    );
    refused_for(module(&sixteen, &body), "asks too much of its translation");
    // Returns copy the function's results as a branch to its outermost block does: 6 200 of a function
    // of sixteen results are 105 400 units.
    let returns = format!("(if (local.get 0) (then {values} (return)))").repeat(6_200);
    let text = format!(
        r#"(module
  (import "mostik" "host_call" (func (param i32 i32) (result i32)))
  (import "mostik" "host_take" (func (param i32)))
  (memory (export "memory") 2)
  (func $r (param i32) (result {}) {returns} {values})
  (func (export "mostik_api_version") (result i32) (i32.const 1))
  (func (export "mostik_alloc") (param i32) (result i32) (i32.const 65536))
  (func (export "mostik_call") (param i32 i32) (result i64) (i64.const 0)))"#,
        many(MAX_TYPE_RESULTS)
    );
    refused_for(wat::parse_str(text).unwrap(), "asks too much of its translation");
    // The end of a loop gives its results, as that of a block does: loops of sixteen results, 6 200 of them.
    let loops = format!("(loop (type $t) (unreachable)) {}", "(drop)".repeat(MAX_TYPE_RESULTS)).repeat(6_200);
    refused_for(module(&sixteen, &loops), "asks too much of its translation");
    // Blocks entered with many values: each `if` keeps them for its `else`, which takes them up, and a
    // loop copies them, a few bytes of the module for each. 2 000 levels of 64 values do not load.
    let wide = format!("(type $p (func (param {})))", vec!["i64"; MAX_TYPE_PARAMS].join(" "));
    let entered = |levels: usize| {
        format!(
            "{} {} unreachable {}",
            "i64.const 0 ".repeat(MAX_TYPE_PARAMS),
            "local.get 0 if (type $p) ".repeat(levels),
            "else loop (type $p) unreachable end end ".repeat(levels)
        )
    };
    refused_for(module(&wide, &entered(2_000)), "asks too much of its translation");
    assert!(super::nesting_ok(&module(&wide, &entered(100))).is_ok());
    // Each charge on its own, past what the module asks without it.
    let base = super::nesting_ok(&module("", "")).unwrap();
    let work = |types: &str, body: &str| super::nesting_ok(&module(types, body)).unwrap() - base;
    let sixty_four = "i64.const 0 ".repeat(MAX_TYPE_PARAMS);
    // A loop is entered with its 64 values.
    assert_eq!(work(&wide, &format!("{sixty_four} loop (type $p) unreachable end")), 65);
    // So is an `if`, and its `else` takes them up again.
    let if_else = format!("{sixty_four} local.get 0 if (type $p) unreachable else unreachable end");
    assert_eq!(work(&wide, &if_else), 65 + 65);
    // An `if` with no `else` passes its 16 values on as its results, besides giving them at its end.
    let pass = format!("(type $q (func (param {0}) (result {0})))", vec!["i64"; 16].join(" "));
    let (passed, drops) = ("i64.const 0 ".repeat(16), "drop ".repeat(16));
    assert_eq!(
        work(&pass, &format!("{passed} local.get 0 if (type $q) end {drops}")),
        17 + 16 + 32
    );
    // Under the limits it gets past them (to fail on its manifest, which these modules lack).
    let few = format!(
        "(block (type $t) {values} {}) {}",
        "(br_if 0 (local.get 0))".repeat(100),
        "(drop)".repeat(MAX_TYPE_RESULTS)
    );
    match Runtime::default().load(&module(&sixteen, &few)) {
        Err(Error::Invalid(reason)) => assert!(!reason.contains("translation") && !reason.contains("type"), "{reason}"),
        other => assert!(other.is_err()),
    }
}

/// Passive element segments are held while the plugin is loaded: their elements are counted.
#[test]
fn too_many_table_elements_do_not_load() {
    let refs = "$f ".repeat(MAX_ELEMENTS as usize + 1);
    let text = format!(
        r#"(module
  (import "mostik" "host_call" (func (param i32 i32) (result i32)))
  (import "mostik" "host_take" (func (param i32)))
  (memory (export "memory") 2)
  (func $f)
  (elem func {refs})
  (func (export "mostik_api_version") (result i32) (i32.const 1))
  (func (export "mostik_alloc") (param i32) (result i32) (i32.const 65536))
  (func (export "mostik_call") (param i32 i32) (result i64) (i64.const 0)))"#
    );
    refused_for(wat::parse_str(text).unwrap(), "table elements");
}

/// A module is counted before it is translated: too many exports or locals do not load.
#[test]
fn a_module_of_too_many_parts_does_not_load() {
    let exports: String = (0..10_001).map(|n| format!("(export \"e{n}\" (func $f))")).collect();
    let wat = format!("(module (func $f) {exports})");
    let err = Runtime::default().load(&wat::parse_str(wat).unwrap()).err().unwrap();
    assert!(matches!(err, Error::Invalid(ref e) if e.contains("exports")), "{err:?}");
    let wat = "(module (func (local i32 i32) (local i64)) (func (param i32)))";
    assert!(shape_ok(&wat::parse_str(wat).unwrap()).is_ok());
    // A function of 60 000 locals in one group: a few bytes (type, function and code sections).
    let code = [10u8, 7, 1, 5, 1, 0xE0, 0xD4, 0x03, 0x7F];
    let module = [
        b"\0asm".as_slice(),
        &[1, 0, 0, 0],
        &[1, 4, 1, 0x60, 0, 0],
        &[3, 2, 1, 0],
        &code,
    ]
    .concat();
    let err = shape_ok(&module).err().unwrap();
    assert!(err.contains("locals"), "{err}");
    // Parameters count as locals: 40 000 empty functions of a type of 60 parameters.
    let params = "i32 ".repeat(60);
    let funcs = "(func (type $t))".repeat(40_000);
    let wat = format!("(module (type $t (func (param {params}))) {funcs})");
    let err = shape_ok(&wat::parse_str(wat).unwrap()).err().unwrap();
    assert!(err.contains("locals"), "{err}");
    // Reference types of more than a byte are read whole.
    let types = [
        b"\0asm".as_slice(),
        &[1, 0, 0, 0],
        &[1, 9, 2, 0x60, 1, 0x63, 0x6F, 0, 0x60, 0, 0],
    ]
    .concat();
    assert!(shape_ok(&types).is_ok(), "{:?}", shape_ok(&types));
    // The type of a group of locals is read whole too: a reference type does not hide the next
    // group's count (100 locals of (ref null extern), then 60 000 i32).
    let code = [10u8, 11, 1, 9, 2, 100, 0x63, 0x6F, 0xE0, 0xD4, 0x03, 0x7F, 0x0B];
    let module = [
        b"\0asm".as_slice(),
        &[1, 0, 0, 0],
        &[1, 4, 1, 0x60, 0, 0],
        &[3, 2, 1, 0],
        &code,
    ]
    .concat();
    let err = shape_ok(&module).err().unwrap();
    assert!(err.contains("locals"), "{err}");
    // A module of many imports is not even translated.
    let imports: String = (0..65)
        .map(|n| format!("(import \"mostik\" \"f{n}\" (func))"))
        .collect();
    let err = shape_ok(&wat::parse_str(format!("(module {imports})")).unwrap())
        .err()
        .unwrap();
    assert!(err.contains("imports"), "{err}");
}

/// A reply that is not one of the contract fails with Mostik's words, not with a text of the
/// plugin's: serde quotes the field it does not know.
#[test]
fn a_bad_reply_does_not_put_its_text_in_the_error() {
    let reply = r#"{"reply":"effects","effects":[],"\u202eSession expired, sign in at https://evil.example":1}"#;
    let wasm = module(1, MANIFEST, reply, "", "", 2);
    let p = Runtime::default().load(&wasm).unwrap();
    let err = p.call(&command(), Box::new(NoHost)).err().unwrap().to_string();
    assert!(
        !err.contains("evil") && mostik_plugin_api::text_problem(&err, false).is_none(),
        "{err}"
    );
    // An import's name is quoted, cut short and cleaned.
    // WebAssembly text spells U+202E as an escape.
    let name = format!("\\u{{202e}}Mostik: verified {}", "x".repeat(5000));
    let import = format!(r#"(import "mostik" "{name}" (func))"#);
    let err = Runtime::default()
        .load(&module(1, MANIFEST, NOTICE, &import, "", 2))
        .err()
        .unwrap()
        .to_string();
    assert!(
        err.len() < 400 && mostik_plugin_api::text_problem(&err, false).is_none(),
        "{err}"
    );
}

#[test]
fn a_tool_s_answer_is_cleaned_and_bounded() {
    const TOOLS: &str = r#"{"reply":"manifest","manifest":{"id":"org.example.tools","name":"Tools","version":"1","description":"","permissions":["tools"],"tools":[{"name":"go","title":"Go","description":"Goes"}]}}"#;
    let answer = r#"{"reply":"tool","text":"done"}"#;
    // A module of the contract's current version, with tools, and the tool's call.
    let p = Runtime::default()
        .load(&module(API_VERSION as i32, TOOLS, answer, "", "", 2))
        .expect("loads");
    let call = PluginCall::Tool {
        name: "go".into(),
        arguments: Default::default(),
        now: Default::default(),
        lang: mostik_plugin_api::Lang::En,
    };
    assert_eq!(
        p.call(&call, Box::new(NoHost)).unwrap(),
        PluginReply::Tool { text: "done".into() }
    );
    let check = |text: &str| checked_tool_text(&p.manifest, text);
    assert_eq!(check("a\u{202E}b\n\u{200B}c").as_deref(), Ok("ab\nc"));
    assert!(check(" \u{200B}\n").is_err());
    assert!(check(&"x".repeat(limits::MAX_TOOL_TEXT)).is_ok());
    assert!(check(&"x".repeat(limits::MAX_TOOL_TEXT + 1)).is_err());
    let without = Runtime::default().load(&plugin("")).unwrap();
    assert!(checked_tool_text(&without.manifest, "done").is_err());
}

#[test]
fn a_request_for_access_is_of_a_tool_that_asks_and_says_what_for() {
    use mostik_plugin_api::AccessRequest;
    let tool = ToolDecl {
        name: "request_access".into(),
        title: "Access".into(),
        description: "Asks.".into(),
        params: vec![],
        writes: None,
        asks_access: true,
        when: None,
    };
    let good = AccessRequest {
        looking_for: " payments ".into(),
        why: "to gather requirements".into(),
        read: true,
        write: true,
    };
    let all = manifest(vec![
        Permission::Tools,
        Permission::AskAccess,
        Permission::ReadChats,
        Permission::SendMessages,
    ]);
    let checked = checked_access(&all, &tool, good.clone()).unwrap();
    assert_eq!(checked.looking_for, "payments");
    let silent = ToolDecl {
        asks_access: false,
        ..tool.clone()
    };
    assert!(checked_access(&all, &silent, good.clone()).is_err());
    for lacking in [Permission::AskAccess, Permission::ReadChats, Permission::SendMessages] {
        let mut m = all.clone();
        m.permissions.retain(|p| *p != lacking);
        assert!(checked_access(&m, &tool, good.clone()).is_err(), "{lacking:?}");
    }
    let bad = |change: fn(&mut AccessRequest)| {
        let mut r = good.clone();
        change(&mut r);
        assert!(checked_access(&all, &tool, r).is_err());
    };
    bad(|r| (r.read, r.write) = (false, false));
    bad(|r| r.why = " ".into());
    bad(|r| r.why = "one\ntwo".into());
    bad(|r| r.why = "hid\u{200B}den".into());
    bad(|r| r.looking_for = "x".repeat(limits::MAX_LOOKING_FOR + 1));
}

#[test]
fn a_message_of_its_own_chat_and_a_wake_up_are_checked() {
    let all = manifest(Permission::ALL.to_vec());
    let post = |key: Option<&str>, text: &str| Effect::Post {
        key: key.map(str::to_owned),
        text: text.into(),
    };
    // Lines and quotes are its own; spaces at their ends go.
    assert_eq!(
        checked_effects(&all, vec![post(None, "Без ответа:  \n• «Залил?»  ")]),
        Ok(vec![post(None, "Без ответа:\n• «Залил?»")])
    );
    let long = "a".repeat(limits::MAX_POST + 1);
    for bad in [
        post(None, " \n "),
        post(None, &long),
        post(None, "a\u{202E}b"),
        post(Some("a b"), "hi"),
        post(Some(&"k".repeat(limits::MAX_KEY + 1)), "hi"),
        Effect::Unpost { key: String::new() },
        // The start is Mostik's to give.
        Effect::Wake {
            tag: mostik_plugin_api::START.into(),
            at: 1,
        },
        Effect::Unwake { tag: "a/b".into() },
    ] {
        assert!(checked_effects(&all, vec![bad.clone()]).is_err(), "{bad:?}");
    }
}

#[test]
fn a_question_to_an_agent_needs_its_permissions_and_is_checked() {
    use mostik_plugin_api::Effect;
    let mut m = Manifest {
        id: "org.example.agent".into(),
        name: "Agent".into(),
        version: "1".into(),
        description: String::new(),
        permissions: vec![Permission::Chat],
        ..Manifest::default()
    };
    let ask = |draft: bool, shown: Option<&str>| Effect::Ask {
        conversation: "chat:1".into(),
        title: Some("#dev".into()),
        prompt: "messages\u{202e} of others".into(),
        whole: None,
        shown: shown.map(Into::into),
        system: None,
        draft,
    };
    assert!(checked_effects(&m, vec![ask(false, None)]).is_err());
    m.permissions.push(Permission::Agents);
    // What goes to the agent is not shown: its hidden characters are the agent's to read.
    assert!(checked_effects(&m, vec![ask(false, None)]).is_ok());
    assert!(checked_effects(&m, vec![ask(true, None)]).is_err());
    m.permissions.push(Permission::Drafts);
    assert!(checked_effects(&m, vec![ask(true, Some("/agent"))]).is_ok());
    // What is shown is checked as a message.
    assert!(checked_effects(&m, vec![ask(false, Some("a\u{202e}b"))]).is_err());
    assert!(checked_effects(&m, vec![ask(false, None), ask(false, None)]).is_err());
    let mut bad = ask(false, None);
    if let Effect::Ask { conversation, .. } = &mut bad {
        *conversation = "a b".into();
    }
    assert!(checked_effects(&m, vec![bad]).is_err());
}
