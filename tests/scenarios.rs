//! `--scenarios`: the visits that check a change, planned from the source of a small shop (Next.js) and a mobile app.

mod common;
use common::{fixture, run, run_in};
use serde_json::{Value, json};

const LINE: &str = "components/CartLine.tsx:CartLine";

fn plan(args: &[&str]) -> Value {
    let mut a = vec!["--scenarios"];
    a.extend_from_slice(args);
    run("shop", &a)
}

fn configured(args: &[&str]) -> Value {
    let cfg = fixture("shop").join("verify.toml");
    let mut a = vec!["--config", cfg.to_str().unwrap()];
    a.extend_from_slice(args);
    plan(&a)
}

fn widths(v: &Value) -> Vec<u64> {
    v["scenarios"].as_array().unwrap().iter().filter_map(|s| s["viewport"]["width"].as_u64()).collect()
}

#[test]
fn one_visit_per_layout_at_its_narrowest_window() {
    let v = plan(&[LINE]);
    // `w >= breakpoints.tablet` (700) and `w > breakpoints.desktop` (1100), read through an imported object.
    assert_eq!(widths(&v), [320, 700, 1101]);
    assert_eq!(
        v["scenarios"][1]["switch"],
        json!({ "at": 700, "test": "w >= breakpoints.tablet", "file": "lib/useViewport.ts", "line": 8 })
    );
    assert_eq!(v["scenarios"][1]["path"], "/checkout");
    assert_eq!(v["scenarios"][1]["covers"], json!([LINE]));
}

#[test]
fn a_web_app_gets_no_phone_visits() {
    let v = plan(&[LINE]);
    assert!(v["scenarios"].as_array().unwrap().iter().all(|s| s["platforms"] == json!(["web"])), "{v:#}");
}

#[test]
fn tailwind_prefixes_are_layout_switches() {
    assert_eq!(widths(&plan(&["components/Hero.tsx:Hero"])), [320, 768, 1024]);
}

#[test]
fn a_components_own_width_is_not_a_window_width() {
    assert_eq!(widths(&plan(&["components/Card.tsx:Card"])), [320]);
}

#[test]
fn translated_text_is_checked_in_the_longest_language() {
    assert_eq!(plan(&[LINE])["scenarios"][0]["locale"], "de");
    // Nothing translated on this one: the usual language.
    assert_eq!(plan(&["components/Hero.tsx:Hero"])["scenarios"][0]["locale"], "en");
}

#[test]
fn fields_get_the_longest_value_they_take() {
    let v = plan(&[LINE]);
    let f = v["scenarios"][0]["fields"].as_array().unwrap();
    let by = |n: &str| f.iter().find(|f| f["name"] == n).unwrap_or_else(|| panic!("{n}: {f:?}"));
    // Numeric because the field inside `QtyField` is.
    assert_eq!((&by("quantity")["numeric"], &by("quantity")["value"]), (&json!(true), &json!("9999")));
    assert_eq!(by("note")["max_length"], 40);
    assert_eq!(by("note")["value"].as_str().unwrap().len(), 40);
    assert_eq!(f.len(), 2, "a checkbox takes no text: {f:?}");
}

#[test]
fn what_must_hold_and_what_else_it_draws() {
    let v = plan(&[LINE]);
    let needs: Vec<(&str, bool)> =
        v["scenarios"][0]["needs"].as_array().unwrap().iter().map(|n| (n["test"].as_str().unwrap(), n["holds"].as_bool().unwrap())).collect();
    assert_eq!(needs, [("cart", true), ("user.role === 'staff'", false)]);
    let states: Vec<&str> = v["states"].as_array().unwrap().iter().map(|s| s["kind"].as_str().unwrap()).collect();
    assert_eq!(states, ["loading", "error"]);
    assert_eq!(v["roles_in_source"], json!(["staff"]));
}

