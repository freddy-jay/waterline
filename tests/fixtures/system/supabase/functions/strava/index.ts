import { connection } from '../_shared/db.ts';

Deno.serve(async (req: Request) => {
  const body = await req.json();
  return new Response(JSON.stringify(await connection(body.user)));
});
