import { admin } from '../_shared/db.ts';

Deno.serve(async (req: Request) => {
  const body = await req.json();
  const { data } = await admin().rpc('courier_unlink_account', { p_account: body.owner_id });
  return new Response(JSON.stringify(data));
});