#[test]
fn more_roles_and_states_add_one_visit_each() {
    let v = configured(&[LINE]);
    let s: Vec<(u64, &str, &str)> = v["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["viewport"]["width"].as_u64().unwrap(), s["role"].as_str().unwrap(), s["state"].as_str().unwrap()))
        .collect();
    assert_eq!(
        s,
        [
            (320, "customer", "in-stock"),
            (700, "customer", "in-stock"),
            (1101, "customer", "in-stock"),
            (700, "guest", "in-stock"),
            (700, "customer", "low-stock"),
        ]
    );
    let ids: std::collections::HashSet<&str> = v["scenarios"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 5);
}

#[test]
fn a_url_with_a_parameter_needs_a_path() {
    assert_eq!(plan(&["components/Hero.tsx:Hero"])["scenarios"][0]["path"], Value::Null);
    assert_eq!(configured(&["components/Hero.tsx:Hero"])["scenarios"][0]["path"], "/orders/1");
}

#[test]
fn on_picks_the_screen() {
    let v = run("expo", &["--scenarios", "src/components/ui/Button.tsx:Button", "--on", "/"]);
    assert!(v["scenarios"].as_array().unwrap().iter().all(|s| s["screen"]["url"] == "/"), "{v:#}");
    let (v, code) = run_in(&fixture("shop"), &["--scenarios", LINE, "--on", "/about"]);
    assert_eq!(code, 1);
    assert!(v["error"].as_str().unwrap().contains("does not draw the change"), "{v}");
}

#[test]
fn a_mobile_app_gets_devices() {
    let v = run("expo", &["--scenarios", "src/components/ui/Button.tsx:Button"]);
    let s = v["scenarios"].as_array().unwrap().iter().find(|s| s["device"] == "phone").unwrap_or_else(|| panic!("{v:#}"));
    assert_eq!(s["platforms"], json!(["ios", "android"]));
    assert_eq!(s["viewport"], Value::Null);
}

#[test]
fn playwright_files_hold_the_web_visits_and_keep_the_apps_own_opener() {
    let dir = std::env::temp_dir().join(format!("waterline-playwright-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let v = configured(&[LINE, "--playwright", dir.to_str().unwrap()]);
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
    let spec = read("waterline.spec.ts");
    // The list in the spec is JSON, and holds the plan's visits.
    let list = spec.split_once("const scenarios: Scenario[] = ").unwrap().1.split_once(";\n").unwrap().0;
    let list: Vec<Value> = serde_json::from_str(list).unwrap();
    let ids = |v: &[Value]| v.iter().map(|s| s["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(ids(&list), ids(v["scenarios"].as_array().unwrap()));
    assert_eq!(list[1]["viewport"], json!({ "width": 700, "height": 900 }));
    assert_eq!(list[1]["needs"][0]["at"], "app/checkout/page.tsx:6");
    assert!(read("waterline.checks.ts").contains("export async function layoutProblems"));

    std::fs::write(dir.join("waterline.open.ts"), "// mine").unwrap();
    std::fs::write(dir.join("waterline.spec.ts"), "old").unwrap();
    configured(&[LINE, "--playwright", dir.to_str().unwrap()]);
    assert_eq!(read("waterline.open.ts"), "// mine");
    assert_eq!(read("waterline.spec.ts"), spec);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_screen_can_ask_that_each_section_fits_the_window() {
    let dir = std::env::temp_dir().join(format!("waterline-sections-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = dir.join("sections.toml");
    let out = dir.join("e2e");
    let write = |sections: &str| std::fs::write(&cfg, format!("[[verify.screen]]\nurl = \"/checkout\"\nsections = {sections}\n")).unwrap();
    let args = ["--config", cfg.to_str().unwrap(), LINE, "--playwright", out.to_str().unwrap()];
    write(r#"{ each = ".preview", below = "header" }"#);
    let v = plan(&args);
    let asked = json!({ "each": ".preview", "below": "header" });
    assert!(v["scenarios"].as_array().unwrap().iter().all(|s| s["sections"] == asked), "{v:#}");
    let spec = std::fs::read_to_string(out.join("waterline.spec.ts")).unwrap();
    assert_eq!(spec.matches(r#""each": ".preview""#).count(), widths(&v).len());
    // Off unless asked for.
    let off = plan(&[LINE]);
    assert_eq!((&off["scenarios"][0]["sections"], &off["scenarios"][0]["readable"]), (&Value::Null, &json!([])));

    write("{ each = \".preview\" }\nreadable = [\".choice\", \".status\"]");
    let v = plan(&args);
    assert!(v["scenarios"].as_array().unwrap().iter().all(|s| s["readable"] == json!([".choice", ".status"])), "{v:#}");
    assert!(std::fs::read_to_string(out.join("waterline.spec.ts")).unwrap().contains("\".status\""));

    write(r#"{ each = " " }"#);
    let bad = std::process::Command::new(env!("CARGO_BIN_EXE_waterline")).arg("--repo").arg(fixture("shop")).arg("--scenarios").args(args).output().unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("an empty selector in the sections of /checkout"));
    std::fs::remove_dir_all(&dir).unwrap();
}


/// The input is five and more steps below the change, behind a re-export under another name and a second wrapper.
#[test]
fn a_wrapper_field_takes_what_its_input_takes_however_deep() {
    let dir = std::env::temp_dir().join(format!("waterline-deep-field-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("app")).unwrap();
    for (f, t) in [
        ("package.json", r#"{"name":"example","dependencies":{"expo-router":"*","react-native":"*"}}"#),
        ("app/index.tsx", "import { Probe } from '../Probe';\nexport default function Page() { return <Probe /> }\n"),
        (
            "Probe.tsx",
            "import { Panel } from './Panel';\nfunction Layer3() { return <Panel /> }\nfunction Layer2() { return <Layer3 /> }\nfunction Layer1() { return <Layer2 /> }\nexport function Probe() { return <Layer1 /> }\n",
        ),
        (
            "Panel.tsx",
            "import { AmountField, SizeField as Size, CodeField } from './fields';\nexport function Panel() {\n  return <>\n    <AmountField name=\"weight\" />\n    <Size name=\"size\" onChangeText={save} />\n    <CodeField name=\"code\" />\n    <CodeField name=\"short\" maxLength={2} />\n  </>;\n}\nfunction save() {}\n",
        ),
        ("fields.ts", "export { AmountField, BoxField as SizeField } from './AmountField';\nexport { CodeField } from './CodeField';\n"),
        (
            "AmountField.tsx",
            "import { TextInput } from 'react-native';\nexport function AmountField({ name }) {\n  return <TextInput accessibilityLabel={name} keyboardType=\"decimal-pad\" maxLength={3} />;\n}\nexport function BoxField({ name }) { return <AmountField name={name} /> }\n",
        ),
        (
            "CodeField.tsx",
            "import { TextInput } from 'react-native';\nimport { CODE_LENGTH } from './limits';\nexport function CodeField(props) { return <TextInput maxLength={CODE_LENGTH} {...props} /> }\n",
        ),
        ("PinPanel.tsx", "import { PinField } from './PinField';\nexport function PinPanel() { return <PinField name=\"pin\" /> }\n"),
        ("PinField.tsx", "import { TextInput } from 'react-native';\nexport function PinField() { return <TextInput inputMode=\"numeric\" maxLength={6} /> }\n"),
        ("PinField.ios.tsx", "import { TextInput } from 'react-native';\nexport function PinField() { return <TextInput inputMode=\"numeric\" maxLength={4} /> }\n"),
        ("app/pin.tsx", "import { PinPanel } from '../PinPanel';\nexport default function Pin() { return <PinPanel /> }\n"),
        ("limits.ts", "export const CODE_LENGTH = 8;\n"),
    ] {
        std::fs::write(dir.join(f), t).unwrap();
    }
    let fields = |change: &str| {
        let v = run_in(&dir, &["--scenarios", change]).0;
        v["scenarios"][0]["fields"].as_array().unwrap_or_else(|| panic!("{v:#}")).iter().map(|f| json!([f["name"], f["numeric"], f["max_length"], f["value"]])).collect::<Vec<_>>()
    };
    let want = [json!(["weight", true, 3, "999"]), json!(["size", true, 3, "999"]), json!(["code", false, 8, "Wolfesch"]), json!(["short", false, 2, "Wo"])];
    for change in ["Probe.tsx:Layer1", "Probe.tsx:Probe"] {
        let got = fields(change);
        assert_eq!(got, want, "{change}");
    }
    // Each platform's own file gives the limit.
    let v = run_in(&dir, &["--scenarios", "PinPanel.tsx:PinPanel"]).0;
    let pins: Vec<Value> = v["scenarios"].as_array().unwrap().iter().map(|s| json!([s["platforms"], s["fields"][0]["value"]])).collect();
    assert_eq!(pins, [json!([["ios"], "9999"]), json!([["android"], "999999"])]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// An app of one screen that draws `PhoneOnly` and `Wide` as `body` says, planned for `args`:
/// each visit's window or device, with the changes it covers.
fn visits(tag: &str, head: &str, body: &str, args: &[&str]) -> Vec<(String, Vec<String>)> {
    let dir = std::env::temp_dir().join(format!("waterline-visits-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |f: &str, t: &str| {
        std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
        std::fs::write(dir.join(f), t).unwrap();
    };
    write("package.json", r#"{"name":"example","dependencies":{"expo-router":"*","react-native":"*"}}"#);
    write("waterline.toml", "[verify]\nplatforms = [\"ios\", \"android\", \"web\"]\n");
    write("PhoneOnly.tsx", "import { TextInput } from 'react-native';\nexport function PhoneOnly() { return <TextInput accessibilityLabel=\"note\" /> }\n");
    write("Wide.tsx", "import { Text } from 'react-native';\nexport function Wide() { return <Text>Wide</Text> }\n");
    write("WideToo.tsx", "import { PhoneOnly } from './PhoneOnly';\nexport function WideToo() { return <PhoneOnly /> }\n");
    write(
        "useLayout.ts",
        "import { useWindowDimensions } from 'react-native';\nconst WIDE = 600;\nexport function useLayout() {\n  const { width: w } = useWindowDimensions();\n  return { phone: w < WIDE, kind: kindOf() };\n}\nexport function kindOf() {\n  const { width } = useWindowDimensions();\n  if (width < WIDE) return 'compact';\n  return 'regular';\n}\n",
    );
    write("useHover.ts", "export function useHover() { return false }\n");
    write("useHover.web.ts", "import { useWindowDimensions } from 'react-native';\nexport const useHover = () => useWindowDimensions().width >= 1024;\n");
    write(
        "app/index.tsx",
        &format!(
            "import {{ Platform, useWindowDimensions }} from 'react-native';\nimport {{ PhoneOnly }} from '../PhoneOnly';\nimport {{ Wide }} from '../Wide';\nimport {{ WideToo }} from '../WideToo';\nimport {{ useLayout }} from '../useLayout';\nimport {{ useHover }} from '../useHover';\nexport default function Home(props) {{\n  {head}\n  {body}\n}}\n"
        ),
    );
    let mut a = vec!["--scenarios"];
    a.extend_from_slice(args);
    let v = run_in(&dir, &a).0;
    std::fs::remove_dir_all(&dir).unwrap();
    // A platform without a visit is named.
    let planned = |p: &str| v["scenarios"].as_array().unwrap().iter().any(|s| s["platforms"].as_array().unwrap().contains(&json!(p)));
    let never: Vec<&str> = v["never_shown"].as_array().unwrap().iter().flat_map(|n| n["platforms"].as_array().unwrap()).map(|p| p.as_str().unwrap()).collect();
    assert!(never.iter().all(|p| !planned(p)), "{v:#}");
    assert_eq!(never.is_empty(), tag != "platform", "{tag}: {v:#}");
    v["scenarios"]
        .as_array()
        .unwrap_or_else(|| panic!("{v:#}"))
        .iter()
        .map(|s| {
            let window = s["device"].as_str().map_or_else(|| s["viewport"]["width"].to_string(), String::from);
            (window, s["covers"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().split(':').nth(1).unwrap().to_string()).collect())
        })
        .collect()
}

fn windows(tag: &str, head: &str, body: &str) -> Vec<String> {
    visits(tag, head, body, &["PhoneOnly.tsx:PhoneOnly"]).into_iter().map(|v| v.0).collect()
}

const SIZE: &str = "const { width } = useWindowDimensions();";

#[test]
fn a_width_that_hides_the_change_gets_no_visit() {
    // The iOS test leaves the web out as well.
    let head = format!("{SIZE} const regular = width >= 600; const phone = Platform.OS === 'ios' && !regular;");
    assert_eq!(windows("and", &head, "return phone ? <PhoneOnly /> : null;"), ["phone"]);
    for (tag, head, body) in [
        ("direct", SIZE.to_string(), "return width < 600 ? <PhoneOnly /> : null;"),
        ("named", format!("{SIZE} const phone = width < 600;"), "return phone ? <PhoneOnly /> : null;"),
        ("early", format!("{SIZE} const wide = width >= 600;"), "if (wide) return null;\n  return <PhoneOnly />;"),
        ("hook", "const { phone } = useLayout();".into(), "return phone && <PhoneOnly />;"),
        ("member", "const layout = useLayout();".into(), "return layout.kind === 'compact' ? <PhoneOnly /> : null;"),
    ] {
        assert_eq!(windows(tag, &head, body), ["320", "phone"], "{tag}");
    }
    let head = format!("{SIZE} const phone = width < 600;");
    assert_eq!(windows("wide-only", &head, "return phone ? null : <PhoneOnly />;"), ["600", "tablet"]);
}

#[test]
fn a_hook_is_read_in_the_file_of_the_platform() {
    // False on phones and tablets, a wide window on the web.
    let head = "const hover = useHover();";
    assert_eq!(windows("platform", head, "return hover ? <PhoneOnly /> : null;"), ["1024"]);
    assert_eq!(windows("platform-not", head, "return hover ? null : <PhoneOnly />;"), ["320", "phone"]);
}

#[test]
fn a_width_stays_when_another_way_draws_the_change_or_the_test_cannot_be_read() {
    let all = ["320", "600", "phone", "tablet"];
    let head = format!("{SIZE} const phone = width < 600;");
    assert_eq!(windows("both", &head, "return phone ? <PhoneOnly /> : <WideToo />;"), all);
    assert_eq!(windows("same", &head, "return phone ? <PhoneOnly /> : <PhoneOnly />;"), all);
    assert_eq!(windows("or", &head, "return phone || props.open ? <PhoneOnly /> : null;"), all);
    // The phone of an inner function is its own.
    let head = format!("{SIZE} const phone = width < 600; const f = (phone) => phone;");
    assert_eq!(windows("shadow", &head, "return phone ? <PhoneOnly /> : null;"), all);
}

#[test]
fn a_visit_covers_only_the_changes_its_width_shows() {
    let head = format!("{SIZE} const phone = width < 600;");
    let v = visits("split", &head, "return phone ? <PhoneOnly /> : <Wide />;", &["PhoneOnly.tsx:PhoneOnly", "Wide.tsx:Wide"]);
    let v: Vec<(&str, Vec<&str>)> = v.iter().map(|(w, c)| (w.as_str(), c.iter().map(String::as_str).collect())).collect();
    assert_eq!(v, [("320", vec!["PhoneOnly"]), ("600", vec!["Wide"]), ("phone", vec!["PhoneOnly"]), ("tablet", vec!["Wide"])]);
}

#[test]
fn maestro_flows_hold_the_device_visits() {
    let dir = std::env::temp_dir().join(format!("waterline-maestro-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // A flow from an earlier plan goes; a file of the app's own with a like name stays.
    std::fs::write(dir.join("waterline-old.yaml"), "# Written by `waterline --scenarios --maestro`. Do not edit").unwrap();
    std::fs::write(dir.join("waterline-mine.yaml"), "appId: mine").unwrap();
    let cfg = dir.join("w.toml");
    std::fs::write(&cfg, "[verify]\napp_id = \"com.example.app\"\nscheme = \"example\"\n").unwrap();
    let args = ["--config", cfg.to_str().unwrap(), "--scenarios", "src/components/ui/Button.tsx:Button", "--on", "/about", "--maestro", dir.to_str().unwrap()];
    run("expo", &args);
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_else(|e| panic!("{f}: {e}"));
    let flow = read("waterline-about-phone.yaml");
    for want in ["appId: \"com.example.app\"", "  - \"phone\"", "  - \"android\"", "LINK: \"example:///about\"", "takeScreenshot: \"about-phone-opened\""] {
        assert!(flow.contains(want), "{want}: {flow}");
    }
    assert!(!dir.join("waterline-old.yaml").exists());
    assert_eq!(read("waterline-mine.yaml"), "appId: mine");
    std::fs::write(dir.join("waterline.open.yaml"), "# mine").unwrap();
    run("expo", &args);
    assert_eq!(read("waterline.open.yaml"), "# mine");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Plans the change to `app/index.tsx` of an app whose `Panel` has these platform files (suffix, field label or none),
/// and writes its flows: each visit's id, platforms and field names, and the names its flow types in.
fn panel(tag: &str, files: &[(&str, Option<&str>)]) -> Vec<(String, Vec<String>, Vec<String>)> {
    let dir = std::env::temp_dir().join(format!("waterline-panel-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("app")).unwrap();
    std::fs::create_dir_all(dir.join("ui")).unwrap();
    let write = |f: &str, t: &str| std::fs::write(dir.join(f), t).unwrap();
    write("package.json", r#"{"name":"example","dependencies":{"expo-router":"*","react-native":"*","react-native-web":"*"}}"#);
    write("waterline.toml", "");
    write("app/index.tsx", "import { Panel } from '../ui/Panel';\nexport default function Info() { return <Panel /> }\n");
    for (suffix, label) in files {
        let body = label.map_or("<Text>Ready</Text>".to_string(), |l| format!("<TextInput accessibilityLabel=\"{l}\" />"));
        write(&format!("ui/Panel{suffix}.tsx"), &format!("import {{ Text, TextInput }} from 'react-native';\nexport function Panel() {{ return {body} }}\n"));
    }
    let v = run_in(&dir, &["--scenarios", "app/index.tsx", "--maestro", dir.join("flow").to_str().unwrap()]).0;
    let strings = |v: &Value| v.as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect::<Vec<_>>();
    let out = v["scenarios"].as_array().unwrap_or_else(|| panic!("{v:#}")).iter().map(|s| {
        let id = s["id"].as_str().unwrap().to_string();
        let names: Vec<String> = s["fields"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap().to_string()).collect();
        if s["device"] != Value::Null {
            let flow = std::fs::read_to_string(dir.join(format!("flow/waterline-{id}.yaml"))).unwrap();
            let typed: Vec<String> = flow.lines().filter_map(|l| l.trim().strip_prefix("FIELD: ")).map(|n| n.trim_matches('"').to_string()).collect();
            assert_eq!(typed, names, "{flow}");
            assert!(flow.contains(&format!("takeScreenshot: \"{id}-opened\"")), "{flow}");
        }
        (id, strings(&s["platforms"]), names)
    });
    let out = out.collect();
    std::fs::remove_dir_all(&dir).unwrap();
    out
}

#[test]
fn a_visit_types_only_in_the_fields_of_its_platform() {
    let row = |id: &str, on: &[&str], fields: &[&str]| {
        let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        (id.to_string(), own(on), own(fields))
    };
    let native = ["ios", "android"];
    assert_eq!(panel("web-only", &[("", None), (".web", Some("Web note"))]), [row("home-320", &["web"], &["Web note"]), row("home-phone", &native, &[])]);
    assert_eq!(
        panel("both", &[("", Some("Phone note")), (".web", Some("Web note"))]),
        [row("home-320", &["web"], &["Web note"]), row("home-phone", &native, &["Phone note"])]
    );
    // iOS and Android share a visit when they type the same, and get one each when they do not.
    assert_eq!(
        panel("same", &[("", None), (".ios", Some("Note")), (".android", Some("Note"))]),
        [row("home-320", &["web"], &[]), row("home-phone", &native, &["Note"])]
    );
    assert_eq!(
        panel("split", &[("", Some("Note")), (".ios", Some("iOS note"))]),
        [row("home-320", &["web"], &["Note"]), row("home-phone-ios", &["ios"], &["iOS note"]), row("home-phone-android", &["android"], &["Note"])]
    );
}

/// An app of one screen that calls `label` of this `format.ts`, planned for `extra` and `base`: the changes its one
/// visit covers, sorted, and the tests it needs.
fn helpers(tag: &str, format: &str) -> (Vec<String>, Vec<(String, bool)>) {
    let dir = std::env::temp_dir().join(format!("waterline-helpers-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("app")).unwrap();
    let write = |f: &str, t: &str| std::fs::write(dir.join(f), t).unwrap();
    write("package.json", r#"{"name":"example","dependencies":{"expo-router":"*","react-native":"*"}}"#);
    write("waterline.toml", "[verify]\nplatforms = [\"web\"]\n");
    write(
        "app/index.tsx",
        "import { Text } from 'react-native';\nimport { label } from '../format';\nexport default function Home({ mode }) {\n  return <Text>{label(mode)}</Text>;\n}\n",
    );
    write("format.ts", format);
    let v = run_in(&dir, &["--scenarios", "format.ts:extra", "format.ts:base"]).0;
    std::fs::remove_dir_all(&dir).unwrap();
    let list = v["scenarios"].as_array().unwrap();
    assert_eq!(list.len(), 1, "{v:#}");
    let mut covers: Vec<String> = list[0]["covers"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_string()).collect();
    covers.sort();
    let needs = list[0]["needs"].as_array().unwrap().iter().map(|n| (n["test"].as_str().unwrap().to_string(), n["holds"].as_bool().unwrap())).collect();
    (covers, needs)
}

#[test]
fn helpers_of_one_file_each_keep_what_must_hold() {
    let base = "function base() { return 'Hi' }\n";
    let extra = "function extra() { return '!' }\n";
    let label = "export function label(mode) {\n  const title = base();\n  return mode === 'loud' ? title + extra() : title;\n}\n";
    let want = (vec!["format.ts:base".to_string(), "format.ts:extra".to_string()], vec![("mode === 'loud'".to_string(), true)]);
    // The order they are declared in does not change the plan.
    assert_eq!(helpers("base-first", &format!("{base}{extra}{label}")), want);
    assert_eq!(helpers("extra-first", &format!("{extra}{base}{label}")), want);
}

#[test]
fn helpers_drawn_on_different_platforms_each_get_a_visit() {
    let dir = std::env::temp_dir().join(format!("waterline-twins-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("app")).unwrap();
    let write = |f: &str, t: &str| std::fs::write(dir.join(f), t).unwrap();
    write("package.json", r#"{"name":"example","dependencies":{"expo-router":"*","react-native":"*"}}"#);
    write("waterline.toml", "[verify]\nplatforms = [\"ios\", \"web\"]\n");
    write("app/index.tsx", "import { Title } from '../Title';\nexport default function Home() { return <Title /> }\n");
    write("Title.tsx", "import { native } from './format';\nexport function Title() { return <b>{native()}</b> }\n");
    write("Title.web.tsx", "import { web } from './format';\nexport function Title() { return <b>{web()}</b> }\n");
    write("format.ts", "export function web() { return 'Hi' }\nexport function native() { return 'Hello' }\n");
    let v = run_in(&dir, &["--scenarios", "format.ts:web", "format.ts:native"]).0;
    std::fs::remove_dir_all(&dir).unwrap();
    let mut got: Vec<(String, String)> =
        v["scenarios"].as_array().unwrap().iter().map(|s| (s["platforms"].to_string(), s["covers"].to_string())).collect();
    got.sort();
    let want = [(r#"["ios"]"#, r#"["format.ts:native"]"#), (r#"["web"]"#, r#"["format.ts:web"]"#)];
    assert_eq!(got, want.map(|(p, c)| (p.to_string(), c.to_string())), "{v:#}");
}

#[test]
fn maestro_flows_say_which_setting_a_link_needs() {
    let dir = std::env::temp_dir().join(format!("waterline-maestro-link-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = dir.join("w.toml");
    // Writes the flow of one screen: its text, and what the run said.
    let write = |verify: &str, url: &str, flow: &str| {
        std::fs::write(&cfg, format!("[verify]\n{verify}")).unwrap();
        let change = if url == "/about" { "src/components/ui/Button.tsx:Button" } else { "src/components/PostView.tsx:PostView" };
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_waterline"))
            .args(["--repo", fixture("expo").to_str().unwrap(), "--config", cfg.to_str().unwrap(), "--scenarios", change, "--on", url, "--maestro", dir.to_str().unwrap()])
            .output()
            .unwrap();
        let said = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success(), "{said}");
        (std::fs::read_to_string(dir.join(flow)).unwrap(), said)
    };
    let (about, post) = ("waterline-about-phone.yaml", "waterline-post-id-phone.yaml");

    // No scheme, or an empty one.
    for verify in ["", "scheme = \"\"\n"] {
        let (flow, said) = write(verify, "/about", about);
        assert!(flow.contains("LINK: \"\"") && flow.contains("  - needs-setup\n") && flow.contains("set scheme = "), "{flow}");
        assert!(said.contains("warning: 1 of 1 cannot open the screen, set scheme = \"...\" in [verify]: about-phone"), "{said}");
    }
    // The opener stops there: it never opens an empty link.
    let open = std::fs::read_to_string(dir.join("waterline.open.yaml")).unwrap();
    assert!(open.find("${LINK != ''}").unwrap() < open.find("openLink: ${LINK}").unwrap(), "{open}");

    // A scheme, but no path for a screen with a parameter.
    let (flow, said) = write("scheme = \"example\"\n", "/post/[id]", post);
    assert!(flow.contains("needs-setup") && !flow.contains("set scheme"), "{flow}");
    assert!(said.contains("path = \"...\" in [[verify.screen]] with url = \"/post/[id]\""), "{said}");

    // Everything set.
    let (flow, said) = write("scheme = \"example\"\n", "/about", about);
    assert!(!flow.contains("needs-setup") && !said.contains("warning"), "{flow}{said}");

    // An opener of the app's own that goes by the path needs no scheme, but still a path.
    std::fs::write(dir.join("waterline.open.yaml"), "# no LINK here\nappId: a\n---\n- tapOn: ${SCREEN_PATH}\n").unwrap();
    let (flow, said) = write("", "/about", about);
    assert!(!flow.contains("needs-setup") && !said.contains("warning"), "{flow}{said}");
    let (flow, said) = write("", "/post/[id]", post);
    assert!(flow.contains("needs-setup") && !said.contains("set scheme"), "{flow}{said}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A visit as a line: `320: A, B if mode === 'loud', !wide`, with `?` for each visit it might share. Then a line per
/// change without one: `no visit: C`.
fn apart(tag: &str, platforms: &str, head: &str, body: &str) -> Vec<String> {
    let dir = std::env::temp_dir().join(format!("waterline-apart-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("app")).unwrap();
    let write = |f: &str, t: &str| std::fs::write(dir.join(f), t).unwrap();
    write("package.json", r#"{"name":"example","dependencies":{"expo-router":"*","react-native":"*"}}"#);
    write("waterline.toml", &format!("[verify]\nplatforms = {platforms}\n"));
    write("parts.tsx", &["A", "B", "C", "D"].map(|n| format!("export function {n}() {{ return <b>{n}</b> }}\n")).concat());
    write(
        "app/index.tsx",
        &format!(
            "import {{ useState }} from 'react';\nimport {{ Platform, useWindowDimensions }} from 'react-native';\nimport {{ useLocalSearchParams }} from 'expo-router';\nimport {{ A, B, C, D }} from '../parts';\nexport default function Home({{ mode, size, count }}) {{\n  {head}\n  {body}\n}}\n"
        ),
    );
    let used: Vec<String> = ["A", "B", "C", "D"].iter().filter(|n| body.contains(&format!("<{n} />"))).map(|n| format!("parts.tsx:{n}")).collect();
    let mut args = vec!["--scenarios"];
    args.extend(used.iter().map(String::as_str));
    let v = run_in(&dir, &args).0;
    std::fs::remove_dir_all(&dir).unwrap();
    let name = |c: &Value| c.as_str().unwrap().split(':').nth(1).unwrap().to_string();
    let mut out: Vec<String> = v["scenarios"].as_array().unwrap_or_else(|| panic!("{v:#}")).iter().map(|s| {
        let window = s["device"].as_str().map_or_else(|| s["viewport"]["width"].to_string(), |d| {
            let on: Vec<&str> = s["platforms"].as_array().unwrap().iter().map(|p| p.as_str().unwrap()).collect();
            format!("{d} {}", on.join("+"))
        });
        let mut covers: Vec<String> = s["covers"].as_array().unwrap().iter().map(name).collect();
        covers.sort();
        let needs: Vec<String> = s["needs"].as_array().unwrap().iter().map(|n| format!("{}{}", if n["holds"] == json!(true) { "" } else { "!" }, n["test"].as_str().unwrap())).collect();
        let needs = if needs.is_empty() { String::new() } else { format!(" if {}", needs.join(", ")) };
        format!("{window}: {}{needs}{}", covers.join(", "), "?".repeat(s["uncertain_with"].as_array().unwrap().len()))
    }).collect();
    out.sort();
    out.extend(v["unplanned"].as_array().unwrap().iter().map(|u| format!("no visit: {}", name(&u["change"]))));
    out
}

fn on_web(tag: &str, head: &str, body: &str) -> Vec<String> {
    apart(tag, r#"["web"]"#, head, body)
}

#[test]
fn nested_conditions_that_exclude_each_other_get_a_visit_each() {
    // The part outside every condition is in all of them.
    let nested = "if (mode === 'loud') { if (size === 'big') return <i><A /><D /></i>; return <i><B /><D /></i> }\n  return <i><C /><D /></i>;";
    assert_eq!(
        on_web("nested", "", nested),
        ["320: A, D if mode === 'loud', size === 'big'", "320: B, D if mode === 'loud', !size === 'big'", "320: C, D if !mode === 'loud'"]
    );
    // `else if` and `else` are behind every test before them, and so is the code after.
    for (tag, body) in [
        ("else", "if (mode === 'loud') { return <A /> } else if (mode === 'soft') { return <B /> } else { return <C /> }"),
        ("after", "if (mode === 'loud') { return <A /> } else if (mode === 'soft') { return <B /> }\n  return <C />;"),
    ] {
        assert_eq!(on_web(tag, "", body), ["320: A if mode === 'loud'", "320: B if !mode === 'loud', mode === 'soft'", "320: C if !mode === 'loud', !mode === 'soft'"], "{tag}");
    }
    // A change inside tests that exclude each other never draws: no visit, and it says so.
    assert_eq!(on_web("never", "", "return <i><A />{mode === 'loud' && (mode === 'soft' && <B />)}</i>;"), ["320: A", "no visit: B"]);
}

#[test]
fn ternaries_split_only_what_cannot_hold_at_once() {
    assert_eq!(
        on_web("chain", "", "return mode === 'loud' ? <A /> : mode === 'soft' ? <B /> : <C />;"),
        ["320: A if mode === 'loud'", "320: B if !mode === 'loud', mode === 'soft'", "320: C if !mode === 'loud', !mode === 'soft'"]
    );
    // Written another way, the same value: `soft` gives `not loud`, and 12 gives `more than 10`.
    assert_eq!(
        on_web("alias", "const loud = mode === 'loud';", "return <i>{loud ? <A /> : <B />}{mode === 'soft' && <C />}{mode !== 'loud' && <D />}</i>;"),
        ["320: A if loud", "320: B, C, D if !loud, mode !== 'loud', mode === 'soft'"]
    );
    assert_eq!(
        on_web("numbers", "", "return <i>{count > 10 ? <A /> : <B />}{count === 12 && <C />}</i>;"),
        ["320: A, C if count === 12, count > 10", "320: B if !count > 10"]
    );
    // Drawn on both sides: nothing to ask for.
    assert_eq!(on_web("both", "", "return mode ? <A /> : <p><A /></p>;"), ["320: A"]);
    // One of two uses is enough, and the visit asks for one that fits the rest.
    assert_eq!(
        on_web("either", "", "return <i>{mode === 'loud' && <A />}{mode === 'soft' && <A />}{mode === 'soft' && <B />}</i>;"),
        ["320: A, B if mode === 'soft'"]
    );
}

#[test]
fn what_the_source_does_not_tell_is_apart_and_flagged() {
    let body = "return <i>{open && <A />}{busy && <B />}</i>;";
    let state = "const [open] = useState(false); const [busy] = useState(false);";
    assert_eq!(on_web("state", state, body), ["320: A if open?", "320: B if busy?"]);
    // The visit chooses the URL, so its parameters go together, unless they exclude each other.
    assert_eq!(on_web("url", "const { open, busy } = useLocalSearchParams();", body), ["320: A, B if busy, open"]);
    let url = "const params = useLocalSearchParams();";
    assert_eq!(
        on_web("url-apart", url, "return <i>{params.tab === 'a' && <A />}{params.tab === 'b' && <B />}{params.open && <C />}</i>;"),
        ["320: A, C if params.open, params.tab === 'a'", "320: B if params.tab === 'b'"]
    );
    // A call can give anything, but the same call has one answer in one visit.
    assert_eq!(on_web("call", "", "return <i>{can(mode) ? <A /> : <B />}{can(size) && <C />}</i>;"), ["320: A if can(mode)?", "320: B if !can(mode)?", "320: C if can(size)??"]);
    // A name that changes in between is not one value.
    assert_eq!(on_web("changes", "let n = mode;", "const a = n && <A />;\n  n = size;\n  return <i>{a}{!n && <B />}</i>;"), ["320: A if n?", "320: B if !n?"]);
}

#[test]
fn a_test_of_the_platform_is_worked_out_per_platform() {
    let all = r#"["ios", "android", "web"]"#;
    let web = "const web = Platform.OS === 'web';";
    assert_eq!(apart("web", all, web, "return web ? <A /> : <B />;"), ["320: A if web", "phone ios+android: B if !web"]);
    let ios = "const ios = Platform.OS === 'ios';";
    assert_eq!(
        apart("ios", all, ios, "return <i>{ios ? <A /> : <B />}{mode === 'loud' ? <C /> : <D />}</i>;"),
        [
            "320: B, C if !ios, mode === 'loud'",
            "320: B, D if !ios, !mode === 'loud'",
            "phone android: B, C if !ios, mode === 'loud'",
            "phone android: B, D if !ios, !mode === 'loud'",
            "phone ios: A, C if ios, mode === 'loud'",
            "phone ios: A, D if ios, !mode === 'loud'",
        ]
    );
    // The platform and the window together: the wide layout of a phone app is on tablets only.
    let wide = "const wide = Platform.OS !== 'web' && useWindowDimensions().width >= 600;";
    assert_eq!(apart("wide", all, wide, "return wide ? <A /> : <B />;"), ["320: B if !wide", "600: B if !wide", "phone ios+android: B if !wide", "tablet ios+android: A if wide"]);
}
