//! `--journeys` over small apps: which control leads from one step to the next.

mod common;
use common::run_in;
use serde_json::{Value, json};
use std::process::Command;

/// The edges of `--journeys` in a small app, one per journey of two steps: the trigger's `Element "label"` and the
/// `via`, or None where no edge leads to the second step.
fn edges(tag: &str, files: &[(&str, &str)], journeys: &[[&str; 2]]) -> Vec<Option<String>> {
    let dir = std::env::temp_dir().join(format!("waterline-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |f: &str, text: &str| {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    write("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*"}}"#);
    let list: Vec<Value> = journeys.iter().map(|steps| json!({ "name": steps[0], "steps": steps })).collect();
    write("waterline.journeys.json", &json!({ "cook": list }).to_string());
    for (f, text) in files {
        write(f, text);
    }
    for args in [&["init", "-q"][..], &["add", "-A"]] {
        assert!(Command::new("git").args(args).current_dir(&dir).status().unwrap().success());
    }
    let (v, _) = run_in(&dir, &["--journeys"]);
    std::fs::remove_dir_all(&dir).unwrap();
    let step = |j: &Value| {
        let e = &j["steps"][1]["edge"];
        let t = &e["trigger"];
        (!e.is_null()).then(|| match t["element"].as_str() {
            Some(el) => format!("{el} {} {}", t["label"], e["via"].as_str().unwrap()),
            None => format!("(no control) {}", e["via"].as_str().unwrap()),
        })
    };
    v["journeys"].as_array().unwrap_or_else(|| panic!("{v}")).iter().map(step).collect()
}

fn some(s: &str) -> Option<String> {
    Some(s.to_string())
}

const ADD_SHEET: (&str, &str) =
    ("ui/AddSheet.tsx", "import { Sheet } from 'ui-kit';\nexport function AddSheet() { return <Sheet />; }\n");

#[test]
fn a_popup_opened_from_a_menu_item_leaves_from_the_item() {
    let screen = |before: &str, menu: &str| {
        format!(
            "import {{ useState }} from 'react';\nimport {{ router }} from 'expo-router';\nimport {{ AddSheet }} from '../ui/AddSheet';\nexport default function Screen({{ extra }}) {{\n  const [sheet, setSheet] = useState(null);\n  {before}\n  return <>{menu}{{sheet === 'add' ? <AddSheet /> : null}}</>;\n}}\n"
        )
    };
    let inline = screen("", "<ActionSheet items={[{ label: 'Add', onPress: () => setSheet('add') }]} />");
    let held = screen("const items = [{ title: 'Add', onPress: () => setSheet('add') }];", "<ActionSheet items={items} />");
    let spread = screen(
        "const add = () => setSheet('add');\n  const items = [...(extra ? [{ text: 'Add', onPress: add }] : [])];",
        "<ActionSheet items={items} />",
    );
    let moves = screen("", "<ActionSheet items={[{ label: 'Basket', onPress: () => router.push('/basket') }]} />");
    // Negative controls: a value that shows another popup, and objects no element is passed.
    let other = screen("", "<ActionSheet items={[{ label: 'Edit', onPress: () => setSheet('edit') }]} />");
    let unused = screen("const items = [{ label: 'Add', onPress: () => setSheet('add') }];", "<ActionSheet items={[]} />");
    let got = edges(
        "menu-items",
        &[
            ADD_SHEET,
            ("app/inline.tsx", &inline),
            ("app/held.tsx", &held),
            ("app/spread.tsx", &spread),
            ("app/moves.tsx", &moves),
            ("app/other.tsx", &other),
            ("app/unused.tsx", &unused),
            ("app/basket.tsx", "export default function Basket() { return null; }\n"),
        ],
        &[
            ["screen:/inline", "sheet:AddSheet"],
            ["screen:/held", "sheet:AddSheet"],
            ["screen:/spread", "sheet:AddSheet"],
            ["screen:/moves", "screen:/basket"],
            ["screen:/other", "sheet:AddSheet"],
            ["screen:/unused", "sheet:AddSheet"],
        ],
    );
    let add = some("ActionSheet \"Add\" opens");
    assert_eq!(got, [add.clone(), add.clone(), add, some("ActionSheet \"Basket\" push"), None, None]);
}

#[test]
fn a_component_that_draws_one_popup_or_another_opens_each() {
    let screen = |name: &str| {
        format!(
            "import {{ useState }} from 'react';\nimport {{ {name} }} from '../ui/{name}';\nexport default function Screen() {{\n  const [asking, setAsking] = useState(false);\n  return <><Button title=\"Pay\" onPress={{() => setAsking(true)}} /><{name} visible={{asking}} /></>;\n}}\n"
        )
    };
    let two = screen("PayConfirm");
    let wrapped = screen("PayAsk");
    let mixed = screen("PayPanel");
    let import = "import { AlertDialog, ActionSheet } from 'ui-kit';\nimport { router } from 'expo-router';\n";
    let confirm = format!(
        "{import}export function PayConfirm({{ visible, wide }}) {{\n  const done = () => router.push('/done');\n  if (wide) return <AlertDialog visible={{visible}} title=\"Pay now?\" onConfirm={{done}} />;\n  return <ActionSheet visible={{visible}} title=\"Pay now?\" onConfirm={{done}} />;\n}}\n"
    );
    // Negative control: a component that also draws something of its own is not only a popup.
    let panel = format!(
        "{import}export function PayPanel({{ visible, wide }}) {{\n  if (wide) return <AlertDialog title=\"Pay now?\" />;\n  return <Card />;\n}}\n"
    );
    let got = edges(
        "either-popup",
        &[
            ("waterline.toml", "[surfaces]\nprimitives = { alert = [\"AlertDialog\"], menu = [\"ActionSheet\"] }\n"),
            ("ui/PayConfirm.tsx", &confirm),
            ("ui/PayAsk.tsx", "import { PayConfirm } from './PayConfirm';\nexport function PayAsk(props) { return <PayConfirm {...props} />; }\n"),
            ("ui/PayPanel.tsx", &panel),
            ("app/two.tsx", &two),
            ("app/wrapped.tsx", &wrapped),
            ("app/mixed.tsx", &mixed),
            ("app/done.tsx", "export default function Done() { return null; }\n"),
        ],
        &[
            ["screen:/two", "alert:PayConfirm/Pay now?"],
            ["screen:/two", "menu:PayConfirm/Pay now?"],
            ["screen:/wrapped", "alert:PayConfirm/Pay now?"],
            ["screen:/wrapped", "menu:PayConfirm/Pay now?"],
            ["alert:PayConfirm/Pay now?", "screen:/done"],
            ["menu:PayConfirm/Pay now?", "screen:/done"],
            ["screen:/mixed", "alert:PayPanel/Pay now?"],
        ],
    );
    let pay = some("Button \"Pay\" opens");
    assert_eq!(got[..4], vec![pay; 4]);
    assert_eq!(got[4..], [some("AlertDialog \"Pay now?\" push"), some("AlertDialog \"Pay now?\" push"), None]);
}

#[test]
fn a_link_held_in_a_const_is_followed() {
    let screen = |before: &str, body: &str| {
        format!(
            "import {{ Link, router }} from 'expo-router';\n{before}\nexport default function Screen({{ to }}) {{ return {body}; }}\n"
        )
    };
    let button = |to: &str| format!("<Button label=\"Basket\" onPress={{() => router.push({to})}} />");
    let named = "import { BASKET_PATH, BASKET_HREF as to_basket, last } from '../lib';";
    let files = [
        ("app/literal.tsx", screen("", &button("'/basket'"))),
        ("app/local.tsx", screen("const BASKET = '/basket';", &button("BASKET"))),
        ("app/imported.tsx", screen(named, &button("BASKET_PATH"))),
        ("app/cast.tsx", screen(named, &button("to_basket"))),
        ("app/namespace.tsx", screen("import * as paths from '../lib/paths';", &button("paths.BASKET_OBJECT"))),
        ("app/link.tsx", screen(named, "<Link href={BASKET_PATH}>Basket</Link>")),
        // Negative controls: a variable that may change, and a prop.
        ("app/changed.tsx", screen(named, &button("last"))),
        ("app/prop.tsx", screen("", &button("to"))),
        ("app/basket.tsx", "export default function Basket() { return null; }\n".to_string()),
        ("lib/index.ts", "export * from './paths';\n".to_string()),
        (
            "lib/paths.ts",
            "export const BASKET_PATH = '/basket';\nexport const BASKET_HREF = BASKET_PATH as unknown as Href;\nexport const BASKET_OBJECT = { pathname: '/basket', params: {} };\nexport let last = '/basket';\n".to_string(),
        ),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(f, t)| (*f, t.as_str())).collect();
    let from = ["literal", "local", "imported", "cast", "namespace", "link", "changed", "prop"].map(|s| format!("screen:/{s}"));
    let journeys: Vec<[&str; 2]> = from.iter().map(|s| [s.as_str(), "screen:/basket"]).collect();
    let got = edges("const-links", &files, &journeys);
    let push = some("Button \"Basket\" push");
    assert_eq!(got[..5], vec![push; 5]);
    assert_eq!(got[5..], [some("Link \"Basket\" link"), None, None]);
}

#[test]
fn a_move_through_an_imported_function_leaves_from_the_card_or_sheet_that_calls_it() {
    let files = [
        ("waterline.toml", "[surfaces]\nnotices = [\"ui/HomeCards.tsx:cards\"]\n"),
        ("lib/paths.ts", "export const BASKET = '/basket';\n"),
        // Through a function of its own file, and a path held in another file. `load` only fetches.
        (
            "lib/resume.ts",
            "import { router } from 'expo-router';\nimport { BASKET } from './paths';\nfunction go() { router.push(BASKET); }\nexport function resumeOrder() { go(); }\nexport const restart = () => router.replace('/basket');\nexport function load() { return fetch('x'); }\n",
        ),
        ("lib/index.ts", "export * from './resume';\n"),
        (
            "ui/HomeCards.tsx",
            "import { router } from 'expo-router';\nimport { load, resumeOrder as resume } from '../lib';\nimport * as orders from '../lib/resume';\nfunction DirectCard() { return <Button label=\"Direct\" onPress={() => router.push('/basket')} />; }\nfunction HelperCard() { return <Button label=\"Helper\" onPress={() => resume()} />; }\nfunction NamedCard() { return <Button label=\"Named\" onPress={resume} />; }\nfunction SpaceCard() { const again = () => orders.restart(); return <Button label=\"Space\" onPress={again} />; }\nfunction LoadCard() { return <Button label=\"Load\" onPress={() => load()} />; }\nfunction EffectCard() { useEffect(() => resume(), []); return <Button label=\"Effect\" onPress={() => load()} />; }\nconst cards = { direct: <DirectCard />, helper: <HelperCard />, named: <NamedCard />, space: <SpaceCard />, load: <LoadCard />, effect: <EffectCard /> };\nexport function HomeCards({ kind }) { return cards[kind]; }\n",
        ),
        (
            "ui/PaySheet.tsx",
            "import { Sheet } from 'ui-kit';\nimport { resumeOrder } from '../lib/resume';\nexport function PaySheet() { return <Sheet><Menu items={[{ label: 'Resume', onPress: () => resumeOrder() }]} /></Sheet>; }\n",
        ),
        ("app/index.tsx", "import { HomeCards } from '../ui/HomeCards';\nexport default function Home() { return <HomeCards kind=\"direct\" />; }\n"),
        ("app/pay.tsx", "import { PaySheet } from '../ui/PaySheet';\nexport default function Pay() { return <PaySheet />; }\n"),
        ("app/basket.tsx", "export default function Basket() { return null; }\n"),
    ];
    let from = ["notice:direct", "notice:helper", "notice:named", "notice:space", "sheet:PaySheet", "notice:load", "notice:effect"];
    let journeys: Vec<[&str; 2]> = from.iter().map(|s| [*s, "screen:/basket"]).collect();
    let got = edges("imported-moves", &files, &journeys);
    assert_eq!(
        got,
        [
            some("Button \"Direct\" push"),
            some("Button \"Helper\" push"),
            some("Button \"Named\" push"),
            some("Button \"Space\" replace"),
            some("Menu \"Resume\" push"),
            // Negative controls: a function that does not navigate, and a call no control makes.
            None,
            None,
        ]
    );
}

#[test]
fn a_link_to_the_home_screen_is_an_edge_and_counts_as_opening_it() {
    let dir = std::env::temp_dir().join(format!("waterline-home-links-{}", std::process::id()));
    let screen = |body: &str| format!("import {{ Link, useRouter }} from 'expo-router';\nimport {{ HOME }} from '../lib/paths';\nexport default function Screen() {{ const router = useRouter(); return {body}; }}\n");
    let button = |act: &str| screen(&format!("<Button label=\"Done\" onPress={{() => {act}}} />"));
    let files = [
        ("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*"}}"#.to_string()),
        ("lib/paths.ts", "export const HOME = '/';\n".to_string()),
        // The home screen inside route groups.
        ("app/(tabs)/(home)/index.tsx", screen("<Link href=\"/link\">Link</Link>")),
        ("app/link.tsx", screen("<Link href=\"/\">Home</Link>")),
        ("app/replace.tsx", button("router.replace('/')")),
        ("app/held.tsx", button("router.push(HOME)")),
        ("app/group.tsx", button("router.push('/(tabs)')")),
        // Negative controls: text and a list, and a template that has a segment.
        ("app/text.tsx", button("save(path.replace('/', '-'), parts.push('/'), path.split('/'))")),
        ("app/other.tsx", button("router.push(`/${name}`)")),
    ];
    let _ = std::fs::remove_dir_all(&dir);
    for (f, text) in &files {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    for args in [&["init", "-q"][..], &["add", "-A"]] {
        assert!(Command::new("git").args(args).current_dir(&dir).status().unwrap().success());
    }
    let (v, _) = run_in(&dir, &["--surfaces"]);
    let mut from: Vec<&str> = v["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["to"] == "screen:/")
        .flat_map(|e| e["from"].as_array().unwrap())
        .map(|f| f.as_str().unwrap())
        .collect();
    from.sort_unstable();
    assert_eq!(from, ["screen:/group", "screen:/held", "screen:/link", "screen:/replace"], "{v}");
    let (v, _) = run_in(&dir, &["--screen", "/"]);
    assert_eq!(v["screens"][0]["opened_from"], json!(["/group", "/held", "/link", "/replace"]), "{v}");
    std::fs::remove_dir_all(&dir).unwrap();
}
