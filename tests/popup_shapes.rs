//! Every way to open the same popup from a button, one line each: the ones waterline follows, and the known gaps. A gap
//! that gets closed moves up; a new way to open a popup is one more line.

mod common;
use common::run_in;
use std::process::Command;

const FILES: [(&str, &str); 14] = [
    ("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*","zustand":"*"}}"#),
    ("waterline.toml", "hubs = [\"store/\"]\n[surfaces]\nprimitives = { sheet = [\"Sheet\"] }\n"),
    ("ui/AddSheet.tsx", "import { Sheet } from 'ui-kit';\nexport function AddSheet({ visible }) { return <Sheet visible={visible} />; }\n"),
    ("ui/Button.tsx", "import { Pressable } from 'react-native';\nexport const Button = ({ onPress }) => <Pressable onPress={onPress} />;\nexport const Row = ({ label, onPress }) => <Pressable onPress={onPress}>{label}</Pressable>;\n"),
    ("store/ui.ts", "import { create } from 'zustand';\nexport const useUi = create((set) => ({ open: false, show: () => set({ open: true }) }));\n"),
    ("lib/useSheet.ts", "import { useState } from 'react';\nexport function useSheet() {\n  const [open, setOpen] = useState(false);\n  return { open, show: () => setOpen(true) };\n}\n"),
    // Sheets that swap their own content, by a kind, a flag and a ternary: no row opens the sheet that it is in.
    ("ui/SizeSheet.tsx", "import { useState } from 'react';\nimport { Sheet } from 'ui-kit';\nimport { Row } from './Button';\nexport function SizeSheet({ onClose }) {\n  const [page, setPage] = useState('list');\n  if (page !== 'list') return (<Sheet onClose={onClose}><Row label=\"Back\" onPress={() => setPage('list')} /></Sheet>);\n  return (<Sheet onClose={onClose} footer={<Row label=\"Foot\" onPress={() => setPage('foot')} />}><Row label=\"Bar\" onPress={() => setPage('bar')} /></Sheet>);\n}\n"),
    ("ui/NoteSheet.tsx", "import { useState } from 'react';\nimport { Sheet } from 'ui-kit';\nimport { Row } from './Button';\nexport function NoteSheet() {\n  const [adding, setAdding] = useState(false);\n  if (adding) return <Sheet><Row label=\"Done\" onPress={() => setAdding(false)} /></Sheet>;\n  return <Sheet><Row label=\"Add\" onPress={() => setAdding(true)} /></Sheet>;\n}\n"),
    ("ui/TagSheet.tsx", "import { useState } from 'react';\nimport { Sheet } from 'ui-kit';\nimport { Row } from './Button';\nexport function TagSheet() {\n  const [adding, setAdding] = useState(false);\n  return adding ? <Sheet><Row label=\"Done\" onPress={() => setAdding(false)} /></Sheet> : <Sheet><Row label=\"New\" onPress={() => setAdding(true)} /></Sheet>;\n}\n"),
    // A sheet that opens a second one on top, whose title is not known: both go by one id, but the step is real.
    ("ui/Rows.tsx", "import { useState } from 'react';\nimport { Sheet } from 'ui-kit';\nimport { Row } from './Button';\nexport function Rows({ a, b }) {\n  const [day, setDay] = useState(null);\n  return <><Sheet title={a}><Row label=\"Day\" onPress={() => setDay('mon')} /></Sheet>{day ? <Sheet title={b}><Row label=\"Other day\" onPress={() => setDay('tue')} /></Sheet> : null}</>;\n}\n"),
    ("ui/Cards.tsx", "import { useState } from 'react';\nimport { Sheet } from 'ui-kit';\nimport { Row } from './Button';\nexport function Cards({ a, b }) {\n  const [on, setOn] = useState(false);\n  return <><Sheet title={a}><Row label=\"More\" onPress={() => setOn(true)} /></Sheet>{on && <Sheet title={b}><Row label=\"Again\" onPress={() => setOn(true)} /></Sheet>}</>;\n}\n"),
    // One that opens another popup, one with its own button outside it, and two sheets that take turns.
    ("ui/PlanSheet.tsx", "import { useState } from 'react';\nimport { Sheet } from 'ui-kit';\nimport { AddSheet } from './AddSheet';\nimport { Row } from './Button';\nexport function PlanSheet() {\n  const [picking, setPicking] = useState(false);\n  if (picking) return <AddSheet />;\n  return <Sheet><Row label=\"Pick\" onPress={() => setPicking(true)} /></Sheet>;\n}\n"),
    ("ui/FilterSheet.tsx", "import { useState } from 'react';\nimport { Sheet } from 'ui-kit';\nimport { Row } from './Button';\nexport function FilterSheet() {\n  const [open, setOpen] = useState(false);\n  return <><Row label=\"Filter\" onPress={() => setOpen(true)} />{open && <Sheet />}</>;\n}\n"),
    ("ui/Turns.tsx", "import { useState } from 'react';\nimport { Sheet } from 'ui-kit';\nimport { Row } from './Button';\nexport function Turns() {\n  const [next, setNext] = useState(false);\n  if (next) return <Sheet title=\"Two\" />;\n  return <Sheet title=\"One\"><Row label=\"Next\" onPress={() => setNext(true)} /></Sheet>;\n}\n"),
];

