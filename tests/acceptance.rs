//! Opt-in acceptance run on a real app. Set `WATERLINE_ACCEPTANCE` to a JSON file outside this repo:
//! `{ "repo": "/path/to/app", "cases": [{ "target": "src/x.ts:fn", "screens": 19, "layouts": 0 }] }`.

mod common;

#[test]
fn acceptance_table() {
    let Ok(path) = std::env::var("WATERLINE_ACCEPTANCE") else {
        eprintln!("WATERLINE_ACCEPTANCE not set: skipped");
        return;
    };
    let spec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let repo = std::path::PathBuf::from(spec["repo"].as_str().unwrap());
    let mut failures = Vec::new();
    for case in spec["cases"].as_array().unwrap() {
        let target = case["target"].as_str().unwrap();
        let (v, _) = common::run_in(&repo, &[target]);
        let got = (
            v["draws"].as_array().unwrap().len(),
            v["layouts_draw"].as_array().unwrap().len(),
        );
        let want = (
            case["screens"].as_u64().unwrap() as usize,
            case["layouts"].as_u64().unwrap() as usize,
        );
        if got != want {
            failures.push(format!("{target}: got {got:?}, want {want:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
