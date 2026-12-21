import { createClient } from "@supabase/supabase-js";

const db = createClient("http://localhost", "anon");

export async function listBooks() {
  const { data } = await db.from("books").select("id, title");
  return data ?? [];
}

export async function startCheckout(id: string) {
  return db.functions.invoke("checkout", { body: { id } });
}
