import { admin } from '../_shared/db.ts';

Deno.serve(async (req: Request) => {
  const body = await req.json();
  const { data } = await admin().rpc('strava_forget_athlete', { p_athlete: body.owner_id });
  return new Response(JSON.stringify(data));
});
