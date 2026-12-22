//! `--built OLD NEW`: two folders a build wrote, compared page by page.

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

/// Two builds in a temporary folder, removed at the end of the test.
struct Builds(PathBuf);

impl Builds {
    fn new(tag: &str, old: &[(&str, &str)], new: &[(&str, &str)]) -> Builds {
        let dir = std::env::temp_dir().join(format!("waterline-built-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (side, files) in [("old", old), ("new", new)] {
            for (path, text) in files {
                let f = dir.join(side).join(path);
                std::fs::create_dir_all(f.parent().unwrap()).unwrap();
                std::fs::write(f, text).unwrap();
            }
        }
        Builds(dir)
    }

    fn out(&self, args: &[&str]) -> (String, i32) {
        // Not in a repo: the command reads only the two folders.
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).current_dir(&self.0).args(["--built", "old", "new"]).args(args).output().unwrap();
        (String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr), out.status.code().unwrap())
    }

    fn json(&self) -> Value {
        let (text, code) = self.out(&["--json"]);
        assert_eq!(code, 0, "{text}");
        serde_json::from_str(&text).unwrap()
    }
}

impl Drop for Builds {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn page(head: &str, body: &str) -> String {
    format!("<!doctype html><html lang=\"en\"><head>{head}</head><body>{body}</body></html>")
}

/// `kind before -> after` for each piece of a change.
fn pieces(change: &Value) -> Vec<String> {
    let s = |v: &Value| v.as_str().unwrap_or("none").to_string();
    change["pieces"].as_array().unwrap().iter().map(|p| format!("{} {} -> {}", s(&p["kind"]), s(&p["before"]), s(&p["after"]))).collect()
}

/// One page in each build, and the pieces that differ.
fn one(tag: &str, old: &str, new: &str) -> Vec<String> {
    let v = Builds::new(tag, &[("index.html", old)], &[("index.html", new)]).json();
    v["changes"].as_array().unwrap().iter().flat_map(pieces).collect()
}

#[test]
fn a_figure_from_a_data_file_shows_in_the_title_and_the_text() {
    let build = |n: &str| {
        page(
            &format!("<title>Rent: {n}</title><meta name=\"description\" content=\"Rent is {n}\"><meta property=\"og:title\" content=\"Rent {n}\">"),
            &format!("<h1>Rent</h1><p>In 2025 rent was <b>{n}</b> a month.</p><p>Same.</p>"),
        )
    };
    let other = page("<title>About</title>", "<p>Us</p>");
    let (a, b) = (build("900"), build("950"));
    let v = Builds::new("figure", &[("rent.html", &a), ("about.html", &other), ("data/rent.json", "900")], &[("rent.html", &b), ("about.html", &other), ("data/rent.json", "950")]).json();
    assert_eq!((v["compared"].as_u64(), v["changed"].as_u64()), (Some(2), Some(1)));
    assert_eq!(
        pieces(&v["changes"][0]),
        [
            "title Rent: 900 -> Rent: 950",
            "description Rent is 900 -> Rent is 950",
            "share_text Rent 900 -> Rent 950",
            "text In 2025 rent was 900 a month. -> In 2025 rent was 950 a month."
        ]
    );
    assert_eq!(v["check"][0]["url"], "/rent.html");
    assert_eq!(v["unnamed_files"][0], "/data/rent.json");
}

#[test]
fn a_shared_change_is_one_change_and_few_pages_show_all() {
    let build = |menu: &str, c: &str| -> Vec<(String, String)> {
        ["a", "b", "c", "d"]
            .iter()
            .map(|n| (format!("{n}.html"), page(&format!("<title>{n}</title>"), &format!("<nav><a href=\"/a\">A</a> {menu}</nav><p>{}</p>", if *n == "c" { c } else { "same" }))))
            .collect()
    };
    let (old, new) = (build("", "old"), build("<a href=\"/d\">D</a>", "new"));
    fn refs(l: &[(String, String)]) -> Vec<(&str, &str)> {
        l.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect()
    }
    let v = Builds::new("shared", &refs(&old), &refs(&new)).json();
    assert_eq!(v["changes"][0]["page_count"], 4);
    assert_eq!(pieces(&v["changes"][0]), ["text none -> D", "markup none -> <a href=\"/d\">"]);
    assert_eq!(v["changes"][1]["urls"], serde_json::json!(["/c.html"]));
    // `/c` alone shows both.
    assert_eq!(v["check"], serde_json::json!([{ "url": "/c.html", "file": "c.html", "covers": [1, 2] }]));
}

#[test]
fn a_new_name_for_the_same_bytes_is_no_change() {
    let build = |v: &str, hash: &str| {
        page(
            &format!("<link rel=\"canonical\" href=\"https://shop.example/\"><meta property=\"og:image\" content=\"https://shop.example/og.png?v={v}\"><link rel=\"stylesheet\" href=\"/s.css?v={v}\" integrity=\"{hash}\"><script nonce=\"{v}\" src=\"/app.{hash}.js\"></script>"),
            &format!("<!-- built {v} --><p>Hi</p>\n<img srcset=\"/i.png?v={v} 1x, /i.png?v={v}&amp;b 2x\"><script>import('/s.css?v={v}')</script>"),
        )
    };
    let (a, b) = (build("1", "aaa111"), build("2", "bbb222"));
    let files = |p: &'static str| [(p, "run()"), ("s.css", "p{}"), ("og.png", "o"), ("i.png", "i")];
    let mut old = files("app.aaa111.js").to_vec();
    let mut new = files("app.bbb222.js").to_vec();
    old.push(("index.html", &a));
    new.push(("index.html", &b));
    let run = Builds::new("bytes", &old, &new);
    let (text, code) = run.out(&[]);
    assert_eq!(code, 0);
    assert!(text.contains("1 compared · 0 changed") && text.contains("No page changed."), "{text}");
}

#[test]
fn changed_bytes_under_the_same_name_are_reported() {
    let p = page("<link rel=stylesheet href=/s.css><meta property=og:image content=/og.png>", "<img src=\"i.png\">");
    let v = Builds::new(
        "names",
        &[("index.html", &p), ("s.css", "a"), ("i.png", "a"), ("og.png", "a"), ("robots.txt", "a")],
        &[("index.html", &p), ("s.css", "b"), ("i.png", "b"), ("og.png", "b"), ("robots.txt", "b")],
    )
    .json();
    assert_eq!(pieces(&v["changes"][0]), ["share_image /og.png -> /og.png", "image /i.png -> /i.png"]);
    assert_eq!((&v["files"][0]["kind"], &v["files"][0]["after"], &v["files"][0]["page_count"]), (&"style".into(), &"/s.css".into(), &1.into()));
    assert_eq!(v["unnamed_files"], serde_json::json!(["/robots.txt"]));
}

/// A stylesheet alone: no page is listed as changed, and the page is counted as naming a changed file.
#[test]
fn a_page_with_only_a_changed_file_is_counted_apart() {
    let p = page("<link rel=stylesheet href=/s.css>", "x");
    let v = Builds::new("files-only", &[("index.html", &p), ("s.css", "a")], &[("index.html", &p), ("s.css", "b")]).json();
    assert_eq!((&v["changed"], &v["files_only"]), (&0.into(), &1.into()));
    assert_eq!(v["changes"], serde_json::json!([]));
}

#[test]
fn an_order_alone_is_a_change() {
    let got = one("order", &page("", "<p>One</p><p>Two</p>"), &page("", "<p>Two</p><p>One</p>"));
    assert_eq!(got.len(), 1);
    assert!(got[0].starts_with("order "), "{got:?}");
    let got = one("emphasis", &page("", "<p><b>One</b> two</p>"), &page("", "<p>One <b>two</b></p>"));
    assert!(got.len() == 1 && got[0].starts_with("order "), "{got:?}");
}

#[test]
fn structured_data_and_inline_styles_are_compared_in_parts() {
    let build = |price: u32, pad: u32| {
        page(
            &format!("<style>p{{margin:0}} .card{{padding:{pad}px}}</style><script type=\"application/ld+json\">{{\"name\":\"Mug\",\"offers\":{{\"price\":{price}}}}}</script>"),
            "<p>x</p>",
        )
    };
    assert_eq!(one("parts", &build(9, 4), &build(10, 8)), ["structured_data offers.price = 9 -> offers.price = 10", "inline_style .card{padding:4px} -> .card{padding:8px}"]);
}

#[test]
fn new_removed_and_moved_pages() {
    let p = |t: &str, body: &str| page(&format!("<title>{t}</title>"), body);
    let (home, gone, prices, prices2, fresh) = (p("Home", ""), p("Gone", ""), p("Prices", "<p>1</p>"), p("Prices", "<p>2</p>"), p("Fresh", ""));
    let v = Builds::new(
        "moved",
        &[("index.html", &home), ("gone.html", &gone), ("price.html", &prices)],
        &[("index.html", &home), ("fresh/index.html", &fresh), ("prices.html", &prices2)],
    )
    .json();
    assert_eq!(v["added"], serde_json::json!(["/fresh/"]));
    assert_eq!(v["removed"], serde_json::json!(["/gone.html"]));
    assert_eq!(v["moved"], serde_json::json!([{ "from": "/price.html", "to": "/prices.html", "title": "Prices" }]));
    // A moved page is still compared with the old one.
    assert_eq!(pieces(&v["changes"][0]), ["text 1 -> 2"]);
}

/// The canonical link says whether the host drops `.html`.
#[test]
fn addresses_follow_the_canonical_link() {
    let p = |url: &str, t: &str| page(&format!("<link rel=canonical href=\"https://shop.example{url}\">"), t);
    let files = |t: &str| vec![("index.html".to_string(), p("/", t)), ("cart.html".into(), p("/cart", t)), ("it/index.html".into(), p("/it", t)), ("404.html".into(), page("", t))];
    let (old, new) = (files("a"), files("b"));
    fn refs(l: &[(String, String)]) -> Vec<(&str, &str)> {
        l.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect()
    }
    let v = Builds::new("canonical", &refs(&old), &refs(&new)).json();
    assert_eq!(v["changes"][0]["urls"], serde_json::json!(["/404.html", "/cart", "/", "/it"]));
}

/// Markup a browser accepts and a parser can trip on: it ends, and finds the change.
#[test]
fn odd_markup() {
    for (i, wrap) in ["<p>a < b & c</p>X", "<a href=x/y title='>'>X</a><", "<!-- <p> -->X<!-- open", "<div =x \"y\">X</div", "<textarea><b>X</textarea>", "<SCRIPT>'</p>'+\"X</script>", "è&#233;&bogus;<br/>X<img srcset=\"data:image/png;base64,AA== 1x,\">"].iter().enumerate() {
        let got = one(&format!("odd{i}"), &page("", &wrap.replace('X', "old")), &page("", &wrap.replace('X', "new")));
        assert!(!got.is_empty(), "{wrap}");
        assert_eq!(one(&format!("odd-same{i}"), &page("", wrap), &page("", wrap)), Vec::<String>::new(), "{wrap}");
    }
}

#[test]
fn errors_say_what_to_pass() {
    let run = Builds::new("errors", &[("a.txt", "")], &[("index.html", "")]);
    let (text, code) = run.out(&[]);
    assert_eq!(code, 1);
    assert!(text.contains("no .html file in old"), "{text}");
    for (args, want) in [(["--built", "new", "new"], "the same folder"), (["--built", "gone", "new"], "no folder gone")] {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).current_dir(&run.0).args(args).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.code() == Some(1) && err.contains(want), "{err}");
    }
}

/// Every key is named in docs/json.md.
#[test]
fn every_key_is_documented() {
    fn walk<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
        match v {
            Value::Object(m) => m.iter().for_each(|(k, x)| {
                out.push(k);
                walk(x, out)
            }),
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let doc = include_str!("../docs/json.md");
    let section = doc.split("## Built pages").nth(1).unwrap().split("\n## ").next().unwrap();
    let p = |t: &str, x: &str| page(&format!("<title>{t}</title><link rel=stylesheet href=s.css>"), x);
    let (a, b, c) = (p("A", "1"), p("A", "2"), p("M", ""));
    let v = Builds::new("keys", &[("a.html", &a), ("m.html", &c), ("s.css", "1")], &[("a.html", &b), ("n.html", &c), ("s.css", "2")]).json();
    let mut keys = Vec::new();
    walk(&v, &mut keys);
    let missing: Vec<&str> = keys.into_iter().filter(|k| !["schema", "waterline", "build"].contains(k) && !section.contains(&format!("`{k}`")) && !section.contains(&format!("`{k}[]`"))).collect();
    assert!(missing.is_empty(), "keys not in docs/json.md: {missing:?}");
}
