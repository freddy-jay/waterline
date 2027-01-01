//! `--conflicts`: two migrations that replace the same database object, which git merges without a word.

mod common;
use common::*;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;

const DIR: &str = "supabase/migrations";
const GIFT: &str = "  if p ? 'gift' then perform wrap(p); end if;\n";
const COUPON: &str = "  perform discount(p);\n";

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// `save_order()` with more lines in its body.
fn save(more: &str) -> String {
    format!("create or replace function save_order(p jsonb) returns void language plpgsql as $$\nbegin\n  insert into orders (id) values (p->>'id');\n{more}end $$;\n")
}

struct Shop(std::path::PathBuf);

impl Shop {
    /// A repo whose base defines `save_order()`.
    fn new(tag: &str) -> Shop {
        let s = Shop(temp_repo(tag));
        s.commit("20270101_init.sql", &save(""));
        s
    }

    /// Adds migrations to the branch that is checked out.
    fn commit(&self, file: &str, text: &str) {
        std::fs::create_dir_all(self.0.join(DIR)).unwrap();
        std::fs::write(self.0.join(DIR).join(file), text).unwrap();
        git(&self.0, &["add", "-A"]);
        git(&self.0, &["commit", "-qm", file]);
    }

    /// A worktree on a new branch of `main`, with one migration.
    fn branch(&self, name: &str, file: &str, text: &str) {
        let dir = self.0.with_extension(name);
        let _ = std::fs::remove_dir_all(&dir);
        git(&self.0, &["worktree", "add", "-q", "-b", name, dir.to_str().unwrap(), "main"]);
        std::fs::write(dir.join(DIR).join(file), text).unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", name]);
    }

    fn args<'a>(names: &[&'a str]) -> Vec<&'a str> {
        let mut args = vec!["--conflicts", "--diff", "main"];
        args.extend(names.iter().flat_map(|n| ["--worktree", *n]));
        args
    }

    fn sql(&self, names: &[&str]) -> Vec<Value> {
        let (v, _) = run_in(&self.0, &Shop::args(names));
        v["conflicts"].as_array().unwrap().iter().filter(|c| c["kind"] == "sql").cloned().collect()
    }

    fn text(&self, names: &[&str], more: &[&str]) -> (String, i32) {
        let out = Command::new(env!("CARGO_BIN_EXE_waterline")).args(["--repo", self.0.to_str().unwrap()]).args(Shop::args(names)).args(more).output().unwrap();
        (String::from_utf8(out.stdout).unwrap(), out.status.code().unwrap())
    }
}

