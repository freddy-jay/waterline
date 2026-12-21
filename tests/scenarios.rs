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
