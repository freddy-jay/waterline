begin;
select plan(1);
select is(public.strava_forget_athlete(42), 0, 'no athlete, nothing forgotten');
select * from finish();
rollback;