impl Drop for Shop {
    fn drop(&mut self) {
        for d in std::fs::read_dir(self.0.join(".git/worktrees")).into_iter().flatten().flatten() {
            if let Ok(t) = std::fs::read_to_string(d.path().join("gitdir")) {
                let _ = std::fs::remove_dir_all(Path::new(t.trim()).parent().unwrap());
            }
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn two_branches_that_replace_one_function() {
    let s = Shop::new("sql-replaced");
    s.branch("gift", "20270102_gift.sql", &save(GIFT));
    s.branch("coupon", "20270103_coupon.sql", &save(COUPON));
    assert_eq!(
        s.sql(&["coupon", "gift"]),
        [json!({
            "kind": "sql", "sets": ["gift", "coupon"], "object": "function save_order(jsonb)", "type": "function", "problem": "replaced",
            "definitions": [{ "file": "supabase/migrations/20270102_gift.sql", "line": 1 }, { "file": "supabase/migrations/20270103_coupon.sql", "line": 1 }],
            "start": { "file": "supabase/migrations/20270101_init.sql", "line": 1 },
            "missing": [{ "text": GIFT.trim(), "line": 4 }], "back": [], "by_name": true, "refused": false,
        })]
    );
    let (text, code) = s.text(&["gift", "coupon"], &["--fail-on", "same"]);
    assert_eq!(code, 2, "{text}");
    assert!(text.contains("the one of coupon runs last, by file name: it replaces the other, without what gift changed"), "{text}");
    assert!(text.contains("coordinate gift and coupon (same declaration or database object"), "{text}");
    assert!(!text.contains("Independent") && !text.contains("nothing to compare"), "{text}");
    let (text, _) = s.text(&["gift", "coupon"], &["--brief"]);
    assert!(text.contains("coupon replaces function save_order(jsonb) without what gift changed in it"), "{text}");
}

#[test]
fn a_branch_behind_a_base_that_replaced_the_function() {
    let s = Shop::new("sql-base");
    s.branch("gift", "20270105_gift.sql", &save(GIFT));
    s.branch("early", "20270102_early.sql", &save(GIFT));
    s.commit("20270104_coupon.sql", &save(COUPON));
    s.branch("fresh", "20270106_both.sql", &save(&format!("{COUPON}{GIFT}")));
    let found = s.sql(&["gift"]);
    assert_eq!((found.len(), &found[0]["sets"], &found[0]["missing"][0]["text"]), (1, &json!([null, "gift"]), &json!(COUPON.trim())));
    let found = s.sql(&["early"]);
    assert_eq!((found.len(), &found[0]["sets"]), (1, &json!(["early", null])), "the base's file runs last by name");
    assert_eq!(s.sql(&["fresh"]), [] as [Value; 0], "it started from the base's text");
    let (text, _) = s.text(&["gift"], &[]);
    assert!(text.contains("start again from the text of main, in a file that runs after it"), "{text}");
}

#[test]
fn what_loses_nothing_is_quiet() {
    let s = Shop::new("sql-quiet");
    s.branch("gift", "20270102_gift.sql", &save(GIFT));
    s.branch("both", "20270103_both.sql", &save(&format!("{GIFT}  -- and the coupon\n{COUPON}")));
    s.branch("other", "20270104_other.sql", &save(COUPON).replace("p jsonb", "p jsonb, n int"));
    s.branch("grant", "20270105_grant.sql", "grant execute on function save_order(jsonb) to app;\ncomment on function save_order(jsonb) is 'x';\n");
    s.branch("calls", "20270106_calls.sql", "create function close_order(p jsonb) returns void language sql as $$ select save_order(p) $$;\n");
    s.branch("down", "20270107_x.down.sql", &save(""));
    assert_eq!(s.sql(&["gift", "both", "other", "grant", "calls", "down"]), [] as [Value; 0]);
    let (text, code) = s.text(&["gift", "grant"], &["--fail-on", "same"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("SQL was only partly compared") && text.contains("gift and grant") && !text.contains("Independent"), "{text}");
}

#[test]
fn a_function_that_renames_the_one_before_it_and_calls_it() {
    let s = Shop::new("sql-wraps");
    let wrap = |old: &str, more: &str| {
        format!("alter function public.save_order(jsonb) rename to {old};\n{}", save(&format!("  perform public.{old}(p);\n{more}")))
    };
    s.branch("gift", "20270102_gift.sql", &wrap("save_before_gift", GIFT));
    s.branch("coupon", "20270103_coupon.sql", &wrap("save_before_coupon", COUPON));
    s.branch("plain", "20270104_plain.sql", &save("  perform log(p);\n"));
    s.branch("unused", "20270105_unused.sql", &format!("alter function save_order(jsonb) rename to save_old;\n{}", save("")));
    s.branch("twin", "20270106_twin.sql", &wrap("save_before_gift", "  perform count(p);\n"));
    assert_eq!(s.sql(&["gift", "coupon"]), [] as [Value; 0], "the one of coupon calls the one of gift");
    for last in ["plain", "unused"] {
        assert_eq!(s.sql(&["gift", last])[0]["problem"], "replaced", "{last} does not call the one before it");
    }
    let found = s.sql(&["gift", "twin"]);
    assert_eq!((found.len(), &found[0]["object"], &found[0]["problem"]), (1, &json!("function save_before_gift"), &json!("twice")));
}

#[test]
fn a_function_that_calls_what_the_other_branch_changes() {
    const TOTAL: &str = "create or replace function order_total(p jsonb) returns int language sql as $$ select 1 $$;\n";
    let s = Shop::new("sql-calls");
    s.commit("20270102_total.sql", TOTAL);
    let calls = |more: &str| save(&format!("  perform order_total(p);\n{more}"));
    s.branch("coupon", "20270103_coupon.sql", &calls(COUPON));
    s.branch("cents", "20270104_cents.sql", &TOTAL.replace("select 1", "select 100"));
    s.branch("path", "20270105_path.sql", &TOTAL.replace(" as $$", " set search_path = '' as $$"));
    s.branch("gone", "20270106_gone.sql", "drop function order_total(jsonb);\n");
    s.branch("gift", "20270107_gift.sql", "create function wrap(p jsonb) returns void language sql as $$ select 1 $$;\n");
    let builds = |names: &[&str]| -> Vec<Value> {
        let (v, _) = run_in(&s.0, &Shop::args(names));
        v["conflicts"].as_array().unwrap().iter().filter(|c| c["kind"] == "builds_on").cloned().collect()
    };
    assert_eq!(
        builds(&["coupon", "cents"]),
        [json!({
            "kind": "builds_on", "set": "coupon", "on": "cents", "note": "in any order", "more": 0,
            "declaration": { "id": "supabase/migrations/20270104_cents.sql:order_total()", "line": 1 },
            "chain": [{ "id": "supabase/migrations/20270103_coupon.sql:save_order()", "line": 1 }, { "id": "order_total()", "line": null }],
        })]
    );
    assert_eq!(builds(&["coupon", "gone"]).len(), 0, "no order helps when it is dropped");
    assert_eq!(builds(&["coupon", "path"]).len(), 0, "the same answer, found by a safer path");
    assert_eq!(builds(&["gift", "cents"]).len(), 0, "save_order() calls it, and no branch changes save_order()");
    let (text, code) = s.text(&["coupon", "cents"], &["--fail-on", "builds-on"]);
    assert!(code == 2 && text.contains("no merge order helps: test save_order() with the new order_total()"), "{text}");
    assert!(text.contains("coordinate") && !text.contains("then coupon"), "{text}");
}

#[test]
fn what_one_drops_and_the_other_uses_has_no_order() {
    let s = Shop::new("sql-drops");
    s.commit("20270102_note.sql", "alter table orders add column note text;\ncreate function total(p int) returns int language sql as $$ select p $$;\n");
    s.branch("no-note", "20270103_no_note.sql", "alter table orders drop column note;\n");
    s.branch("notes", "20270104_notes.sql", "create view order_notes as select o.note from orders o;\n");
    s.branch("taxed", "20270105_taxed.sql", "drop function total(int);\ncreate function total(p int, tax int default 0) returns int language sql as $$ select p + tax $$;\n");
    s.branch("calls", "20270106_calls.sql", "create view totals as select total(o.id) from orders o;\n");
    let (v, _) = run_in(&s.0, &Shop::args(&["no-note", "notes"]));
    assert_eq!(
        v["conflicts"],
        json!([{
            "kind": "relies", "reason": "dropped", "set": "notes", "on": "no-note", "subject": "column orders.note", "field": "note", "in": "view order_notes",
            "changed": { "file": "supabase/migrations/20270103_no_note.sql", "line": 1 },
            "relies": { "file": "supabase/migrations/20270104_notes.sql", "line": 1 },
        }])
    );
    assert_eq!((&v["order"]["coordinate"], &v["order"]["layers"]), (&json!(["no-note", "notes"]), &json!([])));
    let (text, code) = s.text(&["no-note", "notes"], &["--fail-on", "builds-on"]);
    assert!(code == 2 && text.contains("notes uses it in view order_notes (supabase/migrations/20270104_notes.sql:1): whichever runs first"), "{text}");
    let (v, _) = run_in(&s.0, &Shop::args(&["taxed", "calls"]));
    assert_eq!((v["conflicts"].as_array().unwrap().len(), &v["conflicts"][0]["kind"]), (1, &json!("builds_on")), "the new one takes the call");
}

#[test]
fn many_migrations_joined_into_one_are_no_change() {
    let s = Shop::new("sql-joined");
    s.branch("gift", "20270105_gift.sql", &save(GIFT));
    git(&s.0, &["rm", "-q", &format!("{DIR}/20270101_init.sql")]);
    s.commit("20270104_all.sql", &save("").replace("function save_order(p jsonb)", "function \"public\".\"save_order\"(\"p\" \"jsonb\")").replace("returns void language plpgsql", "language plpgsql returns void"));
    assert_eq!(s.sql(&["gift"]), [] as [Value; 0]);
}

#[test]
fn a_dropped_object_and_a_column_added_twice() {
    let s = Shop::new("sql-dropped");
    s.branch("admin", "20270102_admin.sql", "drop policy if exists \"members read\" on hooks;\n");
    s.branch("scope", "20270103_scope.sql", "drop policy if exists \"members read\" on hooks;\ncreate policy \"members read\" on hooks for select using (org = my_org());\nalter table orders add column note text;\n");
    s.branch("note", "20270104_note.sql", "alter table orders add column if not exists note jsonb;\n");
    let found = s.sql(&["admin", "scope", "note"]);
    let brief: Vec<(&Value, &Value)> = found.iter().map(|f| (&f["problem"], &f["object"])).collect();
    assert_eq!(brief, [(&json!("back"), &json!("policy members read on hooks")), (&json!("twice"), &json!("column orders.note"))]);
}

#[test]
fn two_sets_of_migrations_in_parallel_are_only_partly_compared() {
    let s = Shop::new("sql-parallel");
    let lib = s.0.join("src/lib");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("total.ts"), "export const total = (n: number) => n;\n").unwrap();
    s.commit("20270102_x.sql", "grant usage on schema public to app;\n");
    s.branch("cents", "20270103_cents.sql", "grant usage on schema public to app;\n");
    let dir = |name: &str| s.0.with_extension(name);
    std::fs::remove_file(dir("cents").join(DIR).join("20270103_cents.sql")).unwrap();
    std::fs::write(dir("cents").join("src/lib/total.ts"), "export const total = (n: number) => n * 100;\n").unwrap();
    for name in ["gift", "coupon"] {
        s.branch(name, &format!("20270104_{name}.sql"), &format!("create function {name}() returns int language sql as $$ select 1 $$;\n"));
        std::fs::write(dir(name).join(format!("src/lib/{name}.ts")), format!("import {{ total }} from './total';\nexport const {name} = () => total(1);\n")).unwrap();
    }
    let (text, _) = s.text(&["cents", "gift", "coupon"], &[]);
    assert!(text.contains("Suggested order: cents, then gift and coupon in parallel"), "{text}");
    assert!(text.contains("SQL was only partly compared (objects that two sets define, and calls between them): gift and coupon"), "{text}");
}

#[test]
fn a_branch_that_holds_an_earlier_form_of_a_migration() {
    let s = Shop::new("sql-behind");
    s.branch("old", "20270102_gift.sql", &save("  perform gift(p);\n"));
    s.branch("coupon", "20270103_coupon.sql", &save(&format!("{GIFT}{COUPON}")));
    assert_eq!(s.sql(&["old", "coupon"]).len(), 1, "both are open");
    s.commit("20270102_gift.sql", &save(GIFT));
    // A test is no migration: Git merges it or says so.
    for (dir, text) in [(s.0.clone(), "select 1;\n"), (s.0.with_extension("old"), "select 2;\n")] {
        std::fs::create_dir_all(dir.join("supabase/tests")).unwrap();
        std::fs::write(dir.join("supabase/tests/gift.sql"), text).unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "test"]);
    }
    let (v, _) = run_in(&s.0, &Shop::args(&["old", "coupon"]));
    assert_eq!(v["conflicts"].as_array().unwrap().iter().filter(|c| c["kind"] == "sql").count(), 0, "{v}");
    let old = |n: &str| v["sets"].as_array().unwrap().iter().find(|s| s["name"] == n).unwrap()["old_migrations"].clone();
    assert_eq!((old("old"), old("coupon")), (json!(["supabase/migrations/20270102_gift.sql"]), json!([])));
    let (text, _) = s.text(&["old", "coupon"], &[]);
    assert!(text.contains("Behind: holds migrations that main has with another text") && text.contains("\n  old   supabase/migrations/20270102_gift.sql\n"), "{text}");
}

#[test]
fn pairs_about_one_function_are_one_block() {
    let s = Shop::new("sql-block");
    s.branch("gift", "20270102_gift.sql", &save(GIFT));
    s.branch("gift-page", "20270102_gift.sql", &save(GIFT));
    s.branch("coupon", "20270103_coupon.sql", &save(COUPON));
    s.branch("receipt", "20270104_receipt.sql", "drop function save_order(jsonb);\n");
    let (text, _) = s.text(&["gift", "gift-page", "coupon", "receipt"], &[]);
    let from = text.find("Same database object").unwrap();
    let block = text[from..].split("\n\n").next().unwrap();
    assert_eq!(
        block,
        format!(
            "Same database object in two migrations, which Git merges without a word: 5
  function save_order(jsonb)   5 pairs
      supabase/migrations/20270102_gift.sql:1  gift, gift-page
      supabase/migrations/20270103_coupon.sql:1  coupon
      supabase/migrations/20270104_receipt.sql:1  receipt
      coupon replaces the one of gift and gift-page, without: {}  (supabase/migrations/20270102_gift.sql:4)
      receipt drops the one of gift, gift-page and coupon
      each one to land must start from the text of the one before, in a file that runs after it",
            GIFT.trim()
        )
    );
}

#[test]
fn a_function_that_gives_back_other_columns_is_refused() {
    let lines = |head: &str, columns: &str| format!("{head} function cart_lines(p uuid) returns table ({columns}) language sql stable as $$ select * from lines $$;\n");
    let s = Shop::new("sql-refused");
    s.commit("20270102_lines.sql", &lines("create", "id uuid, name text"));
    s.branch("gift", "20270103_gift.sql", &format!("drop function cart_lines(uuid);\n{}", lines("create", "id uuid, name text, gift boolean")));
    s.branch("sorted", "20270104_sorted.sql", &lines("create or replace", "id uuid, name text").replace("lines $$", "lines order by 1 $$"));
    s.branch("anew", "20270105_anew.sql", &format!("drop function cart_lines(uuid);\n{}", lines("create", "id uuid")));
    s.branch("same", "20270106_same.sql", &lines("create or replace", "id uuid, name text").replace("from lines", "from old_lines"));
    let refused = |a: &str, b: &str| s.sql(&[a, b]).iter().map(|f| f["refused"].as_bool().unwrap()).collect::<Vec<_>>();
    assert_eq!((refused("gift", "sorted"), refused("gift", "anew"), refused("sorted", "same")), (vec![true], vec![false], vec![false]));
    let (text, _) = s.text(&["gift", "sorted"], &[]);
    assert!(text.contains("the one of sorted runs last, by file name: Postgres refuses it, because what it gives back differs"), "{text}");
}
