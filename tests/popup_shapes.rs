//! Every way to open the same popup from a button, one line each: the ones waterline follows, and the known gaps. A gap
//! that gets closed moves up; a new way to open a popup is one more line.

mod common;
use common::run_in;
use std::process::Command;

const FILES: [(&str, &str); 6] = [
    ("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*","zustand":"*"}}"#),
    ("waterline.toml", "hubs = [\"store/\"]\n[surfaces]\nprimitives = { sheet = [\"Sheet\"] }\n"),
    ("ui/AddSheet.tsx", "import { Sheet } from 'ui-kit';\nexport function AddSheet({ visible }) { return <Sheet visible={visible} />; }\n"),
    ("ui/Button.tsx", "import { Pressable } from 'react-native';\nexport const Button = ({ onPress }) => <Pressable onPress={onPress} />;\n"),
    ("store/ui.ts", "import { create } from 'zustand';\nexport const useUi = create((set) => ({ open: false, show: () => set({ open: true }) }));\n"),
    ("lib/useSheet.ts", "import { useState } from 'react';\nexport function useSheet() {\n  const [open, setOpen] = useState(false);\n  return { open, show: () => setOpen(true) };\n}\n"),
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
