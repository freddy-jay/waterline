//! `--impact` on a change that a layout draws: the layout has no URL, but every screen it wraps shows a break in it.

mod common;
use std::path::PathBuf;
use std::process::Command;

use common::{chain, run_in};
use serde_json::{Value, json};

/// A small expo-router app with these files, removed when dropped.
struct App(PathBuf);

impl App {
    fn new(tag: &str, files: &[(&str, &str)]) -> App {
        let dir = std::env::temp_dir().join(format!("waterline-impact-layouts-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = App(dir);
        app.write("package.json", r#"{"name":"example","dependencies":{"expo-router":"*","react-native":"*","react-native-web":"*"}}"#);
        app.write("waterline.toml", "hubs = [\"store/\"]\n");
        for (f, text) in files {
            app.write(f, text);
        }
        app
    }

    fn write(&self, file: &str, text: &str) {
        let p = self.0.join(file);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn json(&self, target: &str) -> Value {
        let (v, code) = run_in(&self.0, &["--impact", target]);
        assert_eq!(code, 0, "{v}");
        v
    }

    fn text(&self, target: &str) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(&self.0).args(["--impact", target]).output().unwrap();
        String::from_utf8(out.stdout).unwrap()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const LAYOUT: &str = "import {Slot} from 'expo-router'\nimport {Frame} from '../ui/Frame'\nexport default function Layout() { return <Frame><Slot /></Frame> }\n";
const FRAME: &str = "export function Frame({children}) { return <div>{children}</div> }\n";
const HOME: &str = "export default function Home() { return null }\n";
const HELP: &str = "export default function Help() { return null }\n";

#[test]
fn a_layout_that_draws_the_change_is_listed_with_the_screens_it_wraps() {
    let app = App::new("wraps", &[("app/_layout.tsx", LAYOUT), ("ui/Frame.tsx", FRAME), ("app/index.tsx", HOME), ("app/help.tsx", HELP)]);
    for target in ["ui/Frame.tsx:Frame", "app/_layout.tsx"] {
        let v = app.json(target);
        // The screens do not draw it themselves: they are under the layout, not in could_break.
        assert_eq!(v["could_break"], json!([]), "{target}");
        let l = &v["layouts"];
        assert_eq!(l.as_array().unwrap().len(), 1, "{target}: {l}");
        assert_eq!(l[0]["file"], "app/_layout.tsx");
        assert_eq!(l[0]["sure"], "confirmed");
        assert_eq!(l[0]["platform"], Value::Null);
        assert_eq!(l[0]["wraps"], 2);
        assert_eq!(l[0]["screens"], json!(["/", "/help"]));
        assert_eq!(l[0]["check"], "open /, which app/_layout.tsx wraps");
        let t = app.text(target);
        assert!(t.contains("0 inferred); 1 layout around 2 screens"), "{t}");
        assert!(t.contains("people on the 2 screens that app/_layout.tsx wraps"), "{t}");
        assert!(t.contains("open /, which app/_layout.tsx wraps"), "{t}");
        assert!(!t.contains("nothing that runs reaches it") && !t.contains("no one, as far as"), "{t}");
    }
    assert_eq!(chain(&app.json("ui/Frame.tsx:Frame")["layouts"][0]).last().unwrap(), "ui/Frame.tsx:Frame");
    // A screen no layout draws: no layout is listed.
    assert_eq!(app.json("app/help.tsx")["layouts"], json!([]));
    // The compact answer names the layout too, and only counts the screens it wraps.
    let (c, _) = run_in(&app.0, &["--impact", "ui/Frame.tsx:Frame", "--compact"]);
    let l = &c["layouts"][0];
    assert_eq!((&l["file"], &l["wraps"], &l["screens"]), (&json!("app/_layout.tsx"), &json!(2), &Value::Null));
}

#[test]
fn a_screen_that_draws_the_change_itself_stays_an_entry_point() {
    let help = "import {Frame} from '../ui/Frame'\nexport default function Help() { return <Frame /> }\n";
    let app = App::new("both", &[("app/_layout.tsx", LAYOUT), ("ui/Frame.tsx", FRAME), ("app/index.tsx", HOME), ("app/help.tsx", help)]);
    let v = app.json("ui/Frame.tsx:Frame");
    assert_eq!(v["could_break"].as_array().unwrap().len(), 1);
    assert_eq!(v["could_break"][0]["name"], "/help");
    assert_eq!(v["layouts"][0]["wraps"], 2);
    // Opening /help shows the layout too: no second screen to open for it.
    let t = app.text("ui/Frame.tsx:Frame");
    assert!(t.contains("open /help\n") && !t.contains("which app/_layout.tsx wraps"), "{t}");
}

#[test]
fn a_layout_keeps_the_platforms_it_runs_the_change_on() {
    let app = App::new(
        "platform",
        &[
            ("app/_layout.tsx", LAYOUT),
            ("ui/Frame.tsx", FRAME),
            ("ui/Frame.ios.tsx", FRAME),
            ("app/index.tsx", HOME),
            ("app/help.web.tsx", HELP),
            // Runs on web only, where Frame is the plain file: it never runs the ios one.
            ("app/admin/_layout.web.tsx", LAYOUT.replace("../ui", "../../ui").as_str()),
            ("app/admin/index.tsx", HOME),
        ],
    );
    let v = app.json("ui/Frame.ios.tsx:Frame");
    let l = v["layouts"].as_array().unwrap();
    assert_eq!(l.len(), 1, "{l:?}");
    assert_eq!((&l[0]["file"], &l[0]["platform"], &l[0]["sure"]), (&json!("app/_layout.tsx"), &json!("ios"), &json!("confirmed")));
    // /help is a web screen: the ios change does not show on it.
    assert_eq!(l[0]["screens"], json!(["/", "/admin"]));
    assert!(app.text("ui/Frame.ios.tsx:Frame").contains("open /, which app/_layout.tsx wraps [ios only]"));
}

#[test]
fn a_layout_reached_through_shared_state_or_types_is_not_said_to_break() {
    let layout = "import {Slot} from 'expo-router'\nimport {useStore} from '../store/main'\nimport type {Size} from '../lib/size'\nexport default function Layout() { const s: Size = useStore(); return <Slot s={s} /> }\n";
    let app = App::new(
        "shared",
        &[
            ("app/_layout.tsx", layout),
            ("app/index.tsx", HOME),
            ("store/main.ts", "import {create} from 'zustand'\nimport {load} from '../lib/load'\nexport const useStore = create(() => ({ size: 1, reload: () => load() }))\n"),
            ("lib/load.ts", "export function load() { return 1 }\n"),
            ("lib/size.ts", "export type Size = number\n"),
        ],
    );
    assert_eq!(app.json("lib/load.ts:load")["layouts"][0]["sure"], "through shared state");
    let t = app.text("lib/load.ts:load");
    assert!(t.contains("1 layout only through shared state") && t.contains("nothing that runs reaches it"), "{t}");
    let v = app.json("lib/size.ts:Size");
    assert_eq!((&v["layouts"][0]["sure"], &v["layouts"][0]["who"]), (&json!("types only"), &Value::Null));
}

#[test]
fn a_layout_that_calls_an_endpoint_is_one_of_its_callers() {
    let app = App::new(
        "caller",
        &[
            ("app/_layout.tsx", "import {Slot} from 'expo-router'\nimport {greet} from '../lib/greet'\nexport default function Layout() { greet(); return <Slot /> }\n"),
            ("app/index.tsx", HOME),
            ("lib/greet.ts", "export function greet() { return supabase.functions.invoke('greet') }\n"),
            ("supabase/functions/greet/index.ts", "Deno.serve(() => new Response('hi'))\n"),
        ],
    );
    let v = app.json("entry:greet");
    let greet = v["could_break"].as_array().unwrap().iter().find(|h| h["name"] == "greet").unwrap();
    assert_eq!(greet["who"], "its callers: app/_layout.tsx");
    assert_eq!(v["layouts"][0]["file"], "app/_layout.tsx");
}

#[test]
fn a_layout_in_a_shared_group_wraps_the_pages_of_its_single_groups() {
    let app = App::new(
        "shared-group",
        &[
            ("app/(tabs)/_layout.tsx", "import {Tabs} from 'expo-router'\nexport default function Layout() { return <Tabs /> }\n"),
            ("app/(tabs)/(shop,orders)/_layout.tsx", &LAYOUT.replace("../ui", "../../../ui")),
            ("app/(tabs)/(shop,orders)/item.tsx", HOME),
            ("app/(tabs)/(shop)/cart.tsx", HOME),
            ("app/(tabs)/(orders)/orders.tsx", HOME),
            ("app/(tabs)/(help)/help.tsx", HELP),
            ("ui/Frame.tsx", FRAME),
        ],
    );
    let l = &app.json("ui/Frame.tsx:Frame")["layouts"];
    assert_eq!(l.as_array().unwrap().len(), 1, "{l}");
    assert_eq!(l[0]["wraps"], 3, "{l}");
    let screens = l[0]["screens"].to_string();
    assert!(["/item", "/cart", "/orders"].iter().all(|u| screens.contains(u)) && !screens.contains("/help"), "{screens}");
}
