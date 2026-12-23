//! Every way to write a link to the same screen, one line each: the ones waterline follows, and the known gaps. A gap that
//! gets closed moves up; a new way to write a link is one more line.

mod common;
use common::run_in;
use std::process::Command;

const PATHS: &str = "export const BASKET = '/basket';
export const ROUTES = { basket: '/basket', shop: { basket: '/basket' }, help: '/help' } as const;
export enum Route { Basket = '/basket', Help = '/help' }
export const LINKS = [{ label: 'Basket', href: '/basket' }];
";

const GO: &str = "export const go = (router) => router.push('/basket');\n";

const UI: &str = "import { Link } from 'expo-router';
import { Pressable } from 'react-native';
export const Nav = ({ to }) => <Link href={to}>Go</Link>;
export const Button = ({ onPress }) => <Pressable onPress={onPress} />;
";

/// (what, code before the return, what is returned)
type Shape = (&'static str, &'static str, &'static str);

const FOLLOWED: &[Shape] = &[
    ("a text", "", "<Link href=\"/basket\">Go</Link>"),
    ("a push", "", "<Button onPress={() => router.push('/basket')} />"),
    ("a navigate", "", "<Button onPress={() => router.navigate('/basket')} />"),
    ("a redirect", "", "<Redirect href=\"/basket\" />"),
    ("a redirect in an effect", "useEffect(() => { router.replace('/basket'); }, []);", "null"),
    ("a template with no value", "", "<Link href={`/basket`}>Go</Link>"),
    ("a template with a query", "", "<Link href={`/basket?from=${from}`}>Go</Link>"),
    ("a text and a query", "", "<Link href={'/basket?from=' + from}>Go</Link>"),
    ("a const and a query", "", "<Link href={`${BASKET}?from=${from}`}>Go</Link>"),
    ("a const + a query", "", "<Link href={BASKET + '?from=home'}>Go</Link>"),
    ("an imported const", "", "<Link href={BASKET}>Go</Link>"),
    ("a const of a namespace", "", "<Link href={paths.BASKET}>Go</Link>"),
    ("a field of an object", "", "<Link href={ROUTES.basket}>Go</Link>"),
    ("a field in brackets", "", "<Link href={ROUTES['basket']}>Go</Link>"),
    ("a field of a field", "", "<Link href={ROUTES.shop.basket}>Go</Link>"),
    ("a field through a namespace", "", "<Link href={paths.ROUTES.shop.basket}>Go</Link>"),
    ("a field of a local object", "const to = { basket: { pathname: '/basket' } };", "<Link href={to.basket}>Go</Link>"),
    ("a member of an enum", "", "<Link href={Route.Basket}>Go</Link>"),
    ("a router by another name", "const nav = useRouter();", "<Button onPress={() => nav.push('/basket')} />"),
    ("a method taken out of the router", "const { push } = useRouter();", "<Button onPress={() => push('/basket')} />"),
    ("a method under another name", "const { replace: swap } = useRouter();", "<Button onPress={() => swap(ROUTES.basket)} />"),
    ("useCallback", "const open = useCallback(() => router.push('/basket'), []);", "<Button onPress={open} />"),
    ("a timer", "", "<Button onPress={() => setTimeout(() => router.push('/basket'), 1)} />"),
    ("a promise", "", "<Button onPress={() => save().then(() => router.push('/basket'))} />"),
    ("a function that is given the router", "", "<Button onPress={() => go(router)} />"),
];

const GAPS: &[Shape] = &[
    ("a prop of a component that links", "", "<Nav to=\"/basket\" />"),
    ("a field picked by a value", "", "<Link href={ROUTES[from]}>Go</Link>"),
    ("a list of links", "", "<>{LINKS.map((l) => <Link key={l.label} href={l.href}>Go</Link>)}</>"),
    ("spread props", "const props = { href: '/basket' };", "<Link {...props}>Go</Link>"),
    ("a variable that may change", "let to = '/basket';", "<Link href={to}>Go</Link>"),
    ("a path from useMemo", "const to = useMemo(() => '/basket', []);", "<Link href={to}>Go</Link>"),
    ("one of two methods", "", "<Button onPress={() => (from ? router.push : router.replace)('/basket')} />"),
    ("a bound method", "", "<Button onPress={router.push.bind(null, '/basket')} />"),
];

/// Whether an edge leads from a screen with this code to `/basket`, and to no other screen.
fn followed(shapes: &[Shape]) -> Vec<bool> {
    let dir = std::env::temp_dir().join(format!("waterline-links-{}-{}", shapes.len(), std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for d in ["app", "lib", "ui"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    let write = |f: &str, text: &str| std::fs::write(dir.join(f), text).unwrap();
    write("package.json", r#"{"dependencies":{"expo-router":"*","react-native":"*"}}"#);
    write("lib/paths.ts", PATHS);
    write("lib/go.ts", GO);
    write("ui/kit.tsx", UI);
    write("app/basket.tsx", "export default function Basket() { return null; }\n");
    write("app/help.tsx", "export default function Help() { return null; }\n");
    for (i, (_, before, jsx)) in shapes.iter().enumerate() {
        // Only what the code names is imported, as an import of a namespace uses all of it.
        let from = |spec: &str, names: &[&str]| {
            let used: Vec<&str> = names.iter().copied().filter(|n| before.contains(n) || jsx.contains(n)).collect();
            if used.is_empty() { String::new() } else { format!("import {{ {} }} from '{spec}';\n", used.join(", ")) }
        };
        let mut text = from("expo-router", &["Link", "Redirect", "router", "useRouter"]);
        text += &from("react", &["useCallback", "useEffect", "useMemo"]);
        text += &from("../ui/kit", &["Nav", "Button"]);
        text += &if jsx.contains("paths.") { "import * as paths from '../lib/paths';\n".to_string() } else { from("../lib/paths", &["BASKET", "ROUTES", "Route.", "LINKS"]).replace("Route.", "Route") };
        text += if jsx.contains("go(") { "import { go } from '../lib/go';\n" } else { "" };
        text += &format!("export default function Screen({{ from }}) {{\n  {before}\n  return {jsx};\n}}\n");
        write(&format!("app/s{i}.tsx"), &text);
    }
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    let (v, _) = run_in(&dir, &["--surfaces"]);
    let _ = std::fs::remove_dir_all(&dir);
    let to = |i: usize| -> Vec<&str> {
        let from = format!("screen:/s{i}");
        let mut to: Vec<&str> =
            v["edges"].as_array().unwrap().iter().filter(|e| e["from"].as_array().unwrap().iter().any(|f| *f == *from)).map(|e| e["to"].as_str().unwrap()).collect();
        to.dedup();
        to
    };
    (0..shapes.len())
        .map(|i| match to(i).as_slice() {
            [] => false,
            ["screen:/basket"] => true,
            other => panic!("{}: {other:?}", shapes[i].0),
        })
        .collect()
}

fn names(shapes: &[Shape], found: bool) -> Vec<&'static str> {
    followed(shapes).into_iter().zip(shapes).filter(|(f, _)| *f == found).map(|(_, s)| s.0).collect()
}

#[test]
fn every_way_to_write_a_link_is_followed() {
    assert_eq!(names(FOLLOWED, false), [""; 0]);
}

/// Not a wish: it fails when one of them starts to work, so that the list stays true.
#[test]
fn the_known_gaps_are_still_gaps() {
    assert_eq!(names(GAPS, true), [""; 0]);
}
