import { createClient } from "npm:@supabase/supabase-js@2";
import { markPaid } from "../_shared/orders.ts";

Deno.serve(async () => {
  await markPaid(createClient("", ""), "1");
  return new Response("ok");
});
