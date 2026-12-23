import { WAIT } from './wait';
Deno.serve(() => new Response(String(WAIT)));
