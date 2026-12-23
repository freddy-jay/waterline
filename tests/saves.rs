//! `--impact` on a table tells the screens that read it from the ones that save to it, and only a save runs a trigger.

mod common;

use common::run_in;
use serde_json::Value;

const SQL: &str = "create table orders (id uuid primary key, total int);
create table stock (sku text primary key, left_over int);
create function list_orders() returns setof orders language sql as $$ select * from orders $$;
create function save_order(p_total int) returns void language plpgsql as $$ begin insert into orders (total) values (p_total); end $$;
create function take_stock() returns trigger language plpgsql as $$ begin update stock set left_over = left_over - 1; return new; end $$;
create trigger orders_stock after insert on orders for each row execute function take_stock();
create policy orders_add on orders for insert to authenticated with check (total > 0);
";

fn screen(call: &str) -> String {
    format!("import {{ db }} from '../lib/db';\nexport default function Page() {{\n  const go = async () => {{ {call}; }};\n  return <Button onPress={{go}} />;\n}}\n")
}

fn app(name: &str, screens: &[(&str, &str)]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("waterline-saves-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut files = vec![
        ("package.json".to_string(), r#"{"dependencies":{"expo-router":"*"}}"#.to_string()),
        ("lib/db.ts".to_string(), "export const db = createClient('u', 'k');\n".to_string()),
        ("supabase/migrations/1_init.sql".to_string(), SQL.to_string()),
    ];
    files.extend(screens.iter().map(|(n, call)| (format!("app/{n}.tsx"), screen(call))));
    for (f, text) in files {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

/// `/list confirmed read`, sorted.
fn hits(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = v["could_break"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| {
            let does: Vec<&str> = h["does"].as_array().unwrap().iter().map(|d| d.as_str().unwrap()).collect();
            format!("{} {} {}", h["name"].as_str().unwrap(), h["sure"].as_str().unwrap(), does.join("+")).trim_end().to_string()
        })
        .collect();
    out.sort();
    out
}

#[test]
fn a_table_names_who_reads_it_and_who_saves_to_it() {
    let dir = app(
        "table",
        &[
            ("list", "await db.from('orders').select('total').eq('id', 1)"),
            ("listed", "await db.rpc('list_orders')"),
            ("new", "await db.rpc('save_order', { p_total: 1 })"),
            ("add", "await db.from('orders').insert({ total: 1 }).select()"),
            ("put", "await db.from('orders').upsert({ total: 1 })"),
            ("clear", "await db.from('orders').delete().eq('id', 1)"),
            ("both", "await db.from('orders').select('id'); await db.from('orders').update({ total: 1 })"),
            ("held", "const q = db.from('orders'); await q.limit(1)"),
        ],
    );
    let (v, _) = run_in(&dir, &["--impact", "db:table orders"]);
    assert_eq!(
        hits(&v),
        [
            "/add confirmed save",
            "/both confirmed read+save",
            "/clear confirmed save",
            "/held confirmed read+save",
            "/list confirmed read",
            "/listed confirmed read",
            "/new confirmed save",
            "/put confirmed save",
        ]
    );
    // The table's own trigger and its policy for inserts are still what it depends on.
    let d: Vec<&str> = v["depends_on"].as_array().unwrap().iter().map(|d| d["name"].as_str().unwrap()).collect();
    assert!(d.contains(&"trigger orders_stock on orders") && d.contains(&"policy \"orders_add\" on orders"), "{d:?}");
    // A column: named in the select, or in the row that is saved.
    let (v, _) = run_in(&dir, &["--impact", "db:orders.total"]);
    assert!(hits(&v).contains(&"/list inferred read".to_string()), "{:?}", hits(&v));
    // Any other change does nothing with a table: no such note.
    let (v, _) = run_in(&dir, &["--impact", "lib/db.ts"]);
    assert!(v["could_break"].as_array().unwrap().iter().all(|h| h["does"] == serde_json::json!([])), "{v}");

    // The trigger takes from the stock when an order is added. A screen that reads or deletes orders never runs it.
    let (v, _) = run_in(&dir, &["--impact", "db:table stock"]);
    assert_eq!(hits(&v), ["/add confirmed save", "/held inferred save", "/new confirmed save", "/put confirmed save"]);
    // The same for the policy that checks an insert.
    let (v, _) = run_in(&dir, &["--impact", "db:policy orders/orders_add"]);
    assert_eq!(hits(&v), ["/add confirmed", "/held inferred", "/new confirmed", "/put confirmed"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_delete_goes_on_through_foreign_keys() {
    let dir = app(
        "cascade",
        &[
            ("leave", "await db.rpc('delete_account')"),
            ("drop", "await db.from('albums').delete().eq('id', 1)"),
            ("rename", "await db.from('profiles').update({ name: 'a' })"),
            ("admin", "await db.auth.admin.deleteUser(1)"),
        ],
    );
    let sql = "create table profiles (id uuid primary key references auth.users (id) on delete cascade, name text);
create table albums (id uuid primary key, owner uuid references profiles (id) on delete cascade);
create table photos (id uuid primary key, album uuid references albums (id) on delete cascade);
create table notes (id uuid primary key, photo uuid references photos (id) on delete set null);
create function photo_gone() returns trigger language plpgsql as $$ begin return old; end $$;
create function note_changed() returns trigger language plpgsql as $$ begin return new; end $$;
create function note_gone() returns trigger language plpgsql as $$ begin return old; end $$;
create function may_drop() returns boolean language sql as $$ select true $$;
create trigger photos_gone after delete on photos for each row execute function photo_gone();
create trigger notes_changed after update on notes for each row execute function note_changed();
create trigger notes_gone after delete on notes for each row execute function note_gone();
create policy photos_drop on photos for delete to authenticated using (may_drop());
create function user_gone() returns trigger language plpgsql as $$ begin return old; end $$;
create trigger users_gone after delete on auth.users for each row execute function user_gone();
create function delete_account() returns void language sql as $$ delete from auth.users where id = auth.uid(); $$;
";
    std::fs::write(dir.join("supabase/migrations/2_photos.sql"), sql).unwrap();
    let of = |t: &str| hits(&run_in(&dir, &["--impact", t]).0);
    // Two and three tables further, also from a table no migration makes.
    let all = ["/admin confirmed", "/drop confirmed", "/leave confirmed"];
    assert_eq!(of("db:photo_gone"), all);
    assert_eq!(of("db:user_gone"), ["/admin confirmed", "/leave confirmed"]);
    // `set null` updates the row: the trigger for updates runs, the one for deletes does not.
    assert_eq!(of("db:note_changed"), all);
    assert_eq!(of("db:note_gone"), [] as [&str; 0]);
    // The database makes these deletes itself, so no policy is asked.
    assert_eq!(of("db:may_drop"), [] as [&str; 0]);
    assert_eq!(of("db:table photos"), ["/admin confirmed save", "/drop confirmed save", "/leave confirmed save"]);
}
