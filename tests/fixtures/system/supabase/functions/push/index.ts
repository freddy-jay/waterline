import { pushText } from '../_shared/core.js';

Deno.serve(async (req: Request) => {
  const body = await req.json();
  return new Response(pushText(body.n));
});
