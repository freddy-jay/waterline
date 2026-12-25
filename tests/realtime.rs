//! `--test-plan` on a new column that goes over a realtime message.

mod common;
use common::run_in;
use serde_json::json;

#[test]
fn a_new_list_in_a_table_the_app_listens_to() {
    let dir = std::env::temp_dir().join(format!("waterline-realtime-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let write = |f: &str, t: &str| {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    };
    let git = |args: &[&str]| assert!(std::process::Command::new("git").current_dir(&dir).args(["-c", "user.name=a", "-c", "user.email=a@b.c"]).args(args).output().unwrap().status.success());
    write("package.json", r#"{"dependencies":{"expo-router":"*"}}"#);
    write("waterline.toml", "adapter = \"expo-router\"\n[system]\nmigrations = [\"supabase/migrations\"]\n");
    write("supabase/migrations/1.sql", "create table public.orders (id uuid primary key);\ncreate table public.days (id uuid primary key);\n");
    write("lib/live.ts", "export const listen = (f) =>\n  db.channel('o').on('postgres_changes', { event: '*', schema: 'public', table: 'orders' }, f).subscribe();\n");
    write("app/index.tsx", "import { listen } from '../lib/live';\nexport default function Page() { useEffect(() => { listen(console.log); }, []); return <Text>x</Text>; }\n");
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "a"]);
    write("supabase/migrations/2.sql", "alter table public.orders add column removed jsonb not null default '[]';\nalter table public.orders add column open boolean;\nalter table public.days add column removed jsonb;\n");
    let (v, code) = run_in(&dir, &["--test-plan", "--diff", "HEAD"]);
    assert_eq!(code, 0, "{v}");
    let r = &v["realtime"];
    assert_eq!(r.as_array().unwrap().len(), 1, "{v}");
    assert_eq!((&r[0]["column"], &r[0]["type"], &r[0]["heard"]), (&json!("orders.removed"), &json!("jsonb"), &json!([{ "file": "lib/live.ts", "line": 2 }])));
    std::fs::remove_dir_all(&dir).unwrap();
}
