//! Next.js, React Router (config and flat files) and the glob fallback, each on its own fixture app.

mod common;
use common::*;

fn layouts(v: &serde_json::Value) -> Vec<(String, u64)> {
    let mut l: Vec<(String, u64)> = v["layouts_draw"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            (
                l["file"].as_str().unwrap().to_string(),
                l["wraps"].as_u64().unwrap(),
            )
        })
        .collect();
    l.sort();
    l
}

#[test]
fn next_app_and_pages_routers() {
    let v = run("next", &["components/Card.tsx"]);
    assert_eq!(v["graph"]["adapter"], "next");
    assert_eq!(
        v["graph"]["screens"], 7,
        "/, /about, /blog/[slug], /docs/[...slug], /login, /_not-found, /legacy"
    );
    // `(marketing)` is dropped from the URL; the Pages Router page counts too.
    assert_eq!(urls(&v, "draws"), ["/about", "/blog/[slug]", "/legacy"]);
}

#[test]
fn next_layouts_wrap_their_folder() {
    let v = run("next", &["components/Nav.tsx"]);
    assert!(urls(&v, "draws").is_empty());
    // app/layout wraps the App Router pages, pages/_app wraps the Pages Router ones.
    assert_eq!(
        layouts(&v),
        [
            ("app/layout.tsx".to_string(), 6),
            ("pages/_app.tsx".to_string(), 1)
        ]
    );
    let v = run("next", &["components/Spinner.tsx"]);
    assert_eq!(
        layouts(&v),
        [("app/blog/[slug]/loading.tsx".to_string(), 1)]
    );
}

#[test]
fn next_links_and_catch_all() {
    let v = run("next", &["app/blog/[slug]/page.tsx"]);
    assert_eq!(
        urls(
            &serde_json::json!({ "x": v["opened_from"][0]["from"] }),
            "x"
        ),
        ["/"]
    );
    // `@modal` is a parallel route slot: dropped from the URL. Its link opens the catch-all docs page.
    let v = run("next", &["app/docs/[...slug]/page.tsx"]);
    assert_eq!(
        urls(
            &serde_json::json!({ "x": v["opened_from"][0]["from"] }),
            "x"
        ),
        ["/login"]
    );
}

#[test]
fn react_router_config() {
    let v = run("react-router", &["app/components/Button.tsx"]);
    assert_eq!(v["graph"]["adapter"], "react-router");
    assert_eq!(
        v["graph"]["screens"], 7,
        "/, /about, /login, /concerts, /concerts/:city, /dashboard, /dashboard/settings"
    );
    assert_eq!(urls(&v, "draws"), ["/about", "/dashboard"]);
    // The pathless auth layout wraps /login; the dashboard route wraps its child.
    assert_eq!(
        layouts(&v),
        [
            ("app/routes/auth/layout.tsx".to_string(), 1),
            ("app/routes/dashboard.tsx".to_string(), 1)
        ]
    );
    let v = run("react-router", &["app/routes/city.tsx"]);
    assert_eq!(v["draws"][0]["url"], "/concerts/:city");
    assert_eq!(
        urls(
            &serde_json::json!({ "x": v["opened_from"][0]["from"] }),
            "x"
        ),
        ["/"]
    );
}

#[test]
fn react_router_links_to_the_home_screen() {
    let dir = std::env::temp_dir().join(format!("waterline-rr-home-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    common::copy_dir(&common::fixture("react-router"), &dir);
    let write = |f: &str, body: &str| std::fs::write(dir.join("app/routes").join(f), format!("export default function Page() {{ {body} }}\n")).unwrap();
    write("about.tsx", "return <NavLink to=\"/\">Home</NavLink>;");
    write("settings.tsx", "const navigate = useNavigate(); return <Button onClick={() => navigate('/')} />;");
    // Negative control: a separator.
    write("concerts.tsx", "return <Crumbs parts={path.split('/')} separator=\"/\" />;");
    assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(&dir).status().unwrap().success());
    let (v, _) = common::run_in(&dir, &["app/routes/home.tsx"]);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(urls(&serde_json::json!({ "x": v["opened_from"][0]["from"] }), "x"), ["/about", "/dashboard/settings"], "{v}");
}

#[test]
fn react_router_flat_routes() {
    let v = run("react-router-flat", &["app/routes/concerts.$city/Map.tsx"]);
    assert_eq!(urls(&v, "draws"), ["/concerts/:city"]);
    let v = run("react-router-flat", &["app/root.tsx"]);
    assert_eq!(layouts(&v), [("app/root.tsx".to_string(), 5)]);
    // concerts.tsx is the parent of concerts.$city, not of concerts_.mine (the trailing _ opts out of nesting).
    let v = run("react-router-flat", &["app/routes/concerts.tsx"]);
    assert_eq!(layouts(&v), [("app/routes/concerts.tsx".to_string(), 1)]);
    let v = run("react-router-flat", &["app/routes/_auth.login.tsx"]);
    assert_eq!(urls(&v, "draws"), ["/login"]);
}

#[test]
fn glob_fallback() {
    let v = run("glob", &["src/components/Avatar.tsx"]);
    assert_eq!(v["graph"]["adapter"], "glob");
    assert_eq!(urls(&v, "draws"), ["src/screens/ProfileScreen"]);
}