/// (what, code before the return, what is returned)
type Shape = (&'static str, &'static str, &'static str);

const OPEN: &str = "const [open, setOpen] = useState(false);";

const FOLLOWED: &[Shape] = &[
    ("&&", OPEN, "<><Button onPress={() => setOpen(true)} />{open && <AddSheet />}</>"),
    ("!!", OPEN, "<><Button onPress={() => setOpen(true)} />{!!open && <AddSheet />}</>"),
    ("a prop", OPEN, "<><Button onPress={() => setOpen(true)} /><AddSheet visible={open} /></>"),
    ("a toggle", OPEN, "<><Button onPress={() => setOpen((o) => !o)} />{open && <AddSheet />}</>"),
    ("an item", "const [item, setItem] = useState(null);", "<><Button onPress={() => setItem({ id: 1 })} />{item && <AddSheet />}</>"),
    ("a field of the state", "const [s, setS] = useState({});", "<><Button onPress={() => setS({ add: true })} />{s.add && <AddSheet />}</>"),
    ("one of several", "const [kind, setKind] = useState(null);", "<><Button onPress={() => setKind('add')} />{kind === 'add' && <AddSheet />}</>"),
    ("React.useState", "const [open, setOpen] = React.useState(false);", "<><Button onPress={() => setOpen(true)} />{open && <AddSheet />}</>"),
    ("an element held in a const", "const [open, setOpen] = useState(false); const sheet = open ? <AddSheet /> : null;", "<><Button onPress={() => setOpen(true)} />{sheet}</>"),
    ("a function that draws it", "const [open, setOpen] = useState(false); const draw = () => open && <AddSheet />;", "<><Button onPress={() => setOpen(true)} />{draw()}</>"),
    ("a condition held in a const", "const [open, setOpen] = useState(false); const show = open && !busy;", "<><Button onPress={() => setOpen(true)} />{show && <AddSheet />}</>"),
    ("a condition of a condition", "const [kind, setKind] = useState(null); const add = kind === 'add'; const show = add && !busy;", "<><Button onPress={() => setKind('add')} /><AddSheet visible={show} /></>"),
    ("an early return", "const [open, setOpen] = useState(false); if (open) return <AddSheet />;", "<Button onPress={() => setOpen(true)} />"),
    ("an early return in a block", "const [open, setOpen] = useState(false); if (open) { log(); return <AddSheet />; }", "<Button onPress={() => setOpen(true)} />"),
    ("the setter as the handler", "const [item, setItem] = useState(null);", "<><Button onPress={setItem} />{item && <AddSheet />}</>"),
];

const GAPS: &[Shape] = &[
    ("useReducer", "const [s, dispatch] = useReducer(reduce, {});", "<><Button onPress={() => dispatch({ type: 'open' })} />{s.open && <AddSheet />}</>"),
    ("a ref", "const sheet = useRef(null);", "<><Button onPress={() => sheet.current?.present()} /><AddSheet ref={sheet} /></>"),
    ("a store", "const open = useUi((s) => s.open); const show = useUi((s) => s.show);", "<><Button onPress={show} />{open && <AddSheet />}</>"),
    ("a hook of your own", "const { open, show } = useSheet();", "<><Button onPress={show} /><AddSheet visible={open} /></>"),
];

/// Buttons that do not open it.
const NOT: &[Shape] = &[
    ("closing it", OPEN, "<><Button onPress={() => setOpen(false)} />{open && <AddSheet />}</>"),
    ("another kind", "const [kind, setKind] = useState(null); const add = kind === 'add';", "<><Button onPress={() => setKind('edit')} />{add && <AddSheet />}</>"),
    ("another state", "const [open, setOpen] = useState(false); const [busy, setBusy] = useState(false); const show = open;", "<><Button onPress={() => setBusy(true)} />{show && <AddSheet />}</>"),
    ("leaving the early return", "const [open, setOpen] = useState(false); if (!open) return <AddSheet />;", "<Button onPress={() => setOpen(true)} />"),
];

/// The shapes with an edge from the button to the sheet, or without one.
fn names(tag: &str, shapes: &[Shape], found: bool) -> Vec<&'static str> {
    let dir = std::env::temp_dir().join(format!("waterline-popups-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |f: &str, text: &str| {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    FILES.iter().for_each(|(f, text)| write(f, text));
    for (i, (_, before, jsx)) in shapes.iter().enumerate() {
        write(
            &format!("app/s{i}.tsx"),
            &format!("import * as React from 'react';\nimport {{ useReducer, useRef, useState }} from 'react';\nimport {{ AddSheet }} from '../ui/AddSheet';\nimport {{ Button }} from '../ui/Button';\nimport {{ useUi }} from '../store/ui';\nimport {{ useSheet }} from '../lib/useSheet';\nexport default function Screen({{ busy }}) {{\n  {before}\n  return {jsx};\n}}\n"),
        );
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    let (v, _) = run_in(&dir, &["--surfaces"]);
    let _ = std::fs::remove_dir_all(&dir);
    let edge = |i: usize| {
        let from = format!("screen:/s{i}");
        v["edges"].as_array().unwrap().iter().any(|e| {
            e["to"] == "sheet:AddSheet" && e["trigger"]["element"] == "Button" && e["from"].as_array().unwrap().iter().any(|f| *f == *from)
        })
    };
    (0..shapes.len()).filter(|&i| edge(i) == found).map(|i| shapes[i].0).collect()
}

#[test]
fn every_way_to_open_a_popup_is_followed() {
    assert_eq!(names("followed", FOLLOWED, false), [""; 0]);
}

/// Not a wish: it fails when one of them starts to work, so that the list stays true.
#[test]
fn the_known_gaps_are_still_gaps() {
    assert_eq!(names("gaps", GAPS, true), [""; 0]);
}

#[test]
fn a_button_that_does_not_open_it_has_no_edge() {
    assert_eq!(names("not", NOT, true), [""; 0]);
}

#[test]
fn a_control_inside_a_popup_does_not_open_that_popup() {
    let dir = std::env::temp_dir().join(format!("waterline-popups-inside-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let popups = ["SizeSheet", "NoteSheet", "TagSheet", "PlanSheet", "FilterSheet", "Turns", "Rows", "Cards"];
    let imports: String = popups.iter().map(|p| format!("import {{ {p} }} from '../ui/{p}';\n")).collect();
    let drawn: String = popups.iter().map(|p| format!("<{p} />")).collect();
    let home = format!("{imports}export default function Home() {{ return <>{drawn}</>; }}\n");
    for (f, text) in FILES.iter().copied().chain([("app/index.tsx", home.as_str())]) {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    let (v, _) = run_in(&dir, &["--surfaces"]);
    let (d, _) = run_in(&dir, &["--doctor"]);
    let _ = std::fs::remove_dir_all(&dir);
    let mut opens: Vec<String> =
        v["edges"].as_array().unwrap().iter().map(|e| format!("{} -> {}", e["trigger"]["label"].as_str().unwrap_or("?"), e["to"].as_str().unwrap())).collect();
    opens.sort();
    assert_eq!(opens, ["Day -> sheet:Rows", "Filter -> sheet:FilterSheet", "More -> sheet:Cards", "Next -> sheet:Turns/Two", "Pick -> sheet:AddSheet"]);
    let unknown = d["no_known_opener"]["popups_without_opener"].as_array().unwrap();
    for id in ["sheet:SizeSheet", "sheet:NoteSheet", "sheet:TagSheet"] {
        assert!(unknown.iter().any(|x| x == id), "{id}: {unknown:?}");
    }
}
